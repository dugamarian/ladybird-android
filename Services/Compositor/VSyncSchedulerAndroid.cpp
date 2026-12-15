/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/NonnullRefPtr.h>
#include <Compositor/VSyncScheduler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <android/choreographer.h>
#include <android/looper.h>
#include <pthread.h>
#include <sched.h>

namespace Compositor {

// How long the Choreographer keeps calling back once nothing asks for frames. While it does, input that arrives just
// after a refresh finds that refresh, rather than wait for the next one.
static constexpr auto choreographer_idle_stop_delay = AK::Duration::from_milliseconds(250);

// How long after a refresh its frame may still start, at most, for the input of that refresh to be in it. The app hears
// of a touch with the same refresh as the Compositor does, and passes it on through the Hub, which takes 1 to 4 ms.
static constexpr auto longest_wait_for_input = AK::Duration::from_milliseconds(5);

// Android tells apps when the display refreshes through its Choreographer, which runs on a thread with a looper. Frames
// timed by it reach the display evenly, where a timer drifts against the display and now and then skips a refresh.
//
// A finger that scrolls sends one step per refresh. Both the step and the Compositor's frame follow from the refresh, so
// a frame that starts with it races against the step: one frame shows none, and the next one shows two, which looks as if
// the page stuck to the finger and then jumped after it. As on macOS (see VSyncScheduler.cpp), a frame therefore waits for
// the step of its refresh while steps keep arriving, but not for long. A step that arrives later goes into the next frame,
// which starts without waiting. Each frame then shows one step, whichever of the two it is.
class ChoreographerState final : public AtomicRefCounted<ChoreographerState> {
public:
    ChoreographerState(Core::EventLoop& event_loop, Function<void(MonotonicTime)>&& tick_callback)
        : event_loop(event_loop)
        , tick_callback(move(tick_callback))
        , wait_for_input_timer(Core::Timer::create_single_shot(longest_wait_for_input, [this] {
            start_frame_that_has_not_started();
        }))
    {
    }

    // These run on the event loop's thread.
    void invalidate();
    void request_tick();
    void did_reach_refresh();
    void did_receive_input_that_next_frame_shows();
    void start_frame_that_has_not_started();

    // These run on any thread.
    void keep_choreographer_running();
    bool wants_refreshes() const;

    Core::EventLoop& event_loop;
    Atomic<bool> stopping { false };
    Atomic<i64> most_recent_refresh_nanoseconds { 0 };
    Atomic<bool> refresh_is_on_its_way_to_event_loop { false };
    Atomic<bool> tick_requested { false };
    Atomic<i64> last_needed_at_nanoseconds { 0 };
    Atomic<bool> choreographer_is_idle { false };
    Atomic<ALooper*> looper { nullptr };
    Atomic<int> started { 0 }; // 0 while starting, 1 once the Choreographer runs, -1 if there is none.

    // Only the Choreographer thread uses these.
    AChoreographer* choreographer { nullptr };
    bool callback_posted { false };

