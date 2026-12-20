/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/ByteString.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <Compositor/AndroidFrameTime.h>
#include <Compositor/VSyncScheduler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <android/choreographer.h>
#include <android/looper.h>
#include <android/trace.h>
#include <dlfcn.h>
#include <pthread.h>
#include <sched.h>
#include <time.h>
#include <unistd.h>

namespace Compositor {

// How long the Choreographer keeps calling back once nothing asks for frames. While it does, input that arrives just
// after a refresh finds that refresh, rather than wait for the next one.
static constexpr auto choreographer_idle_stop_delay = AK::Duration::from_milliseconds(250);

// How long after a refresh its frame may still start, at most, for the input of that refresh to be in it. The app hears
// of a touch with the same refresh as the Compositor does, and passes it on through the Hub, which takes 1 to 5 ms, and
// now and then a little more. A frame whose deadline is known to be far enough away can wait for that as well.
static constexpr auto longest_wait_for_input = AK::Duration::from_milliseconds(5);
static constexpr auto longest_wait_for_input_before_late_deadline = AK::Duration::from_milliseconds(7);

// What a frame takes from its start until Android can show it, where it has to raster tiles.
static constexpr auto longest_time_frames_take = AK::Duration::from_milliseconds(9);

// Android tells apps when the display refreshes through its Choreographer, which runs on a thread with a looper. Frames
// timed by it reach the display evenly, where a timer drifts against the display and now and then skips a refresh.
//
// A finger that scrolls sends one step per refresh. Both the step and the Compositor's frame follow from the refresh, so
// a frame that starts with it races against the step: one frame shows none, and the next one shows two, which looks as if
// the page stuck to the finger and then jumped after it. As on macOS (see VSyncScheduler.cpp), a frame therefore waits for
// the step of its refresh while steps keep arriving, but not for long. A step that arrives later goes into the next frame,
// which starts without waiting. Each frame then shows one step, whichever of the two it is.
//
// Frames that start evenly are still shown unevenly where each is shown as soon as it is painted. One that takes 4 ms
// makes the very next refresh, and one that takes 8 ms misses it, so that the page stands still for a refresh and then
// moves twice as far. On a display that refreshes 120 times a second, nearly every frame is that close to the limit.
// Since API level 33, Android therefore offers a frame a refresh to be shown at that leaves it enough time, which is the
// same number of refreshes away for each frame: its frame timeline. Like any other app's, the frames of the Compositor
// take the one that Android prefers. The name of it goes with the frame up to the app, which hands the frame to Android
// (see SurfaceControlPresenter.cpp in UI/Android), and Android holds it until then. That shows frames a refresh later than
// the quickest of them could be, and as evenly as they started.

// A time that the display refreshed at, and what Android offers the frame that starts with it.
struct Refresh {
    struct FrameTimeline {
        i64 id { 0 };
        // When Android takes the frames that it shows at the refresh that the timeline is for.
        MonotonicTime deadline;
        Optional<MonotonicTime> expected_presentation_time;
    };

    MonotonicTime time;
    Optional<FrameTimeline> frame_timeline;
};

// NB: The app runs on older versions of Android too, so what came with API level 33 is looked up.
struct FrameTimelineFunctions {
    void (*post_vsync_callback)(AChoreographer*, AChoreographer_vsyncCallback, void*) { nullptr };
    int64_t (*frame_time)(AChoreographerFrameCallbackData const*) { nullptr };
    size_t (*preferred_timeline_index)(AChoreographerFrameCallbackData const*) { nullptr };
    AVsyncId (*timeline_id)(AChoreographerFrameCallbackData const*, size_t) { nullptr };
    int64_t (*timeline_deadline)(AChoreographerFrameCallbackData const*, size_t) { nullptr };
    int64_t (*expected_presentation_time)(AChoreographerFrameCallbackData const*, size_t) { nullptr };

