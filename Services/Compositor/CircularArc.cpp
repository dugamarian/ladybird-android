/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <Compositor/CircularArc.h>

namespace Compositor {

// What the rounding of the coordinates to floats leaves of the arc is well below this, in radii. An arc that is too
// short to tell its circle by does not get there, and stays a path.
static constexpr double largest_error = 5e-5;

static constexpr size_t most_conics = 8;

static double length(Gfx::Point<double> offset)
{
    return AK::sqrt(offset.x() * offset.x() + offset.y() * offset.y());
}

Optional<CircularArc> circular_arc_of(Gfx::PathData const& path)
{
    auto verbs = path.verbs;
    // The point that a script leaves the path at once it has closed it.
    if (verbs.size() > 2 && verbs.last() == Gfx::PathVerb::Move)
        verbs = verbs.trim(verbs.size() - 1);

    // OPTIMIZATION: The verbs rule out nearly every path.
    if (verbs.size() < 2 || verbs[0] != Gfx::PathVerb::Move)
        return {};
    auto goes_through_center = verbs[1] == Gfx::PathVerb::Line;
    size_t const first_conic_verb = goes_through_center ? 2 : 1;
    auto next_verb = first_conic_verb;
    while (next_verb < verbs.size() && verbs[next_verb] == Gfx::PathVerb::Conic)
        ++next_verb;
    auto conic_count = next_verb - first_conic_verb;
    if (conic_count == 0 || conic_count > most_conics)
        return {};
    auto returns_to_center = goes_through_center && next_verb < verbs.size() && verbs[next_verb] == Gfx::PathVerb::Line;
    if (returns_to_center)
        ++next_verb;
    auto is_closed = next_verb < verbs.size() && verbs[next_verb] == Gfx::PathVerb::Close;
    if (is_closed)
        ++next_verb;
    if (next_verb != verbs.size())
        return {};

    auto point = [&](size_t index) { return path.points[index].to_type<double>(); };
    size_t const index_of_start = goes_through_center ? 1 : 0;
    auto start = point(index_of_start);

    // The tangents at the ends of a conic meet at its control point. Its weight is the cosine of half the angle by which
    // it turns, which gives how far the center lies beyond the line between the ends.
    auto squared_weight = static_cast<double>(path.conic_weights[0]) * static_cast<double>(path.conic_weights[0]);
    if (!(squared_weight > 0 && squared_weight < 1))
        return {};
    auto middle_of_ends = (start + point(index_of_start + 2)) * 0.5;
    auto center = middle_of_ends - (point(index_of_start + 1) - middle_of_ends) * (squared_weight / (1 - squared_weight));
    auto radius = length(start - center);
    if (!(radius > 0) || !isfinite(radius))
        return {};

    auto is_at = [&](Gfx::Point<double> actual, Gfx::Point<double> expected, double scale) {
        return length(actual - expected) <= largest_error * radius * scale;
    };
    auto from = start - center;
    double sweep = 0;
    for (size_t i = 0; i < conic_count; ++i) {
        double weight = path.conic_weights[i];
        if (!(weight > 0 && weight < 1))
            return {};
        auto to = point(index_of_start + 2 * i + 2) - center;
        auto turn = AK::atan2(from.x() * to.y() - from.y() * to.x(), from.x() * to.x() + from.y() * to.y());
        if (AK::abs(length(to) - radius) > largest_error * radius)
            return {};
        if (AK::abs(AK::cos(turn / 2) - weight) > largest_error)
            return {};
        auto control = center + (from + to) * (0.5 / (weight * weight));
        if (!is_at(point(index_of_start + 2 * i + 1), control, 1 / weight))
            return {};
        if (turn == 0 || (sweep != 0 && (turn < 0) != (sweep < 0)))
            return {};
        sweep += turn;
        from = to;
    }

    if (goes_through_center && !is_at(point(0), center, 1))
        return {};
    if (returns_to_center && !is_at(point(index_of_start + 2 * conic_count + 1), center, 1))
        return {};

    auto is_whole_circle = AK::abs(sweep) > 2 * AK::Pi<double> - 4 * largest_error;
    // An arc that goes over itself is no single arc.
    if (is_whole_circle && !is_at(point(index_of_start + 2 * conic_count), start, 4))
        return {};

    auto to_degrees = [](double angle) { return static_cast<float>(angle * 180 / AK::Pi<double>); };
    auto from_center_to_start = start - center;
    return CircularArc {
        .center = center.to_type<float>(),
        .radius = static_cast<float>(radius),
        .start_angle = to_degrees(AK::atan2(from_center_to_start.y(), from_center_to_start.x())),
        .sweep_angle = is_whole_circle ? copysign(360.0f, static_cast<float>(sweep)) : to_degrees(sweep),
        .is_whole_circle = is_whole_circle,
        .goes_through_center = goes_through_center,
        .is_closed = is_closed,
    };
}

}
