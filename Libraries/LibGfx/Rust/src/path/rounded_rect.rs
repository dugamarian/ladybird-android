/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether a path goes around a rect with rounded corners.
//!
//! A contour that runs along the axes, turns in quarters of ellipses or in points, and turns once in each corner goes
//! around such a rect: it ends where it starts, so it comes back along the opposite side as far as it went, and there is
//! room on each side for the corners at both of its ends.

use super::geometry::{PathElement, PathGeometry, Segment};
use crate::geometry::{FloatPoint, FloatRect, FloatSize};
use std::f32::consts::FRAC_1_SQRT_2;

/// The verbs of a contour with an arc in each corner and a line along each side, one of which starts in the middle of a
/// side, that is closed and has the next contour ready to start.
const MOST_VERBS: usize = 1 + 4 + 5 + 1 + 1;

/// How far points can be from where a rounded rect has them, as a part of the largest coordinate: several times what is
/// lost where the coordinates of an arc are rounded.
const TOLERANCE: f32 = 1.0 / (1 << 20) as f32;

/// How far an arc can be from a quarter of an ellipse beyond that, as a part of its larger radius: where the smaller one
/// is far smaller, what its ends are off by has the arc turn by that much less or more.
const TOLERANCE_OF_ARCS: f32 = 1e-4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Heading {
    Right,
    Down,
    Left,
    Up,
}

impl Heading {
    /// The way from one point to another, or none where it is not along an axis.
    fn between(from: FloatPoint, to: FloatPoint, tolerance: f32) -> Option<Self> {
        let (x, y) = (to.x - from.x, to.y - from.y);
        match (x.abs() > tolerance, y.abs() > tolerance) {
            (true, false) => Some(if x > 0.0 { Self::Right } else { Self::Left }),
            (false, true) => Some(if y > 0.0 { Self::Down } else { Self::Up }),
            _ => None,
        }
    }
}

/// The index of the corner that a contour turns in, clockwise from the top left one, or none where it turns back.
fn corner_between(from: Heading, to: Heading) -> Option<usize> {
    use Heading::{Down, Left, Right, Up};
    match (from, to) {
        (Up, Right) | (Left, Down) => Some(0),
        (Right, Down) | (Up, Left) => Some(1),
        (Down, Left) | (Right, Up) => Some(2),
        (Left, Up) | (Down, Right) => Some(3),
        _ => None,
    }
}

/// What a contour has gone through so far.
struct Contour {
    tolerance: f32,
    first_heading: Option<Heading>,
    heading: Option<Heading>,
    radii: [Option<FloatSize>; 4],
}

impl Contour {
    /// Has the contour turn into the heading with a corner of the radii. None where it was in that corner before.
    fn turn_to(&mut self, heading: Heading, radii: FloatSize) -> Option<()> {
        self.first_heading.get_or_insert(heading);
        let Some(previous) = self.heading.replace(heading).filter(|previous| *previous != heading) else {
            return Some(());
        };
        let radii_of_corner = &mut self.radii[corner_between(previous, heading)?];
        radii_of_corner.replace(radii).is_none().then_some(())
    }

    /// None for a segment that no rounded rect has.
    fn go_along(&mut self, segment: &Segment) -> Option<()> {
        let start = segment.start();
        let goes_nowhere = segment
            .points()
            .iter()
            .all(|point| (point.x - start.x).abs() <= self.tolerance && (point.y - start.y).abs() <= self.tolerance);
        if goes_nowhere {
            return Some(());
        }
        match *segment {
            Segment::Line([start, end]) => {
                self.turn_to(Heading::between(start, end, self.tolerance)?, FloatSize::default())
            }
            Segment::Conic([start, control, end], weight) => {
                let radii = FloatSize {
                    width: (end.x - start.x).abs(),
                    height: (end.y - start.y).abs(),
                };
                let larger_radius = radii.width.max(radii.height);
                let tolerance = self.tolerance.max(larger_radius * TOLERANCE_OF_ARCS);
                // The weight that has the conic be a quarter of an ellipse.
                if (weight - FRAC_1_SQRT_2).abs() * larger_radius > tolerance {
                    return None;
                }
                self.turn_to(Heading::between(start, control, tolerance)?, FloatSize::default())?;
                self.turn_to(Heading::between(control, end, tolerance)?, radii)
            }
            Segment::Quad(_) | Segment::Cubic(_) => None,
        }
    }
}

