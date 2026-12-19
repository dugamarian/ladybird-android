/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/NonnullRefPtr.h>
#include <Compositor/AndroidFrameTime.h>
#include <Compositor/VSyncScheduler.h>
#include <LibCore/AndroidTrace.h>
#include <LibCore/EventLoop.h>
#include <android/choreographer.h>
#include <android/looper.h>
#include <pthread.h>
#include <sched.h>

namespace Compositor {

// Android tells apps when the display refreshes through its Choreographer, which runs on a thread with a looper. Frames
// timed by it reach the display evenly, where a timer drifts against the display and now and then skips a refresh.
class ChoreographerState final : public AtomicRefCounted<ChoreographerState> {
public:
    ChoreographerState(Core::EventLoop& event_loop, Function<void(MonotonicTime)>&& tick_callback)
        : event_loop(event_loop)
        , tick_callback(move(tick_callback))
    {
    }

    Core::EventLoop& event_loop;
    Function<void(MonotonicTime)> tick_callback;
    Atomic<bool> tick_requested { false };
    Atomic<bool> stopping { false };
    Atomic<bool> valid { true };
    Atomic<i64> most_recent_tick_time_nanoseconds { 0 };
    Atomic<ALooper*> looper { nullptr };
    Atomic<int> started { 0 }; // 0 while starting, 1 once the Choreographer runs, -1 if there is none.
    // Only the Choreographer thread uses these.
    AChoreographer* choreographer { nullptr };
    bool callback_posted { false };
};

static void choreographer_frame_callback(int64_t vsync_ns, void* data)
{
    auto& state = *static_cast<ChoreographerState*>(data);
    state.callback_posted = false;
    auto callback_time = MonotonicTime::now();
    auto frame_ns = android_frame_time_ns(vsync_ns, callback_time.nanoseconds());
    auto frame_time = MonotonicTime {} + AK::Duration::from_nanoseconds(frame_ns);
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
    if (ATrace_isEnabled()) {
        auto previous = state.most_recent_tick_time_nanoseconds.load();
        if (previous)
            ATrace_setCounter("Ladybird.TickIntervalNs", frame_ns - previous);
        ATrace_setCounter("Ladybird.CallbackDelayNs", callback_time.nanoseconds() - frame_ns);
    }
#endif
    state.most_recent_tick_time_nanoseconds.store(frame_ns);
    if (!state.tick_requested.exchange(false))
        return;
    state.event_loop.deferred_invoke([state = NonnullRefPtr { state }, frame_time] {
#ifdef LADYBIRD_ANDROID_FRAME_TRACING
        if (ATrace_isEnabled())
            ATrace_setCounter("Ladybird.TickAgeNs", (MonotonicTime::now() - frame_time).to_nanoseconds());
#endif
        if (state->valid.load())
            state->tick_callback(frame_time);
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
        if (state->tick_requested.load() && !state->callback_posted) {
            state->callback_posted = true;
            AChoreographer_postFrameCallback64(state->choreographer, choreographer_frame_callback, state.ptr());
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
        m_state->valid.store(false);
        m_state->stopping.store(true);
        ALooper_wake(m_state->looper.load());
        pthread_join(m_thread, nullptr);
    }

    virtual void schedule(double) override
    {
        if (!m_state->tick_requested.exchange(true))
            ALooper_wake(m_state->looper.load());
    }

    virtual Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) override
    {
        auto tick_time_nanoseconds = m_state->most_recent_tick_time_nanoseconds.load();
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
