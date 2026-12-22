/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <stdint.h>

namespace Compositor {

// Choreographer and MonotonicTime both use CLOCK_MONOTONIC. Callback latency can vary by more
// than half a display interval, enough for PacedTickRequest to skip the next refresh.
constexpr int64_t android_frame_time_ns(int64_t vsync_ns, int64_t callback_ns)
{
    return vsync_ns > 0 && vsync_ns <= callback_ns ? vsync_ns : callback_ns;
}

// A touch can reach the compositor before the refresh notification on the other thread.
// If the previous refresh had no frame, wait only when the pending sample predates this refresh.
constexpr bool android_should_wait_for_input(int64_t previous_refresh_ns, int64_t refresh_ns, int64_t last_input_ns, bool pending_input, bool had_previous_frame)
{
    if (last_input_ns <= previous_refresh_ns)
        return false;
    return !pending_input || (!had_previous_frame && last_input_ns < refresh_ns);
}

}
