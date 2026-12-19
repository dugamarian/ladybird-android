/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Time.h>

namespace Compositor {

class VSyncScheduler {
    AK_MAKE_NONCOPYABLE(VSyncScheduler);
    AK_MAKE_NONMOVABLE(VSyncScheduler);

public:
    virtual ~VSyncScheduler() = default;

    virtual void schedule(double refresh_rate) = 0;
    virtual Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) = 0;
    virtual void did_receive_input_that_next_frame_shows() { }
    // The refresh that Android would have the frame of the latest tick shown at, by the name that it gives it. Nothing
    // elsewhere, or where Android doesn't say. See VSyncSchedulerAndroid.cpp.
    virtual Optional<i64> frame_timeline_of_latest_tick() const { return {}; }
    virtual Optional<MonotonicTime> expected_presentation_time_of_latest_tick() const { return {}; }

    // For a scheduler that does not follow the display by itself.
    virtual void did_refresh_display(MonotonicTime, AK::Duration) { }

protected:
    VSyncScheduler() = default;
};

OwnPtr<VSyncScheduler> create_vsync_scheduler(Optional<u64> display_id, Function<void(MonotonicTime)>&&);

#if defined(AK_OS_ANDROID)
// Times frames by Android's Choreographer. If there's none, the callback stays with the caller. See
// VSyncSchedulerAndroid.cpp.
OwnPtr<VSyncScheduler> create_choreographer_vsync_scheduler(Function<void(MonotonicTime)>& tick_callback);
#endif

}
