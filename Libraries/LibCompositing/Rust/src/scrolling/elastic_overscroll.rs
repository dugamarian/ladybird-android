/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How far a touchpad or a finger has pulled one scroller past the edges of its scroll range, and how the scroller springs
//! back.
// A stretch has the sign of the scroll offset direction it extends: a negative y is a scroller pulled past its top.
// Deltas, stretches and the scrollport are in the same pixels. Velocities are in those pixels per second.

use super::{ScrollFeel, max, min};
use crate::time::MonotonicTime;
use ak::math;
use libgfx_rust::{FloatPoint, FloatSize};

// On a touchpad, a pull stretches by the overscroll divided by the stiffness, and a released stretch S0 with velocity V0 is
// (S0 + amplitude * V0 * t) * exp(-t * stiffness / period) after t seconds.
const RUBBER_BAND_STIFFNESS: f64 = 20.0;
const RUBBER_BAND_AMPLITUDE: f64 = 0.31;
const RUBBER_BAND_PERIOD: f64 = 1.6;
const REBOUND_DECAY_PER_SECOND: f64 = RUBBER_BAND_STIFFNESS / RUBBER_BAND_PERIOD;

// On a touchscreen, a finger that has pulled a scroller by x past the edge of a scrollport of length l stretches it by
// (1 - 1 / (x * coefficient / l + 1)) * l, as UIKit does: by about half as far as the finger at first, less and less from
// there on, and never by all of l.
const TOUCHSCREEN_RUBBER_BAND_COEFFICIENT: f64 = 0.55;
// There, a released stretch comes back as a mass on a damped spring does. Flutter fitted this spring to UIKit's scroll
// views. It is overdamped: the stretch comes back without swinging past the edge.
const TOUCHSCREEN_SPRING_MASS: f64 = 0.5;
const TOUCHSCREEN_SPRING_STIFFNESS: f64 = 100.0;
const TOUCHSCREEN_SPRING_DAMPING_RATIO: f64 = 1.1;
// Past this pull, a stretch grows by less than a pixel for every hundred pixels of it.
const LONGEST_TOUCHSCREEN_PULL_AS_SHARE_OF_SCROLLPORT: f32 = 100.0;

const LARGEST_BOUNCE_AS_SHARE_OF_SCROLLPORT: f64 = 0.2;
const SCREEN_PIXELS_OF_STRETCH_THAT_COUNT_AS_SPRUNG_BACK: f32 = 1.0;

pub struct ElasticOverscroll {
    feel: ScrollFeel,
    scrollport_size: FloatSize,
    screen_pixels_per_pixel: f32,
    held_stretch: FloatPoint,
    // How far a finger on a touchscreen has pulled past the edges, which the held stretch follows.
    held_pull: FloatPoint,
    rebound: Option<Rebound>,
}

struct Rebound {
    started_at: MonotonicTime,
    initial_stretch: FloatPoint,
    initial_velocity: FloatPoint,
    current_stretch: FloatPoint,
}

// The rates per second at which the two motions of the touchscreen's spring die out, the slower one first.
fn touchscreen_spring_decay_rates() -> (f64, f64) {
    let damping =
        TOUCHSCREEN_SPRING_DAMPING_RATIO * 2.0 * (TOUCHSCREEN_SPRING_MASS * TOUCHSCREEN_SPRING_STIFFNESS).sqrt();
    let spread = (damping * damping - 4.0 * TOUCHSCREEN_SPRING_MASS * TOUCHSCREEN_SPRING_STIFFNESS).sqrt();
    (
        (damping - spread) / (2.0 * TOUCHSCREEN_SPRING_MASS),
        (damping + spread) / (2.0 * TOUCHSCREEN_SPRING_MASS),
    )
}

// The stretch and its velocity, the given time after the touchscreen's spring was let go with the given ones.
fn touchscreen_spring_at(initial_stretch: f64, initial_velocity: f64, elapsed_seconds: f64) -> (f64, f64) {
    let (slow_decay_rate, fast_decay_rate) = touchscreen_spring_decay_rates();
    let slow_amplitude = (initial_velocity + fast_decay_rate * initial_stretch) / (fast_decay_rate - slow_decay_rate);
    let fast_amplitude = initial_stretch - slow_amplitude;
    let slow_motion = slow_amplitude * math::exp(-slow_decay_rate * elapsed_seconds);
    let fast_motion = fast_amplitude * math::exp(-fast_decay_rate * elapsed_seconds);
    (
        slow_motion + fast_motion,
        -slow_decay_rate * slow_motion - fast_decay_rate * fast_motion,
    )
}