    static FrameTimelineFunctions look_up()
    {
        FrameTimelineFunctions functions;
        auto* library = dlopen("libandroid.so", RTLD_NOW);
        if (!library)
            return functions;
        auto look_up = [&]<typename T>(T& function, char const* name) {
            function = reinterpret_cast<T>(dlsym(library, name));
        };
        look_up(functions.post_vsync_callback, "AChoreographer_postVsyncCallback");
        look_up(functions.frame_time, "AChoreographerFrameCallbackData_getFrameTimeNanos");
        look_up(functions.preferred_timeline_index, "AChoreographerFrameCallbackData_getPreferredFrameTimelineIndex");
        look_up(functions.timeline_id, "AChoreographerFrameCallbackData_getFrameTimelineVsyncId");
        look_up(functions.timeline_deadline, "AChoreographerFrameCallbackData_getFrameTimelineDeadlineNanos");
        look_up(functions.expected_presentation_time, "AChoreographerFrameCallbackData_getFrameTimelineExpectedPresentationTimeNanos");
        return functions;
    }

    bool are_available() const
    {
        return post_vsync_callback && frame_time && preferred_timeline_index && timeline_id && timeline_deadline;
    }
};

// Android raises the clock of the core that a thread runs on, or moves the thread to a faster core, as it sees the thread
// keep busy, and lowers it as soon as the thread rests. The Compositor's thread works a few milliseconds a refresh while a
// page scrolls, and rests in between, so Android ran it at about two thirds of the speed of its cores: on a display that
// refreshes 120 times a second, frames that took a little more work than others missed their refresh. Apps that draw a
// frame for each refresh therefore tell Android how long a frame may take and how long each took, in a performance hint
// session, as Android's own views do for the thread that draws them, and Android keeps the thread fast enough for that.
// The Compositor tells it how long its thread worked between the starts of two frames, which is all that the thread does
// for a frame. The time it may take is three quarters of a refresh, so that a frame that takes more work than the others
// still makes its refresh.
// NB: The app runs on older versions of Android too, so what came with API level 33 is looked up.
class PerformanceHint {
public:
    // Runs on the thread that the session is for, as each frame starts.
    void did_start_frame(double refresh_rate)
    {
        if (m_unavailable)
            return;
        auto now = MonotonicTime::now();
        auto thread_time = time_this_thread_worked();
        auto last_frame_start = exchange(m_last_frame_start, now);
        auto last_thread_time = exchange(m_thread_time_at_last_frame_start, thread_time);
        if (refresh_rate < 10 || refresh_rate > 1000)
            return;
        auto refresh_interval = static_cast<i64>(1'000'000'000.0 / refresh_rate);
        auto target = refresh_interval * 3 / 4;
        if (!m_session && !create_session(target))
            return;
        if (target != m_target) {
            m_target = target;
            m_functions.update_target_work_duration(m_session, target);
        }
        // NB: After a pause, the thread did not work for one frame alone.
        if (!last_frame_start.has_value() || !last_thread_time.has_value() || (now - *last_frame_start).to_nanoseconds() > refresh_interval * 3)
            return;
        auto worked = thread_time - *last_thread_time;
        if (worked > 0)
            m_functions.report_actual_work_duration(m_session, worked);
    }

    ~PerformanceHint()
    {
        if (m_session)
            m_functions.close_session(m_session);
    }

private:
    struct Functions {
        void* (*get_manager)() { nullptr };
        void* (*create_session)(void*, int32_t const*, size_t, int64_t) { nullptr };
        int (*update_target_work_duration)(void*, int64_t) { nullptr };
        int (*report_actual_work_duration)(void*, int64_t) { nullptr };
        void (*close_session)(void*) { nullptr };
    };

    static i64 time_this_thread_worked()
    {
        timespec time {};
        clock_gettime(CLOCK_THREAD_CPUTIME_ID, &time);
        return static_cast<i64>(time.tv_sec) * 1'000'000'000 + time.tv_nsec;
    }

    bool create_session(i64 target)
    {
        auto* library = dlopen("libandroid.so", RTLD_NOW);
        if (library) {
            auto look_up = [&]<typename T>(T& function, char const* name) {
                function = reinterpret_cast<T>(dlsym(library, name));
            };
            look_up(m_functions.get_manager, "APerformanceHint_getManager");
            look_up(m_functions.create_session, "APerformanceHint_createSession");
            look_up(m_functions.update_target_work_duration, "APerformanceHint_updateTargetWorkDuration");
            look_up(m_functions.report_actual_work_duration, "APerformanceHint_reportActualWorkDuration");
            look_up(m_functions.close_session, "APerformanceHint_closeSession");
        }
        auto* manager = m_functions.get_manager && m_functions.create_session && m_functions.update_target_work_duration && m_functions.report_actual_work_duration && m_functions.close_session
            ? m_functions.get_manager()
            : nullptr;
        int32_t const thread_id = gettid();
        m_session = manager ? m_functions.create_session(manager, &thread_id, 1, target) : nullptr;
        if (!m_session) {
            m_unavailable = true;
            return false;
        }
        m_target = target;
        return true;
    }

    Functions m_functions;
    void* m_session { nullptr };
    bool m_unavailable { false };
    i64 m_target { 0 };
    Optional<MonotonicTime> m_last_frame_start;
    Optional<i64> m_thread_time_at_last_frame_start;
};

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
    void request_tick(double refresh_rate);
    void did_reach_refresh();
    void did_receive_input_that_next_frame_shows();
    void start_frame_that_has_not_started();