/// The rect that the path goes around and the radii of its corners, clockwise from the top left one, if what the path
/// fills is a rect with rounded corners. Radii that differ only as rounding has them do are given as the same.
pub fn rounded_rect_around(geometry: &PathGeometry) -> Option<(FloatRect, [FloatSize; 4])> {
    if !geometry.has_geometry() || geometry.verbs().len() > MOST_VERBS {
        return None;
    }
    let points = geometry.points().iter();
    let largest_coordinate = points.fold(0.0f32, |largest, point| largest.max(point.x.abs()).max(point.y.abs()));
    let mut contour = Contour {
        tolerance: largest_coordinate * TOLERANCE,
        first_heading: None,
        heading: None,
        radii: [None; 4],
    };

    let mut start = None;
    let mut end = FloatPoint::default();
    let (mut left, mut top) = (f32::INFINITY, f32::INFINITY);
    let (mut right, mut bottom) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for element in geometry.elements() {
        if let PathElement::MoveTo(point) = element {
            if start.replace(point).is_some() {
                return None;
            }
            end = point;
        } else {
            let segment = element.drawn_segment()?;
            contour.go_along(&segment)?;
            end = segment.end();
        }
        (left, top) = (left.min(end.x), top.min(end.y));
        (right, bottom) = (right.max(end.x), bottom.max(end.y));
    }
    // A fill closes a contour that ends somewhere else than it starts.
    contour.go_along(&Segment::Line([end, start?]))?;
    contour.turn_to(contour.first_heading?, FloatSize::default())?;

    let mut radii = [0.0; 8];
    for (radii, radii_of_corner) in radii.as_chunks_mut::<2>().0.iter_mut().zip(contour.radii) {
        let FloatSize { width, height } = radii_of_corner?;
        *radii = [width, height];
    }
    for index in 1..radii.len() {
        let radius = radii[index];
        let same = radii[..index]
            .iter()
            .find(|other| (radius - **other).abs() <= contour.tolerance);
        radii[index] = same.copied().unwrap_or(radius);
    }
    let radii_of_corners = std::array::from_fn(|corner| FloatSize {
        width: radii[2 * corner],
        height: radii[2 * corner + 1],
    });
    Some((FloatRect::new(left, top, right - left, bottom - top), radii_of_corners))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint_enums::WindingRule;
    use crate::path::Path;

    fn point(x: f32, y: f32) -> FloatPoint {
        FloatPoint { x, y }
    }

    fn size(width: f32, height: f32) -> FloatSize {
        FloatSize { width, height }
    }

    /// The path along a rounded rect as LibWeb traces it for `clip-path: inset()`.
    fn traced(rect: FloatRect, radii: [FloatSize; 4]) -> Path {
        let (left, top, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());
        let [top_left, top_right, bottom_right, bottom_left] = radii;
        let mut path = Path::new();
        let arc_to = |path: &mut Path, end: FloatPoint, radii: FloatSize| {
            if radii != FloatSize::default() {
                path.elliptical_arc_to(end, radii, 0.0, false, true);
            }
        };
        path.move_to(point(left + top_left.width, top));
        path.line_to(point(right - top_right.width, top));
        arc_to(&mut path, point(right, top + top_right.height), top_right);
        path.line_to(point(right, bottom - bottom_right.height));
        arc_to(&mut path, point(right - bottom_right.width, bottom), bottom_right);
        path.line_to(point(left + bottom_left.width, bottom));
        arc_to(&mut path, point(left, bottom - bottom_left.height), bottom_left);
        path.line_to(point(left, top + top_left.height));
        arc_to(&mut path, point(left + top_left.width, top), top_left);
        path.close();
        path
    }

    fn assert_goes_around(path: &Path, expected_rect: FloatRect, expected_radii: [FloatSize; 4]) {
        let (rect, radii) = path.as_rounded_rect().expect("the path goes around a rounded rect");
        let values = |rect: FloatRect, radii: [FloatSize; 4]| {
            [rect.x, rect.y, rect.width, rect.height]
                .into_iter()
                .chain(radii.into_iter().flat_map(|radii| [radii.width, radii.height]))
                .collect::<Vec<f32>>()
        };
        for (value, expected) in values(rect, radii)
            .into_iter()
            .zip(values(expected_rect, expected_radii))
        {
            assert!(
                (value - expected).abs() <= 0.004,
                "{rect:?} with {radii:?} is not {expected_rect:?} with {expected_radii:?}"
            );
        }
    }

    #[test]
    fn rounded_rects_are_known_wherever_they_are() {
        let of_every_corner = |radii: FloatSize| [radii; 4];
        let none = FloatSize::default();
        for rect in [
            FloatRect::new(0.0, 0.0, 100.0, 80.0),
            FloatRect::new(28.3, 1200.7, 1288.4, 1920.0),
            FloatRect::new(-17.1, -3000.9, 333.3, 77.7),
            FloatRect::new(3.7, 54_321.6, 410.2, 199.9),
        ] {
            for radii in [
                of_every_corner(none),
                of_every_corner(size(28.0, 28.0)),
                of_every_corner(size(12.3, 7.9)),
                [size(28.0, 28.0), size(28.0, 28.0), none, none],
                [size(3.0, 9.0), none, size(20.5, 20.5), size(1.1, 30.0)],
            ] {
                let path = traced(rect, radii);
                assert_goes_around(&path, rect, radii);
                let [scale, x, y] = [2.625, 40.3, -700.1];
                assert_goes_around(
                    &path.copy_transformed([scale, 0.0, 0.0, scale, x, y]),
                    FloatRect::new(
                        scale * rect.x + x,
                        scale * rect.y + y,
                        scale * rect.width,
                        scale * rect.height,
                    ),
                    radii.map(|radii| size(scale * radii.width, scale * radii.height)),
                );
            }
        }
    }

    // A GPU clips to a rounded rect without a mask only where its radii are the same.
    #[test]
    fn radii_that_rounding_alone_has_differ_are_the_same() {
        for step in 0..200 {
            let step = step as f32;
            let rect = FloatRect::new(28.0 - 0.137 * step, 900.3 + 41.7 * step, 1288.7 + 0.274 * step, 1920.2);
            let radius = 30.0 - 0.139 * step;
            let (_, radii) = traced(rect, [size(radius, radius); 4])
                .as_rounded_rect()
                .expect("the path goes around a rounded rect");
            let of_first_corner = size(radii[0].width, radii[0].width);
            assert_eq!(radii, [of_first_corner; 4], "at step {step}");
        }
    }

    #[test]
    fn ellipses_and_pills_are_rounded_rects() {
        for (center, radii) in [
            (point(50.0, 70.0), size(20.0, 20.0)),
            (point(672.3, 1496.1), size(333.3, 41.7)),
            (point(672.3, 7496.1), size(662.7, 12.3)),
        ] {
            // LibWeb traces an ellipse in quarter arcs from its rightmost point, and leaves it open.
            let mut path = Path::new();
            path.move_to(point(center.x + radii.width, center.y));
            for end in [
                point(center.x, center.y + radii.height),
                point(center.x - radii.width, center.y),
                point(center.x, center.y - radii.height),
                point(center.x + radii.width, center.y),
            ] {
                path.elliptical_arc_to(end, radii, 0.0, false, true);
            }
            let rect = FloatRect::new(
                center.x - radii.width,
                center.y - radii.height,
                2.0 * radii.width,
                2.0 * radii.height,
            );
            assert_goes_around(&path, rect, [radii; 4]);
        }
        for left in 0..100 {
            let rect = FloatRect::new(0.37 * left as f32, 1700.0 + 0.61 * left as f32, 230.3, 47.9);
            let radii = [size(rect.height / 2.0, rect.height / 2.0); 4];
            assert_goes_around(&traced(rect, radii), rect, radii);
        }
    }

    #[test]
    fn a_rounded_rect_can_be_traced_from_anywhere_in_either_direction() {
        let (radii, none) = (size(10.0, 5.0), FloatSize::default());
        // The points of two contours, each with whether an arc leads to it.
        let rounded = [
            (point(10.0, 0.0), true),
            (point(90.0, 0.0), false),
            (point(100.0, 5.0), true),
            (point(100.0, 55.0), false),
            (point(90.0, 60.0), true),
            (point(10.0, 60.0), false),
            (point(0.0, 55.0), true),
            (point(0.0, 5.0), false),
        ];
        let rounded_at_the_top = [
            (point(10.0, 0.0), true),
            (point(90.0, 0.0), false),
            (point(100.0, 5.0), true),
            (point(100.0, 60.0), false),
            (point(0.0, 60.0), false),
            (point(0.0, 5.0), false),
        ];
        let assert_known_if_traced = |points: &[(FloatPoint, bool)], first: usize, clockwise: bool, expected| {
            let start = points[first].0;
            let segment = |index: usize| {
                let (from, to) = (
                    points[(first + index) % points.len()],
                    points[(first + index + 1) % points.len()],
                );
                (if clockwise { to.0 } else { from.0 }, to.1)
            };
            let mut segments: Vec<(FloatPoint, bool)> = (0..points.len()).map(segment).collect();
            if !clockwise {
                segments.reverse();
            }
            for (starts_within_a_side, is_closed) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut segments = segments.clone();
                let mut start = start;
                if starts_within_a_side && let (end, false) = segments[0] {
                    start = point((start.x + end.x) / 2.0, (start.y + end.y) / 2.0);
                    segments.push((start, false));
                }
                // The line that closes the contour goes without saying.
                segments.pop_if(|(_, is_arc)| !is_closed && !*is_arc);
                let mut path = Path::new();
                path.move_to(start);
                for (end, is_arc) in segments {
                    if is_arc {
                        path.elliptical_arc_to(end, radii, 0.0, false, clockwise);
                    } else {
                        path.line_to(end);
                    }
                }
                if is_closed {
                    path.close();
                }
                assert_goes_around(&path, FloatRect::new(0.0, 0.0, 100.0, 60.0), expected);
            }
        };
        for clockwise in [true, false] {
            for first in 0..rounded.len() {
                assert_known_if_traced(&rounded, first, clockwise, [radii; 4]);
            }
            for first in 0..rounded_at_the_top.len() {
                assert_known_if_traced(&rounded_at_the_top, first, clockwise, [radii, radii, none, none]);
            }
        }
    }

    // What fills other pixels than the rounded rect.
    #[test]
    fn other_paths_are_no_rounded_rects() {
        let rect = FloatRect::new(10.0, 20.0, 100.0, 80.0);
        let radii = size(12.0, 12.0);
        let mut paths = vec![("nothing", Path::new())];
        let mut add = |name, trace: &dyn Fn(&mut Path)| {
            let mut path = Path::new();
            path.move_to(point(10.0, 20.0));
            trace(&mut path);
            assert!(!path.points().is_empty());
            paths.push((name, path));
        };
        add("a point", &|_| {});
        add("a line", &|path| path.line_to(point(60.0, 20.0)));
        add("a slanted side", &|path| {
            path.line_to(point(110.0, 20.5));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        add("a slanted side that closes the contour", &|path| {
            path.line_to(point(110.0, 20.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(11.0, 100.0));
        });
        add("a corner cut off", &|path| {
            path.line_to(point(98.0, 20.0));
            path.line_to(point(110.0, 32.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        add("a corner bitten off", &|path| {
            path.line_to(point(98.0, 20.0));
            path.elliptical_arc_to(point(110.0, 32.0), radii, 0.0, false, false);
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        add("a corner that bulges out", &|path| {
            path.line_to(point(98.0, 20.0));
            path.elliptical_arc_to(point(110.0, 32.0), radii, 0.0, true, true);
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        add("a corner of less than a quarter of an ellipse", &|path| {
            path.line_to(point(98.0, 20.0));
            path.elliptical_arc_to(point(110.0, 32.0), size(14.0, 14.0), 0.0, false, true);
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        // Around the same corner as an arc of a circle of the radius 6.3246.
        add("a corner of an ellipse that is turned", &|path| {
            path.line_to(point(103.6754, 20.0));
            let eighth_of_turn = std::f32::consts::FRAC_PI_4;
            path.elliptical_arc_to(point(110.0, 26.3246), size(10.0, 20.0), eighth_of_turn, false, true);
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        add("a corner of a quadratic curve", &|path| {
            path.line_to(point(98.0, 20.0));
            path.quadratic_bezier_curve_to(point(110.0, 20.0), point(110.0, 32.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        add("a corner of a cubic curve", &|path| {
            path.line_to(point(98.0, 20.0));
            path.cubic_bezier_curve_to(point(104.6, 20.0), point(110.0, 25.4), point(110.0, 32.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        add("two sides of another length", &|path| {
            path.line_to(point(110.0, 20.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(60.0, 100.0));
            path.line_to(point(60.0, 60.0));
            path.line_to(point(10.0, 60.0));
        });
        add("a side gone back", &|path| {
            path.line_to(point(130.0, 20.0));
            path.line_to(point(110.0, 20.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
        });
        add("a rect gone around twice", &|path| {
            for _ in 0..2 {
                path.line_to(point(110.0, 20.0));
                path.line_to(point(110.0, 100.0));
                path.line_to(point(10.0, 100.0));
                path.line_to(point(10.0, 20.0));
            }
        });
        add("a side that goes past the start", &|path| {
            path.line_to(point(110.0, 20.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
            path.line_to(point(10.0, 10.0));
        });
        add("two sides alone", &|path| {
            path.line_to(point(110.0, 20.0));
            path.line_to(point(110.0, 100.0));
        });
        add("a line before the rect", &|path| {
            path.line_to(point(60.0, 20.0));
            path.move_to(point(70.0, 20.0));
            path.line_to(point(110.0, 20.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(70.0, 100.0));
        });
        add("a line after the rect", &|path| {
            path.line_to(point(110.0, 20.0));
            path.line_to(point(110.0, 100.0));
            path.line_to(point(10.0, 100.0));
            path.close();
            path.line_to(point(60.0, 60.0));
        });
        let mut two_rects = traced(rect, [FloatSize::default(); 4]);
        two_rects.append_path(&traced(
            FloatRect::new(20.0, 30.0, 10.0, 10.0),
            [FloatSize::default(); 4],
        ));
        paths.push(("two rects", two_rects));
        let mut without_geometry = traced(rect, [radii; 4]);
        without_geometry.move_to(point(f32::NAN, 20.0));
        paths.push(("a rect before a point that is not finite", without_geometry));
        for (name, path) in paths {
            assert_eq!(path.as_rounded_rect(), None, "{name}");
        }
    }

    #[test]
    fn the_rounded_rect_of_a_path_holds_the_points_that_the_path_does() {
        for index in 0..60 {
            let part = |multiplier: f32| (0.317 + multiplier * index as f32).fract();
            let rect = FloatRect::new(
                300.0 * part(0.713) - 100.0,
                4000.0 * part(0.291),
                40.0 + 90.0 * part(0.577),
                30.0 + 70.0 * part(0.839),
            );
            let radii: [FloatSize; 4] = std::array::from_fn(|corner| {
                let corner = corner as f32;
                size(
                    rect.width * (0.05 + 0.45 * part(0.133 + 0.271 * corner)),
                    rect.height * (0.05 + 0.45 * part(0.457 + 0.193 * corner)),
                )
            });
            let path = traced(rect, radii);
            let (rect, radii) = path.as_rounded_rect().expect("the path goes around a rounded rect");
            let holds = |x: f32, y: f32| {
                let (from_left, from_right) = (x - rect.x, rect.right() - x);
                let (from_top, from_bottom) = (y - rect.y, rect.bottom() - y);
                let is_inside_corner = |radii: FloatSize, from_side: f32, from_end: f32| {
                    let across = (1.0 - from_side / radii.width).max(0.0);
                    let along = (1.0 - from_end / radii.height).max(0.0);
                    across * across + along * along <= 1.0
                };
                from_left.min(from_right).min(from_top).min(from_bottom) >= 0.0
                    && is_inside_corner(radii[0], from_left, from_top)
                    && is_inside_corner(radii[1], from_right, from_top)
                    && is_inside_corner(radii[2], from_right, from_bottom)
                    && is_inside_corner(radii[3], from_left, from_bottom)
            };
            for step in 0..2500 {
                let x = rect.x - 3.0 + (rect.width + 6.0) * (step % 50) as f32 / 49.0;
                let y = rect.y - 3.0 + (rect.height + 6.0) * (step / 50) as f32 / 49.0;
                let held_around =
                    [(-0.01, 0.0), (0.01, 0.0), (0.0, -0.01), (0.0, 0.01)].map(|(dx, dy)| holds(x + dx, y + dy));
                // Rounding decides on which side of the edge a point is that lies on it.
                if held_around.iter().all(|is_held| *is_held == held_around[0]) {
                    let is_held = path.contains(x, y, WindingRule::Nonzero);
                    assert_eq!(is_held, held_around[0], "({x}, {y}) of {rect:?} with {radii:?}");
                }
            }
        }
    }
}