// How far past its edge the touchscreen's spring takes a scroller that reaches the edge with a speed of 1, at the most.
fn touchscreen_bounce_per_unit_of_speed() -> f64 {
    let (slow_decay_rate, fast_decay_rate) = touchscreen_spring_decay_rates();
    let time_of_farthest_stretch = math::log(fast_decay_rate / slow_decay_rate) / (fast_decay_rate - slow_decay_rate);
    touchscreen_spring_at(0.0, 1.0, time_of_farthest_stretch).0
}

fn touchscreen_stretch_for_pull(pull: f32, scrollport_length: f32) -> f32 {
    if pull == 0.0 || scrollport_length <= 0.0 {
        return 0.0;
    }
    let length = scrollport_length as f64;
    let pull_share = pull.abs() as f64 * TOUCHSCREEN_RUBBER_BAND_COEFFICIENT / length;
    let stretch = (1.0 - 1.0 / (pull_share + 1.0)) * length;
    (stretch as f32).copysign(pull)
}

fn touchscreen_pull_for_stretch(stretch: f32, scrollport_length: f32) -> f32 {
    if stretch == 0.0 || scrollport_length <= 0.0 {
        return 0.0;
    }
    let length = scrollport_length as f64;
    let stretch_length = min(stretch.abs() as f64, length * 0.99);
    let pull = stretch_length * length / (TOUCHSCREEN_RUBBER_BAND_COEFFICIENT * (length - stretch_length));
    (pull as f32).copysign(stretch)
}

// A scroller released at its edge with speed V bounces out to amplitude * V / (decay * e) on a touchpad, and to
// touchscreen_bounce_per_unit_of_speed() * V on a touchscreen. Wheel events carry no timestamps, so the speed measured for
// events that were handled in a burst can be far above any real one.
fn fastest_release_speed_for(feel: ScrollFeel, scrollport_length: f32) -> f32 {
    let largest_bounce = LARGEST_BOUNCE_AS_SHARE_OF_SCROLLPORT * scrollport_length as f64;
    let fastest_release_speed = match feel {
        ScrollFeel::Touchpad => largest_bounce * REBOUND_DECAY_PER_SECOND * std::f64::consts::E / RUBBER_BAND_AMPLITUDE,
        ScrollFeel::Touchscreen => largest_bounce / touchscreen_bounce_per_unit_of_speed(),
    };
    fastest_release_speed as f32
}

impl ElasticOverscroll {
    /// A scroller that is shown magnified takes up `screen_pixels_per_pixel` pixels of the screen with each of its own.
    pub fn new(scrollport_size: FloatSize, screen_pixels_per_pixel: f32, feel: ScrollFeel) -> Self {
        Self {
            feel,
            scrollport_size,
            screen_pixels_per_pixel,
            held_stretch: FloatPoint::default(),
            held_pull: FloatPoint::default(),
            rebound: None,
        }
    }

    /// Whole pixels of the screen, like the scroll offsets the stretch is presented with.
    pub fn stretch(&self) -> FloatPoint {
        let unrounded_stretch = self
            .rebound
            .as_ref()
            .map_or(self.held_stretch, |rebound| rebound.current_stretch);
        FloatPoint {
            x: (unrounded_stretch.x * self.screen_pixels_per_pixel).trunc() / self.screen_pixels_per_pixel,
            y: (unrounded_stretch.y * self.screen_pixels_per_pixel).trunc() / self.screen_pixels_per_pixel,
        }
    }

    fn touchscreen_stretch_for(&self, pull: FloatPoint) -> FloatPoint {
        FloatPoint {
            x: touchscreen_stretch_for_pull(pull.x, self.scrollport_size.width),
            y: touchscreen_stretch_for_pull(pull.y, self.scrollport_size.height),
        }
    }
}

