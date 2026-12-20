/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/AndroidFrameTime.h>
#include <Compositor/VSyncScheduler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibTest/TestCase.h>

TEST_CASE(requests_before_a_tick_are_coalesced)
{
    Core::EventLoop event_loop;
    int tick_count = 0;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { event_loop.quit(0); });
    auto after_tick = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(50), [&] { event_loop.quit(0); });
    auto scheduler = Compositor::create_vsync_scheduler({}, [&](MonotonicTime) {
        ++tick_count;
        if (tick_count == 1)
            after_tick->start();
    });

    timeout->start();
    scheduler->schedule(120);
    scheduler->schedule(120);
    scheduler->schedule(120);
    event_loop.exec();

    EXPECT_EQ(tick_count, 1);
}

TEST_CASE(a_tick_callback_can_request_the_next_tick)
{
    Core::EventLoop event_loop;
    int tick_count = 0;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { event_loop.quit(0); });
    OwnPtr<Compositor::VSyncScheduler> scheduler;
    scheduler = Compositor::create_vsync_scheduler({}, [&](MonotonicTime) {
        if (++tick_count == 1)
            scheduler->schedule(120);
        else
            event_loop.quit(0);
    });

    timeout->start();
    scheduler->schedule(120);
    event_loop.exec();

    EXPECT_EQ(tick_count, 2);
}

TEST_CASE(a_refresh_rate_change_rearms_the_pending_tick)
{
    Core::EventLoop event_loop;
    int tick_count = 0;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { event_loop.quit(0); });
    auto scheduler = Compositor::create_vsync_scheduler({}, [&](MonotonicTime) {
        ++tick_count;
        event_loop.quit(0);
    });

    timeout->start();
    scheduler->schedule(0.1);
    scheduler->schedule(120);
    event_loop.exec();

    EXPECT_EQ(tick_count, 1);
}

TEST_CASE(android_refresh_intervals_are_independent_of_callback_latency)
{
    constexpr i64 start = 1'000'000'000;
    for (auto hz : { 60, 90, 120 }) {
        auto interval = start / hz;
        auto late = Compositor::android_frame_time_ns(start, start + interval * 3 / 4);
        auto next = Compositor::android_frame_time_ns(start + interval, start + interval);
        EXPECT_EQ(next - late, interval);
        // Missing a refresh must leave a gap in the clock.
        EXPECT_EQ(Compositor::android_frame_time_ns(start + 3 * interval, start + 4 * interval) - next, 2 * interval);
    }
    EXPECT_EQ(Compositor::android_frame_time_ns(-1, start), start);
    EXPECT_EQ(Compositor::android_frame_time_ns(0, start), start);
    EXPECT_EQ(Compositor::android_frame_time_ns(start + 1, start), start);
}

TEST_CASE(android_waits_only_for_missing_input)
{
    constexpr i64 refresh = 1'000'000'000;
    for (auto hz : { 60, 90, 120 }) {
        auto previous = refresh - refresh / hz;
        // A sample can reach the event loop before the Choreographer notification.
        EXPECT(!Compositor::android_should_wait_for_input(previous, refresh, refresh, true, false));
        EXPECT(!Compositor::android_should_wait_for_input(previous, refresh, refresh + 1, true, false));
        // After a pause, catch up with the current sample. During a drag, show a pending late step immediately.
        EXPECT(Compositor::android_should_wait_for_input(previous, refresh, refresh - 1, true, false));
        EXPECT(!Compositor::android_should_wait_for_input(previous, refresh, refresh - 1, true, true));
        EXPECT(Compositor::android_should_wait_for_input(previous, refresh, refresh - 1, false, true));
        EXPECT(!Compositor::android_should_wait_for_input(previous, refresh, previous, false, true));
    }
}
