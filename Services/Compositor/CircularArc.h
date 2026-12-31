/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGfx/PathData.h>
#include <LibGfx/Point.h>

namespace Compositor {

// A path that is an arc of a circle and nothing else, or the sector that the arc and two radii enclose.
struct CircularArc {
    Gfx::FloatPoint center;
    float radius { 0 };
    // In degrees, from the x axis towards the y axis. The arc turns by less than 360 degrees unless it is the circle.
    float start_angle { 0 };
    float sweep_angle { 0 };
    bool is_whole_circle { false };
    // Whether the path goes from the center to the start of the arc, so that filling it fills the sector. Filling an
    // arc without the center fills what a straight line between its ends cuts off the circle.
    bool goes_through_center { false };
    // Whether a stroke of the path goes on from the end to the start.
    bool is_closed { false };
};

Optional<CircularArc> circular_arc_of(Gfx::PathData const&);

}