fn relax_axis_by(stretch: &mut f32, delta: f32) -> f32 {
    let delta_points_back_to_scroll_range = (*stretch > 0.0 && delta < 0.0) || (*stretch < 0.0 && delta > 0.0);
    if !delta_points_back_to_scroll_range {
        return delta;
    }
    if delta.abs() <= stretch.abs() {
        *stretch += delta;
        return 0.0;
    }
    let delta_left_to_scroll_with = delta + *stretch;
    *stretch = 0.0;
    delta_left_to_scroll_with
}

impl ElasticOverscroll {
    /// The fingers moved by `delta`. The part of it that points back to the scroll range relaxes the stretch, and the
    /// rest is returned to scroll with. The fingers take a rebound over from where it has got to.
    pub fn relax_by(&mut self, delta: FloatPoint) -> FloatPoint {
        if let Some(rebound) = self.rebound.take() {
            self.held_stretch = rebound.current_stretch;
            self.held_pull = FloatPoint {
                x: touchscreen_pull_for_stretch(self.held_stretch.x, self.scrollport_size.width),
                y: touchscreen_pull_for_stretch(self.held_stretch.y, self.scrollport_size.height),
            };
        }
        match self.feel {
            ScrollFeel::Touchpad => FloatPoint {
                x: relax_axis_by(&mut self.held_stretch.x, delta.x),
                y: relax_axis_by(&mut self.held_stretch.y, delta.y),
            },
            // A finger that moves back moves the stretch back along the same curve that it stretched along.
            ScrollFeel::Touchscreen => {
                let delta_left_to_scroll_with = FloatPoint {
                    x: relax_axis_by(&mut self.held_pull.x, delta.x),
                    y: relax_axis_by(&mut self.held_pull.y, delta.y),
                };
                self.held_stretch = self.touchscreen_stretch_for(self.held_pull);
                delta_left_to_scroll_with
            }
        }
    }

    /// The fingers moved by `overscroll_delta` further past an edge the scroller is already at.
    pub fn pull_by(&mut self, overscroll_delta: FloatPoint) {
        assert!(self.rebound.is_none());
        match self.feel {
            ScrollFeel::Touchpad => {
                let stretch_delta = overscroll_delta.scaled((1.0 / RUBBER_BAND_STIFFNESS) as f32);
                self.held_stretch = FloatPoint {
                    x: (self.held_stretch.x + stretch_delta.x)
                        .clamp(-self.scrollport_size.width, self.scrollport_size.width),
                    y: (self.held_stretch.y + stretch_delta.y)
                        .clamp(-self.scrollport_size.height, self.scrollport_size.height),
                };
            }
            ScrollFeel::Touchscreen => {
                let longest_pull_across = self.scrollport_size.width * LONGEST_TOUCHSCREEN_PULL_AS_SHARE_OF_SCROLLPORT;
                let longest_pull_down = self.scrollport_size.height * LONGEST_TOUCHSCREEN_PULL_AS_SHARE_OF_SCROLLPORT;
                self.held_pull = FloatPoint {
                    x: (self.held_pull.x + overscroll_delta.x).clamp(-longest_pull_across, longest_pull_across),
                    y: (self.held_pull.y + overscroll_delta.y).clamp(-longest_pull_down, longest_pull_down),
                };
                self.held_stretch = self.touchscreen_stretch_for(self.held_pull);
            }
        }
    }

    /// The fingers lifted, or momentum carried the scroller into its edge.
    pub fn release(&mut self, velocity: FloatPoint, now: MonotonicTime) {
        if self.rebound.is_some() {
            return;
        }
        let initial_stretch = self.held_stretch;
        self.held_stretch = FloatPoint::default();
        self.held_pull = FloatPoint::default();

        // Only an axis that is stretched is at its edge. The other one must not bounce off an edge it is not at.
        let feel = self.feel;
        let release_velocity_for_axis = |stretch: f32, velocity: f32, scrollport_length: f32| -> f32 {
            if stretch == 0.0 {
                return 0.0;
            }
            let fastest_release_speed = fastest_release_speed_for(feel, scrollport_length);
            velocity.clamp(-fastest_release_speed, fastest_release_speed)
        };
        self.rebound = Some(Rebound {
            started_at: now,
            initial_stretch,
            initial_velocity: FloatPoint {
                x: release_velocity_for_axis(initial_stretch.x, velocity.x, self.scrollport_size.width),
                y: release_velocity_for_axis(initial_stretch.y, velocity.y, self.scrollport_size.height),
            },
            current_stretch: initial_stretch,
        });
    }
}