    // Only the event loop's thread uses these.
    Function<void(MonotonicTime)> tick_callback;
    bool valid { true };
    NonnullRefPtr<Core::Timer> wait_for_input_timer;
    Optional<MonotonicTime> refresh_whose_frame_has_not_started;
    Optional<MonotonicTime> previous_refresh;
    Optional<MonotonicTime> refresh_of_last_frame;
    Optional<MonotonicTime> time_input_last_arrived;
    bool input_arrived_since_last_frame_started { false };
};

static MonotonicTime time_from_nanoseconds(i64 nanoseconds)
{
    return MonotonicTime {} + AK::Duration::from_nanoseconds(nanoseconds);
}

void ChoreographerState::keep_choreographer_running()
{
    last_needed_at_nanoseconds.store(MonotonicTime::now().nanoseconds());
    if (choreographer_is_idle.exchange(false))
        ALooper_wake(looper.load());
}

bool ChoreographerState::wants_refreshes() const
{
    if (tick_requested.load())
        return true;
    auto last_needed_at = last_needed_at_nanoseconds.load();
    return last_needed_at != 0 && MonotonicTime::now() - time_from_nanoseconds(last_needed_at) < choreographer_idle_stop_delay;
}

void ChoreographerState::invalidate()
{
    valid = false;
    wait_for_input_timer->on_timeout = {};
    wait_for_input_timer->stop();
}

void ChoreographerState::request_tick()
{
    tick_requested.store(true);
    keep_choreographer_running();
}

void ChoreographerState::did_reach_refresh()
{
    // NB: While a frame keeps the event loop busy, the refreshes it misses are skipped rather than made up for, as the
    //     display is past them.
    auto refresh = time_from_nanoseconds(most_recent_refresh_nanoseconds.load());
    auto refresh_before = exchange(previous_refresh, refresh);
    refresh_whose_frame_has_not_started = refresh;
    wait_for_input_timer->stop();
    if (!tick_requested.load())
        return;

    auto input_keeps_arriving = time_input_last_arrived.has_value() && refresh_before.has_value() && *time_input_last_arrived > *refresh_before;
    // Input that came too late for the last frame is what this one shows. When the last refresh had no frame, such as when
    // a finger starts to move, nothing on screen moves yet, so the frame waits to show the newest step too, as the ones
    // after it then do. Otherwise, the page would follow the finger a refresh late for as long as the finger moves.
    auto last_frame_was_for_refresh_before = refresh_before.has_value() && refresh_of_last_frame.has_value() && *refresh_of_last_frame == *refresh_before;
    auto has_input_to_show = input_arrived_since_last_frame_started && last_frame_was_for_refresh_before;
    auto time_left_to_wait = refresh + longest_wait_for_input - MonotonicTime::now();
    if (!input_keeps_arriving || has_input_to_show || time_left_to_wait <= AK::Duration::zero()) {
        start_frame_that_has_not_started();
        return;
    }
    wait_for_input_timer->restart(time_left_to_wait);
}

void ChoreographerState::did_receive_input_that_next_frame_shows()
{
    auto now = MonotonicTime::now();
    time_input_last_arrived = now;
    input_arrived_since_last_frame_started = true;
    keep_choreographer_running();
    if (!refresh_whose_frame_has_not_started.has_value() || now >= *refresh_whose_frame_has_not_started + longest_wait_for_input)
        return;

    // NB: The Compositor is still taking the input, and a frame must not start inside of that.
    event_loop.deferred_invoke([state = NonnullRefPtr { *this }] {
        if (state->valid)
            state->start_frame_that_has_not_started();
    });
}

void ChoreographerState::start_frame_that_has_not_started()
{
    wait_for_input_timer->stop();
    if (!refresh_whose_frame_has_not_started.has_value() || !tick_requested.exchange(false))
        return;
    auto refresh = refresh_whose_frame_has_not_started.release_value();
    refresh_of_last_frame = refresh;
    input_arrived_since_last_frame_started = false;
    tick_callback(refresh);
}

static void choreographer_frame_callback(int64_t frame_time_nanoseconds, void* data)
{
    auto& state = *static_cast<ChoreographerState*>(data);
    state.callback_posted = false;
    // NB: The time is of the refresh itself, on the clock of MonotonicTime, rather than of this callback, which runs
    //     somewhat later, and not always by as much. What moves by the time of its frame then moves evenly.
    state.most_recent_refresh_nanoseconds.store(min(static_cast<i64>(frame_time_nanoseconds), MonotonicTime::now().nanoseconds()));
    if (state.refresh_is_on_its_way_to_event_loop.exchange(true))
        return;
    state.event_loop.deferred_invoke([state = NonnullRefPtr { state }] {
        state->refresh_is_on_its_way_to_event_loop.store(false);
        if (state->valid)
            state->did_reach_refresh();
    });
}

static void* choreographer_thread(void* data)
{
    auto state = NonnullRefPtr { *static_cast<ChoreographerState*>(data) };
    state->unref();
    auto* looper = ALooper_prepare(0);
    ALooper_acquire(looper);
    state->choreographer = AChoreographer_getInstance();
    state->looper.store(looper);
    state->started.store(state->choreographer ? 1 : -1);
    while (state->choreographer && !state->stopping.load()) {
        if (!state->callback_posted) {
            // NB: The order matters: a request that comes after the check sees that it has to wake the looper.
            state->choreographer_is_idle.store(true);
            if (state->wants_refreshes()) {
                state->choreographer_is_idle.store(false);
                state->callback_posted = true;
                AChoreographer_postFrameCallback64(state->choreographer, choreographer_frame_callback, state.ptr());
            }
        }
        ALooper_pollOnce(-1, nullptr, nullptr, nullptr);
    }
    // NB: A posted callback still points at the state, so the looper stops only after it ran.
    while (state->callback_posted)
        ALooper_pollOnce(100, nullptr, nullptr, nullptr);
    ALooper_release(looper);
    return nullptr;
}

class ChoreographerVSyncScheduler final : public VSyncScheduler {
public:
    AK_ALLOC_WITH_KMALLOC;