    // These run on any thread.
    void keep_choreographer_running();
    bool wants_refreshes() const;
    Optional<Refresh> most_recent_refresh();

    // This runs on the Choreographer's thread.
    void did_hear_of_refresh(Refresh);

    Core::EventLoop& event_loop;
    Atomic<bool> stopping { false };
    Atomic<bool> refresh_is_on_its_way_to_event_loop { false };
    Atomic<bool> tick_requested { false };
    Atomic<i64> last_needed_at_nanoseconds { 0 };
    Atomic<bool> choreographer_is_idle { false };
    Atomic<ALooper*> looper { nullptr };
    Atomic<int> started { 0 }; // 0 while starting, 1 once the Choreographer runs, -1 if there is none.

    // Only the Choreographer thread uses these.
    AChoreographer* choreographer { nullptr };
    FrameTimelineFunctions frame_timeline_functions;
    bool callback_posted { false };

    // Only the event loop's thread uses these.
    Function<void(MonotonicTime)> tick_callback;
    bool valid { true };
    NonnullRefPtr<Core::Timer> wait_for_input_timer;
    Optional<Refresh> refresh_whose_frame_has_not_started;
    MonotonicTime end_of_wait_for_input;
    Optional<MonotonicTime> previous_refresh;
    Optional<MonotonicTime> refresh_of_last_frame;
    Optional<Refresh::FrameTimeline> frame_timeline_of_last_frame;
    Optional<MonotonicTime> time_input_last_arrived;
    bool input_arrived_since_last_frame_started { false };
    double refresh_rate { 0 };
    PerformanceHint performance_hint;

private:
    Mutex m_most_recent_refresh_mutex;
    Optional<Refresh> m_most_recent_refresh;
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

Optional<Refresh> ChoreographerState::most_recent_refresh()
{
    MutexLocker locker { m_most_recent_refresh_mutex };
    return m_most_recent_refresh;
}

void ChoreographerState::did_hear_of_refresh(Refresh refresh)
{
    // NB: The time is of the refresh itself, on the clock of MonotonicTime, rather than of the callback that tells of it,
    //     which runs somewhat later, and not always by as much. What moves by the time of its frame then moves evenly.
    auto callback_time = MonotonicTime::now();
    refresh.time = time_from_nanoseconds(android_frame_time_ns(refresh.time.nanoseconds(), callback_time.nanoseconds()));
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    if (ATrace_isEnabled())
        ATrace_setCounter("Ladybird.CallbackDelayNs", (callback_time - refresh.time).to_nanoseconds());
#endif
    {
        MutexLocker locker { m_most_recent_refresh_mutex };
        m_most_recent_refresh = refresh;
    }
    if (refresh_is_on_its_way_to_event_loop.exchange(true))
        return;
    event_loop.deferred_invoke([state = NonnullRefPtr { *this }] {
        state->refresh_is_on_its_way_to_event_loop.store(false);
        if (state->valid)
            state->did_reach_refresh();
    });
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

void ChoreographerState::request_tick(double refresh_rate)
{
    this->refresh_rate = refresh_rate;
    tick_requested.store(true);
    keep_choreographer_running();
}

static AK::Duration longest_wait_for_input_of(Refresh const& refresh, Optional<MonotonicTime> refresh_before)
{
    auto longest_wait = longest_wait_for_input;
    if (refresh.frame_timeline.has_value() && refresh.frame_timeline->deadline - refresh.time >= longest_wait_for_input_before_late_deadline + longest_time_frames_take)
        longest_wait = longest_wait_for_input_before_late_deadline;
    // NB: The frame of a refresh starts before the next one, also on a display that refreshes more often than others.
    if (refresh_before.has_value())
        longest_wait = min(longest_wait, AK::Duration::from_nanoseconds((refresh.time - *refresh_before).to_nanoseconds() * 5 / 6));
    return longest_wait;
}

void ChoreographerState::did_reach_refresh()
{
    // NB: While a frame keeps the event loop busy, the refreshes it misses are skipped rather than made up for, as the
    //     display is past them.
    auto refresh = *most_recent_refresh();
    // NB: One that was heard of just as the one before it got here was reached together with that.
    if (previous_refresh == refresh.time)
        return;
    auto refresh_before = exchange(previous_refresh, refresh.time);
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    if (refresh_before.has_value() && ATrace_isEnabled())
        ATrace_setCounter("Ladybird.TickIntervalNs", (refresh.time - *refresh_before).to_nanoseconds());
#endif
    refresh_whose_frame_has_not_started = refresh;
    end_of_wait_for_input = refresh.time + longest_wait_for_input_of(refresh, refresh_before);
    wait_for_input_timer->stop();
    if (!tick_requested.load())
        return;

    auto input_keeps_arriving = time_input_last_arrived.has_value() && refresh_before.has_value() && *time_input_last_arrived > *refresh_before;
    // Input that came too late for the last frame is what this one shows. When the last refresh had no frame, such as when
    // a finger starts to move, nothing on screen moves yet, so the frame waits to show the newest step too, as the ones
    // after it then do. Otherwise, the page would follow the finger a refresh late for as long as the finger moves.
    auto last_frame_was_for_refresh_before = refresh_before.has_value() && refresh_of_last_frame.has_value() && *refresh_of_last_frame == *refresh_before;
    auto has_input_to_show = input_arrived_since_last_frame_started && last_frame_was_for_refresh_before;
    auto time_left_to_wait = end_of_wait_for_input - MonotonicTime::now();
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
    if (!refresh_whose_frame_has_not_started.has_value() || now >= end_of_wait_for_input)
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
    performance_hint.did_start_frame(refresh_rate);
    refresh_of_last_frame = refresh.time;
    frame_timeline_of_last_frame = refresh.frame_timeline;
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    if (input_arrived_since_last_frame_started && time_input_last_arrived.has_value() && ATrace_isEnabled())
        ATrace_setCounter("Ladybird.InputToTickNs", (MonotonicTime::now() - *time_input_last_arrived).to_nanoseconds());
#endif
    input_arrived_since_last_frame_started = false;
    // NB: A system trace names the refresh that the frame is for, which the frame timeline of the app's layer is named by.
    if (ATrace_isEnabled()) {
        auto timeline_id = refresh.frame_timeline.map([](auto const& timeline) { return timeline.id; }).value_or(-1);
        auto age = MonotonicTime::now() - refresh.time;
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
        ATrace_setCounter("Ladybird.TickAgeNs", age.to_nanoseconds());
        ATrace_setCounter("Ladybird.FrameTimelineId", timeline_id);
#endif
        auto name = ByteString::formatted("Compositor: frame of refresh {} after {} µs", timeline_id, age.to_microseconds());
        ATrace_beginSection(name.characters());
        tick_callback(refresh.time);
        ATrace_endSection();
        return;
    }
    tick_callback(refresh.time);
}

static void choreographer_frame_callback(int64_t frame_time_nanoseconds, void* data)
{
    auto& state = *static_cast<ChoreographerState*>(data);
    state.callback_posted = false;
    state.did_hear_of_refresh({ time_from_nanoseconds(frame_time_nanoseconds), {} });
}

static void choreographer_vsync_callback(AChoreographerFrameCallbackData const* callback_data, void* data)
{
    auto& state = *static_cast<ChoreographerState*>(data);
    auto const& functions = state.frame_timeline_functions;
    state.callback_posted = false;
    auto preferred_timeline = functions.preferred_timeline_index(callback_data);
    // Use the time of the timeline that SurfaceControlPresenter will submit with this frame.
    Optional<MonotonicTime> expected_presentation_time;
    if (functions.expected_presentation_time)
        expected_presentation_time = time_from_nanoseconds(functions.expected_presentation_time(callback_data, preferred_timeline));
    state.did_hear_of_refresh({
        time_from_nanoseconds(functions.frame_time(callback_data)),
        Refresh::FrameTimeline {
            .id = functions.timeline_id(callback_data, preferred_timeline),
            .deadline = time_from_nanoseconds(functions.timeline_deadline(callback_data, preferred_timeline)),
            .expected_presentation_time = expected_presentation_time,
        },
    });
}

static void* choreographer_thread(void* data)
{
    auto state = NonnullRefPtr { *static_cast<ChoreographerState*>(data) };
    state->unref();
    auto* looper = ALooper_prepare(0);
    ALooper_acquire(looper);
    state->choreographer = AChoreographer_getInstance();
    state->frame_timeline_functions = FrameTimelineFunctions::look_up();
    state->looper.store(looper);
    state->started.store(state->choreographer ? 1 : -1);
    while (state->choreographer && !state->stopping.load()) {
        if (!state->callback_posted) {
            // NB: The order matters: a request that comes after the check sees that it has to wake the looper.
            state->choreographer_is_idle.store(true);
            if (state->wants_refreshes()) {
                state->choreographer_is_idle.store(false);
                state->callback_posted = true;
                if (state->frame_timeline_functions.are_available())
                    state->frame_timeline_functions.post_vsync_callback(state->choreographer, choreographer_vsync_callback, state.ptr());
                else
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

    virtual void schedule(double refresh_rate) override
    {
        m_state->request_tick(refresh_rate);
    }

    virtual void did_receive_input_that_next_frame_shows() override
    {
        m_state->did_receive_input_that_next_frame_shows();
    }

    virtual Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) override
    {
        auto refresh = m_state->most_recent_refresh();
        if (!refresh.has_value() || refresh->time > now)
            return {};
        // A refresh may still be on its way from Choreographer or waiting for the touch sample of this frame.
        // Let the scheduled tick deliver the rendering opportunity with the scroll offset for that sample.
        if (m_state->tick_requested.load() && (m_state->previous_refresh != refresh->time || m_state->wait_for_input_timer->is_active()))
            return {};
        auto frame_interval = AK::Duration::from_nanoseconds(static_cast<i64>((1'000'000'000.0 / refresh_rate) + 0.5));
        if (now - refresh->time >= frame_interval)
            return {};
        return refresh->time;
    }

    virtual Optional<i64> frame_timeline_of_latest_tick() const override
    {
        return m_state->frame_timeline_of_last_frame.map([](auto const& timeline) { return timeline.id; });
    }

    virtual Optional<MonotonicTime> expected_presentation_time_of_latest_tick() const override
    {
        if (!m_state->frame_timeline_of_last_frame.has_value())
            return {};
        return m_state->frame_timeline_of_last_frame->expected_presentation_time;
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