struct ReboundAxisSample {
    stretch: f32,
    has_sprung_back: bool,
}

impl Default for ReboundAxisSample {
    fn default() -> Self {
        Self {
            stretch: 0.0,
            has_sprung_back: true,
        }
    }
}

struct ReboundAxis {
    initial_stretch: f32,
    initial_velocity: f32,
    scrollport_length: f32,
    stretch_that_counts_as_sprung_back: f32,
}

fn sample_touchpad_rebound_axis(axis: &ReboundAxis, elapsed_seconds: f64) -> ReboundAxisSample {
    if axis.initial_stretch == 0.0 {
        return ReboundAxisSample::default();
    }
    let stretch_before_decay =
        axis.initial_stretch as f64 + RUBBER_BAND_AMPLITUDE * axis.initial_velocity as f64 * elapsed_seconds;
    // A release velocity that points back to the scroll range must not carry the content past the edge it left.
    let crossed_the_edge = (stretch_before_decay > 0.0) != (axis.initial_stretch > 0.0);
    if crossed_the_edge {
        return ReboundAxisSample::default();
    }
    let mut stretch = (stretch_before_decay * math::exp(-elapsed_seconds * REBOUND_DECAY_PER_SECOND)) as f32;
    stretch = stretch.clamp(-axis.scrollport_length, axis.scrollport_length);

    // A bounce starts with almost no stretch, so a small stretch only means the rebound is over once it shrinks.
    let stretch_growth_before_decay =
        RUBBER_BAND_AMPLITUDE * axis.initial_velocity as f64 - REBOUND_DECAY_PER_SECOND * stretch_before_decay;
    let is_still_stretching = stretch_before_decay * stretch_growth_before_decay > 0.0;
    ReboundAxisSample {
        stretch,
        has_sprung_back: !is_still_stretching && stretch.abs() < axis.stretch_that_counts_as_sprung_back,
    }
}

fn sample_touchscreen_rebound_axis(axis: &ReboundAxis, elapsed_seconds: f64) -> ReboundAxisSample {
    if axis.initial_stretch == 0.0 {
        return ReboundAxisSample::default();
    }
    let (stretch, velocity) = touchscreen_spring_at(
        axis.initial_stretch as f64,
        axis.initial_velocity as f64,
        elapsed_seconds,
    );
    // A release velocity that points back to the scroll range must not carry the content past the edge it left.
    let crossed_the_edge = (stretch > 0.0) != (axis.initial_stretch > 0.0);
    if crossed_the_edge {
        return ReboundAxisSample::default();
    }
    // A bounce starts with almost no stretch, so a small stretch only means the rebound is over once it shrinks.
    let is_still_stretching = stretch * velocity > 0.0;
    let stretch = (stretch as f32).clamp(-axis.scrollport_length, axis.scrollport_length);
    ReboundAxisSample {
        stretch,
        has_sprung_back: !is_still_stretching && stretch.abs() < axis.stretch_that_counts_as_sprung_back,
    }
}

impl ElasticOverscroll {
    /// Returns false once the scroller has sprung back.
    pub fn advance_rebound_to(&mut self, frame_time: MonotonicTime) -> bool {
        let Some(rebound) = self.rebound.as_mut() else {
            return false;
        };

        // The time of a display tick can be earlier than the event that released the stretch.
        let elapsed_seconds = max(0.0, (frame_time - rebound.started_at).to_seconds_f64());
        let stretch_that_counts_as_sprung_back =
            SCREEN_PIXELS_OF_STRETCH_THAT_COUNT_AS_SPRUNG_BACK / self.screen_pixels_per_pixel;
        let sample_rebound_axis = match self.feel {
            ScrollFeel::Touchpad => sample_touchpad_rebound_axis,
            ScrollFeel::Touchscreen => sample_touchscreen_rebound_axis,
        };
        let horizontal = sample_rebound_axis(
            &ReboundAxis {
                initial_stretch: rebound.initial_stretch.x,
                initial_velocity: rebound.initial_velocity.x,
                scrollport_length: self.scrollport_size.width,
                stretch_that_counts_as_sprung_back,
            },
            elapsed_seconds,
        );
        let vertical = sample_rebound_axis(
            &ReboundAxis {
                initial_stretch: rebound.initial_stretch.y,
                initial_velocity: rebound.initial_velocity.y,
                scrollport_length: self.scrollport_size.height,
                stretch_that_counts_as_sprung_back,
            },
            elapsed_seconds,
        );
        if horizontal.has_sprung_back && vertical.has_sprung_back {
            self.rebound = None;
            return false;
        }
        rebound.current_stretch = FloatPoint {
            x: if horizontal.has_sprung_back {
                0.0
            } else {
                horizontal.stretch
            },
            y: if vertical.has_sprung_back {
                0.0
            } else {
                vertical.stretch
            },
        };
        true
    }

