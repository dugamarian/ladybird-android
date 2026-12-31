/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/Vector.h>
#include <Compositor/CircularArc.h>
#include <LibTest/TestCase.h>

using Compositor::circular_arc_of;
using Gfx::PathVerb;

// Paths as Libraries/LibGfx/Rust/src/path/arcs.rs makes them.
struct TestPath {
    Vector<PathVerb> verbs;
    Vector<Gfx::FloatPoint> points;
    Vector<float> conic_weights;

    void move_to(Gfx::FloatPoint point)
    {
        verbs.append(PathVerb::Move);
        points.append(point);
    }

    void line_to(Gfx::FloatPoint point)
    {
        verbs.append(PathVerb::Line);
        points.append(point);
    }

    void close() { verbs.append(PathVerb::Close); }

    static Gfx::FloatPoint point_on_ellipse(Gfx::FloatPoint center, Gfx::FloatPoint radii, double angle, double scale = 1)
    {
        return {
            static_cast<float>(center.x() + radii.x() * scale * AK::cos(angle)),
            static_cast<float>(center.y() + radii.y() * scale * AK::sin(angle)),
        };
    }

    // The path has got to the start of the arc.
    void arc(Gfx::FloatPoint center, Gfx::FloatPoint radii, double start_angle, double sweep_angle)
    {
        auto conic_count = max(1, static_cast<int>(AK::ceil(AK::abs(sweep_angle) / (2 * AK::Pi<double> / 3) - 1e-9)));
        auto half_angle = sweep_angle / conic_count / 2;
        for (int i = 0; i < conic_count; ++i) {
            verbs.append(PathVerb::Conic);
            points.append(point_on_ellipse(center, radii, start_angle + (2 * i + 1) * half_angle, 1 / AK::cos(half_angle)));
            points.append(point_on_ellipse(center, radii, start_angle + (2 * i + 2) * half_angle));
            conic_weights.append(static_cast<float>(AK::cos(half_angle)));
        }
    }

    Gfx::PathData data() const { return { verbs.span(), points.span(), conic_weights.span(), Gfx::WindingRule::Nonzero }; }
};

static TestPath path_of_arc(Gfx::FloatPoint center, Gfx::FloatPoint radii, double start_angle, double sweep_angle)
{
    TestPath path;
    path.move_to(TestPath::point_on_ellipse(center, radii, start_angle));
    path.arc(center, radii, start_angle, sweep_angle);
    return path;
}

static bool are_same_angle(float degrees, double radians)
{
    auto difference = AK::fmod(static_cast<double>(degrees) - radians * 180 / AK::Pi<double>, 360.0);
    return AK::abs(difference) < 0.01 || AK::abs(difference) > 359.99;
}

TEST_CASE(arcs_of_circles)
{
    for (auto radius : { 1.f, 20.f, 317.3f, 4000.f }) {
        for (auto start_angle : { 0., 1.3, 4., -2.7 }) {
            for (auto sweep_angle : { 0.2, 1.1, AK::Pi<double>, 4.4, 6.2, -0.7, -3.9 }) {
                Gfx::FloatPoint center { 312.7f, 88.1f };
                auto path = path_of_arc(center, { radius, radius }, start_angle, sweep_angle);
                auto arc = circular_arc_of(path.data());
                // The coordinates are too coarse for the smallest circle, this far from the origin.
                if (!arc.has_value()) {
                    EXPECT_EQ(radius, 1.f);
                    continue;
                }
                EXPECT_APPROXIMATE_WITH_ERROR(arc->center.x(), center.x(), radius * 0.001f);
                EXPECT_APPROXIMATE_WITH_ERROR(arc->center.y(), center.y(), radius * 0.001f);
                EXPECT_APPROXIMATE_WITH_ERROR(arc->radius, radius, radius * 0.001f);
                EXPECT_APPROXIMATE_WITH_ERROR(static_cast<double>(arc->sweep_angle), sweep_angle * 180 / AK::Pi<double>, 0.01);
                EXPECT(are_same_angle(arc->start_angle, start_angle));
                EXPECT(!arc->is_whole_circle);
                EXPECT(!arc->goes_through_center);
                EXPECT(!arc->is_closed);
            }
        }
    }
}

TEST_CASE(whole_circles)
{
    Gfx::FloatPoint center { 50, 60 };
    for (auto sweep_angle : { 2 * AK::Pi<double>, -2 * AK::Pi<double> }) {
        auto path = path_of_arc(center, { 40, 40 }, 0.6, sweep_angle);
        auto arc = circular_arc_of(path.data());
        EXPECT(arc.has_value());
        EXPECT(arc->is_whole_circle);
        EXPECT(!arc->is_closed);
        path.close();
        path.move_to({ 1, 2 });
        arc = circular_arc_of(path.data());
        EXPECT(arc.has_value());
        EXPECT(arc->is_whole_circle);
        EXPECT(arc->is_closed);
    }
    // One and a half turns.
    EXPECT(!circular_arc_of(path_of_arc(center, { 40, 40 }, 0.6, 3 * AK::Pi<double>).data()).has_value());
}

TEST_CASE(sectors)
{
    Gfx::FloatPoint center { 150, 60 };
    auto path_from = [&](Gfx::FloatPoint point, Gfx::FloatPoint last_point) {
        TestPath path;
        path.move_to(point);
        path.line_to(TestPath::point_on_ellipse(center, { 40, 40 }, 2));
        path.arc(center, { 40, 40 }, 2, 4);
        path.line_to(last_point);
        return path;
    };
    auto arc = circular_arc_of(path_from(center, center).data());
    EXPECT(arc.has_value());
    EXPECT(arc->goes_through_center);
    EXPECT(!circular_arc_of(path_from({ 151, 60 }, { 151, 60 }).data()).has_value());
    EXPECT(!circular_arc_of(path_from(center, { 151, 60 }).data()).has_value());
}

TEST_CASE(paths_that_are_no_arcs_of_circles)
{
    Gfx::FloatPoint center { 150, 60 };
    EXPECT(!circular_arc_of({}).has_value());
    EXPECT(!circular_arc_of(path_of_arc(center, { 40, 41 }, 1, 2).data()).has_value());

    // A line follows the arc.
    auto path = path_of_arc(center, { 40, 40 }, 1, 2);
    path.line_to(center);
    EXPECT(!circular_arc_of(path.data()).has_value());

    // An arc of another circle follows it, which goes on smoothly.
    path = path_of_arc(center, { 40, 40 }, 0, 2);
    auto end = TestPath::point_on_ellipse(center, { 40, 40 }, 2);
    path.arc(TestPath::point_on_ellipse(end, { 60, 60 }, 2 + AK::Pi<double>), { 60, 60 }, 2, 1);
    EXPECT(!circular_arc_of(path.data()).has_value());

    // The arc turns back.
    path = path_of_arc(center, { 40, 40 }, 0, 2);
    path.arc(center, { 40, 40 }, 2, -1);
    EXPECT(!circular_arc_of(path.data()).has_value());

    // A conic between the same points that is less round.
    path = path_of_arc(center, { 40, 40 }, 0, 2);
    path.conic_weights[0] *= 0.9f;
    EXPECT(!circular_arc_of(path.data()).has_value());
}
