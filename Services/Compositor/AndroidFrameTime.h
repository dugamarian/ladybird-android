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

}