    pub fn is_at_rest(&self) -> bool {
        self.rebound.is_none() && self.held_stretch.is_zero()
    }
    pub fn is_rebounding(&self) -> bool {
        self.rebound.is_some()
    }
    /// Whether the fingers hold the scroller stretched past an edge.
    pub fn is_held_stretched(&self) -> bool {
        self.rebound.is_none() && !self.held_stretch.is_zero()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Duration;

    const SCROLLPORT: FloatSize = FloatSize {
        width: 1000.0,
        height: 2000.0,
    };

    fn at_milliseconds(milliseconds: i64) -> MonotonicTime {
        MonotonicTime::from_nanoseconds(0) + Duration::from_milliseconds(milliseconds)
    }

    fn touchscreen_overscroll() -> ElasticOverscroll {
        ElasticOverscroll::new(SCROLLPORT, 1.0, ScrollFeel::Touchscreen)
    }

    // Runs the rebound at 120 frames per second, and returns the stretch of each frame until it has sprung back.
    fn rebound_frames(overscroll: &mut ElasticOverscroll) -> Vec<f32> {
        let mut frames = Vec::new();
        let mut now = MonotonicTime::from_nanoseconds(0);
        while overscroll.advance_rebound_to(now) {
            frames.push(overscroll.rebound.as_ref().unwrap().current_stretch.y);
            now = now + Duration::from_nanoseconds(8_333_333);
            assert!(frames.len() < 1000, "The rebound never ends");
        }
        frames
    }

    #[test]
    fn a_finger_stretches_a_scroller_by_half_its_pull_at_first_and_less_and_less_from_there() {
        let mut overscroll = touchscreen_overscroll();
        overscroll.pull_by(FloatPoint { x: 0.0, y: -10.0 });
        let first_stretch = overscroll.stretch().y;
        assert!((-6.0..=-5.0).contains(&first_stretch), "{first_stretch}");

        overscroll.pull_by(FloatPoint { x: 0.0, y: -1990.0 });
        // A pull as long as the scrollport stretches by a little more than a third of it, as in UIKit.
        let stretch_at_a_scrollport_of_pull = overscroll.stretch().y;
        assert!(
            (-711.0..=-709.0).contains(&stretch_at_a_scrollport_of_pull),
            "{stretch_at_a_scrollport_of_pull}"
        );

        overscroll.pull_by(FloatPoint {
            x: 0.0,
            y: -1_000_000.0,
        });
        let stretch_of_a_long_pull = overscroll.stretch().y;
        assert!(stretch_of_a_long_pull > -SCROLLPORT.height, "{stretch_of_a_long_pull}");
    }

    #[test]
    fn a_finger_that_moves_back_relaxes_the_stretch_along_the_same_curve_and_scrolls_with_the_rest() {
        let mut overscroll = touchscreen_overscroll();
        overscroll.pull_by(FloatPoint { x: 0.0, y: -400.0 });
        let stretch_at_400 = overscroll.held_stretch.y;
        overscroll.pull_by(FloatPoint { x: 0.0, y: -200.0 });

        let left = overscroll.relax_by(FloatPoint { x: 0.0, y: 200.0 });
        assert!(left.is_zero());
        assert!((overscroll.held_stretch.y - stretch_at_400).abs() < 0.01);

        let left = overscroll.relax_by(FloatPoint { x: 0.0, y: 450.0 });
        assert_eq!(left.y, 50.0);
        assert!(overscroll.is_at_rest());
    }

    #[test]
    fn a_released_stretch_springs_back_without_passing_the_edge() {
        let mut overscroll = touchscreen_overscroll();
        overscroll.pull_by(FloatPoint { x: 0.0, y: -600.0 });
        let held_stretch = overscroll.held_stretch.y;
        overscroll.release(FloatPoint::default(), at_milliseconds(0));
        let frames = rebound_frames(&mut overscroll);

        for pair in frames.windows(2) {
            assert!(pair[0] <= pair[1] && pair[1] <= 0.0, "{pair:?}");
        }
        assert!((frames[0] - held_stretch).abs() < 0.01, "{}", frames[0]);
        // UIKit's scroll views take about half a second to come back.
        let seconds = frames.len() as f64 / 120.0;
        assert!((0.4..=0.8).contains(&seconds), "{seconds}");
        assert!(overscroll.is_at_rest());
    }

    #[test]
    fn a_scroller_released_with_a_speed_away_from_its_range_goes_further_before_it_comes_back() {
        let mut overscroll = touchscreen_overscroll();
        overscroll.pull_by(FloatPoint { x: 0.0, y: -100.0 });
        let held_stretch = overscroll.held_stretch.y;
        overscroll.release(FloatPoint { x: 0.0, y: -1000.0 }, at_milliseconds(0));
        let frames = rebound_frames(&mut overscroll);
        let farthest_stretch = frames.iter().copied().fold(0.0_f32, f32::min);
        assert!(farthest_stretch < held_stretch - 10.0, "{farthest_stretch}");
        // The last frame of the rebound is the last one that still shows a stretch.
        let last_stretch = *frames.last().unwrap();
        assert!((-3.0..=-1.0).contains(&last_stretch), "{last_stretch}");
        assert!(overscroll.is_at_rest());
    }

    #[test]
    fn momentum_that_reaches_an_edge_bounces_off_it_by_at_most_a_share_of_the_scrollport() {
        for speed in [2000.0, 100_000.0] {
            let mut overscroll = touchscreen_overscroll();
            // The step that reached the edge pulled past it by the little that was left of it.
            overscroll.pull_by(FloatPoint { x: 0.0, y: 2.0 });
            overscroll.release(FloatPoint { x: 0.0, y: speed }, at_milliseconds(0));
            let frames = rebound_frames(&mut overscroll);
            let farthest_stretch = frames.iter().copied().fold(0.0_f32, f32::max);
            assert!(farthest_stretch > 20.0, "{speed}: {farthest_stretch}");
            assert!(
                farthest_stretch <= 0.2 * SCROLLPORT.height + 5.0,
                "{speed}: {farthest_stretch}"
            );
        }
    }

    #[test]
    fn a_finger_takes_a_rebound_over_where_it_is() {
        let mut overscroll = touchscreen_overscroll();
        overscroll.pull_by(FloatPoint { x: 0.0, y: -800.0 });
        overscroll.release(FloatPoint::default(), at_milliseconds(0));
        assert!(overscroll.advance_rebound_to(at_milliseconds(100)));
        let stretch_when_caught = overscroll.rebound.as_ref().unwrap().current_stretch.y;

        let left = overscroll.relax_by(FloatPoint::default());
        assert!(left.is_zero());
        assert!(overscroll.is_held_stretched());
        assert!((overscroll.held_stretch.y - stretch_when_caught).abs() < 0.01);
    }

    #[test]
    fn a_touchpad_stretches_as_it_always_has() {
        let mut overscroll = ElasticOverscroll::new(SCROLLPORT, 1.0, ScrollFeel::Touchpad);
        overscroll.pull_by(FloatPoint { x: 0.0, y: -400.0 });
        assert_eq!(overscroll.stretch().y, -20.0);
        overscroll.release(FloatPoint::default(), at_milliseconds(0));
        assert!(overscroll.advance_rebound_to(at_milliseconds(80)));
        let expected = -20.0 * math::exp(-0.08 * REBOUND_DECAY_PER_SECOND);
        let stretch = overscroll.rebound.as_ref().unwrap().current_stretch.y as f64;
        assert!((stretch - expected).abs() < 0.001, "{stretch}");
    }
}