    // NB: The callback stays with the caller unless the Choreographer runs, for a timer to take it.
    static OwnPtr<ChoreographerVSyncScheduler> try_create(Function<void(MonotonicTime)>& tick_callback)
    {
        auto state = adopt_ref(*new ChoreographerState(Core::EventLoop::current(), move(tick_callback)));
        pthread_t thread;
        state->ref();
        if (pthread_create(&thread, nullptr, choreographer_thread, state.ptr()) != 0) {
            state->unref();
            tick_callback = move(state->tick_callback);
            return {};
        }
        while (state->started.load() == 0)
            sched_yield();
        if (state->started.load() < 0) {
            pthread_join(thread, nullptr);
            dbgln("Compositor: No Choreographer, so frames are timed by a timer");
            tick_callback = move(state->tick_callback);
            return {};
        }
        return adopt_own(*new ChoreographerVSyncScheduler(move(state), thread));
    }

    virtual ~ChoreographerVSyncScheduler() override
    {
        m_state->invalidate();
        m_state->stopping.store(true);
        ALooper_wake(m_state->looper.load());
        // NB: The thread drops its reference to the state before it ends, so that the last one, which takes the timer
        //     of the event loop with it, is dropped on the event loop's thread.
        pthread_join(m_thread, nullptr);
    }

    virtual void schedule(double) override
    {
        m_state->request_tick();
    }

    virtual void did_receive_input_that_next_frame_shows() override
    {
        m_state->did_receive_input_that_next_frame_shows();
    }

    virtual Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) override
    {
        auto tick_time_nanoseconds = m_state->most_recent_refresh_nanoseconds.load();
        if (tick_time_nanoseconds == 0 || tick_time_nanoseconds > now.nanoseconds())
            return {};
        auto age_nanoseconds = now.nanoseconds() - tick_time_nanoseconds;
        auto frame_interval_nanoseconds = static_cast<i64>((1'000'000'000.0 / refresh_rate) + 0.5);
        if (age_nanoseconds >= frame_interval_nanoseconds)
            return {};
        return now - AK::Duration::from_nanoseconds(age_nanoseconds);
    }

private:
    ChoreographerVSyncScheduler(NonnullRefPtr<ChoreographerState> state, pthread_t thread)
        : m_state(move(state))
        , m_thread(thread)
    {
    }

    NonnullRefPtr<ChoreographerState> m_state;
    pthread_t m_thread;
};

OwnPtr<VSyncScheduler> create_choreographer_vsync_scheduler(Function<void(MonotonicTime)>& tick_callback)
{
    return ChoreographerVSyncScheduler::try_create(tick_callback);
}

}
