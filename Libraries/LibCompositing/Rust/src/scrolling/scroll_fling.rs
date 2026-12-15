/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The momentum of a touchpad flick: its velocity as the fingers lift, and how it decays.

// Velocities are in wheel delta units per second. Displacements are in wheel delta units.

use super::smooth_scroll_animation::{
    MAXIMUM_MOMENTUM_DURATION_IN_SECONDS, MOMENTUM_DISTANCE_SHARE_PER_FRAME, MOMENTUM_FRAME_DURATION_IN_SECONDS,
};
use super::{max, min};
use crate::easing::evaluate_cubic_bezier_easing;
use crate::time::{Duration, MonotonicTime};
use ak::math;
use libgfx_rust::FloatPoint;
use std::collections::VecDeque;

// Use only the most recent steps to find the velocity at the lift.
const VELOCITY_SAMPLING_WINDOW: Duration = Duration::from_milliseconds(100);

// If the fingers stop for longer than this before they lift, no fling starts.
const MAXIMUM_PAUSE_BEFORE_LIFT: Duration = Duration::from_milliseconds(100);

const MINIMUM_FLING_START_SPEED: f64 = 50.0;
const MINIMUM_FLING_SPEED: f64 = 20.0;
const MAXIMUM_FLING_SPEED: f64 = 20000.0;

// Where the spline that Android's OverScroller flings along bends, and how steeply it leaves from there.
const ANDROID_SPLINE_INFLEXION: f64 = 0.35;
const ANDROID_SPLINE_START_TENSION: f64 = 0.5;

// A boost occurs only if the stopped fling was fast and a fast flick in the same direction starts soon after.
const MINIMUM_BOOSTED_FLING_SPEED: f64 = 350.0;
const MINIMUM_BOOSTING_FLICK_SPEED: f64 = 150.0;
const MAXIMUM_BOOST_DELAY: Duration = Duration::from_milliseconds(500);

#[derive(Default)]
pub struct ScrollVelocityTracker {
    steps: VecDeque<Step>,
}

struct Step {
    delta: FloatPoint,
    time: MonotonicTime,
}

/// Continues to scroll after a touchpad flick, for platforms that do not send momentum scroll events.
/// The speed decreases by the same fraction per frame as a momentum smooth scroll.
/// MomentumFlingEstimator uses this decrease to find where the scroll stops.
/// For a flick that the platform measured, it slows down as the platform's own flings do instead.
pub struct ScrollFling {
    initial_velocity: FloatPoint,
    initial_speed: f64,
    curve: FlingCurve,
    started_at: MonotonicTime,
    last_step_elapsed_seconds: f64,
    last_step_traveled: f64,
    finished: bool,
}

enum FlingCurve {
    Decay,
    AndroidSpline {
        // The distance of the whole fling over its initial speed.
        distance_in_seconds_at_initial_speed: f64,
        duration_in_seconds: f64,
    },
}

/// If the user flicks again while a fling is fast, the new fling gets the velocity of the old fling added.
#[derive(Default)]
pub struct ScrollFlingBooster {
    interrupted_fling: Option<InterruptedFling>,
}

#[derive(Clone, Copy)]
struct InterruptedFling {
    velocity: FloatPoint,
    interrupted_at: MonotonicTime,
}

fn speed_of(velocity: FloatPoint) -> f64 {
    math::hypot(velocity.x as f64, velocity.y as f64)
}

fn with_speed_capped(velocity: FloatPoint) -> FloatPoint {
    let speed = speed_of(velocity);
    if speed <= MAXIMUM_FLING_SPEED {
        return velocity;
    }
    velocity.scaled((MAXIMUM_FLING_SPEED / speed) as f32)
}

impl ScrollVelocityTracker {
    pub fn add_step(&mut self, delta: FloatPoint, time: MonotonicTime) {
        if self.steps.len() == 20 {
            self.steps.pop_front();
        }
        self.steps.push_back(Step { delta, time });
    }

    /// Returns no value if the fingers stopped for too long before the lift.
    pub fn velocity_at_lift(&self, lift_time: MonotonicTime) -> Option<FloatPoint> {
        let last_step_time = self.steps.back()?.time;
        if lift_time - last_step_time > MAXIMUM_PAUSE_BEFORE_LIFT {
            return None;
        }

        // Steps from before the window are not used. After a pause, they would make the velocity much too low.
        let mut first_index = self.steps.len() - 1;
        while first_index > 0 && last_step_time - self.steps[first_index - 1].time <= VELOCITY_SAMPLING_WINDOW {
            first_index -= 1;
        }
        let point_count = self.steps.len() - first_index;
        if point_count < 2 {
            return None;
        }

        // Fit a least-squares line to the total displacement over time. Thus, one late or early step has less effect on
        // the velocity.
        // Times are relative to the last step to keep the sums small.
        let (mut sum_t, mut sum_tt, mut sum_x, mut sum_y, mut sum_tx, mut sum_ty, mut x, mut y) =
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for step in self.steps.iter().skip(first_index) {
            x += step.delta.x as f64;
            y += step.delta.y as f64;
            let t = (step.time - last_step_time).to_seconds_f64();
            sum_t += t;
            sum_tt += t * t;
            sum_x += x;
            sum_y += y;
            sum_tx += t * x;
            sum_ty += t * y;
        }
        let n = point_count as f64;
        let determinant = n * sum_tt - sum_t * sum_t;
        // If all steps have the same time, there is no velocity.
        if determinant <= 0.0 {
            return None;
        }
        Some(FloatPoint {
            x: ((n * sum_tx - sum_t * sum_x) / determinant) as f32,
            y: ((n * sum_ty - sum_t * sum_y) / determinant) as f32,
        })
    }

    pub fn reset(&mut self) {
        self.steps.clear();
    }
}

impl FlingCurve {
    // This follows android.widget.OverScroller.SplineOverScroller, which the lists and pages of other apps fling with.
    // The deceleration is its friction times its physical coefficient.
    fn android_spline(initial_speed: f64, deceleration: f64) -> Self {
        let deceleration_rate = math::log(0.78) / math::log(0.9);
        let spline_deceleration = math::log(ANDROID_SPLINE_INFLEXION * initial_speed / deceleration);
        let distance = deceleration * math::exp(deceleration_rate / (deceleration_rate - 1.0) * spline_deceleration);
        Self::AndroidSpline {
            distance_in_seconds_at_initial_speed: distance / initial_speed,
            duration_in_seconds: math::exp(spline_deceleration / (deceleration_rate - 1.0)),
        }
    }

    // The share of the distance that the spline covers in a share of its duration. Android tabulates this curve, whose
    // points are those of a cubic Bézier curve.
    fn android_spline_progress_at(time_progress: f64) -> f64 {
        evaluate_cubic_bezier_easing(
            ANDROID_SPLINE_INFLEXION * ANDROID_SPLINE_START_TENSION,
            ANDROID_SPLINE_START_TENSION,
            ANDROID_SPLINE_INFLEXION,
            1.0,
            time_progress,
        )
    }

    fn maximum_duration_in_seconds(&self) -> f64 {
        match self {
            Self::Decay => MAXIMUM_MOMENTUM_DURATION_IN_SECONDS,
            Self::AndroidSpline {
                duration_in_seconds, ..
            } => *duration_in_seconds,
        }
    }

    /// The fraction of the initial speed that remains after the given time.
    fn speed_share_at(&self, elapsed_seconds: f64) -> f64 {
        match self {
            Self::Decay => math::pow(
                MOMENTUM_DISTANCE_SHARE_PER_FRAME,
                elapsed_seconds / MOMENTUM_FRAME_DURATION_IN_SECONDS,
            ),
            Self::AndroidSpline {
                distance_in_seconds_at_initial_speed,
                duration_in_seconds,
            } => {
                let time_progress = elapsed_seconds / duration_in_seconds;
                if time_progress >= 1.0 {
                    return 0.0;
                }
                const HALF_OF_INTERVAL: f64 = 0.001;
                let slope = (Self::android_spline_progress_at(time_progress + HALF_OF_INTERVAL)
                    - Self::android_spline_progress_at(time_progress - HALF_OF_INTERVAL))
                    / (2.0 * HALF_OF_INTERVAL);
                slope * distance_in_seconds_at_initial_speed / duration_in_seconds
            }
        }
    }

    /// How far the fling got after the given time, over its initial speed.
    fn traveled_at(&self, elapsed_seconds: f64) -> f64 {
        match self {
            Self::Decay => {
                // If v(t) = v0 * decay(t), the distance at time t is v0 * time_constant * (1 - decay(t)).
                let time_constant = MOMENTUM_FRAME_DURATION_IN_SECONDS / -math::log(MOMENTUM_DISTANCE_SHARE_PER_FRAME);
                time_constant * (1.0 - self.speed_share_at(elapsed_seconds))
            }
            Self::AndroidSpline {
                distance_in_seconds_at_initial_speed,
                duration_in_seconds,
            } => {
                let time_progress = min(elapsed_seconds / duration_in_seconds, 1.0);
                distance_in_seconds_at_initial_speed * Self::android_spline_progress_at(time_progress)
            }
        }
    }

    fn is_over_at(&self, elapsed_seconds: f64, initial_speed: f64) -> bool {
        elapsed_seconds >= self.maximum_duration_in_seconds()
            || (matches!(self, Self::Decay)
                && initial_speed * self.speed_share_at(elapsed_seconds) < MINIMUM_FLING_SPEED)
    }
}

impl ScrollFling {
    pub fn start(velocity: FloatPoint, now: MonotonicTime) -> Option<Self> {
        if speed_of(velocity) < MINIMUM_FLING_START_SPEED {
            return None;
        }
        let initial_velocity = with_speed_capped(velocity);
        Some(Self::along(FlingCurve::Decay, initial_velocity, now))
    }

    /// The fling of a flick that Android measured. Its gesture detector already decided which flicks are fast enough.
    pub fn start_as_android_does(velocity: FloatPoint, deceleration: f64, now: MonotonicTime) -> Option<Self> {
        let initial_velocity = with_speed_capped(velocity);
        let initial_speed = speed_of(initial_velocity);
        if !(initial_speed > 0.0 && initial_speed.is_finite() && deceleration > 0.0 && deceleration.is_finite()) {
            return None;
        }
        let curve = FlingCurve::android_spline(initial_speed, deceleration);
        Some(Self::along(curve, initial_velocity, now))
    }

    fn along(curve: FlingCurve, initial_velocity: FloatPoint, now: MonotonicTime) -> Self {
        Self {
            initial_velocity,
            initial_speed: speed_of(initial_velocity),
            curve,
            started_at: now,
            last_step_elapsed_seconds: 0.0,
            last_step_traveled: 0.0,
            finished: false,
        }
    }

    pub fn velocity_at(&self, time: MonotonicTime) -> FloatPoint {
        if self.finished {
            return FloatPoint::default();
        }
        let elapsed_seconds = max(0.0, (time - self.started_at).to_seconds_f64());
        self.initial_velocity
            .scaled(self.curve.speed_share_at(elapsed_seconds) as f32)
    }

    /// Returns the displacement since the previous step, or no value after the fling stops.
    pub fn step(&mut self, now: MonotonicTime) -> Option<FloatPoint> {
        if self.finished {
            return None;
        }
        let elapsed_seconds = min(
            (now - self.started_at).to_seconds_f64(),
            self.curve.maximum_duration_in_seconds(),
        );
        if elapsed_seconds <= self.last_step_elapsed_seconds {
            return Some(FloatPoint::default());
        }

        let traveled = self.curve.traveled_at(elapsed_seconds);
        let displacement = self
            .initial_velocity
            .scaled((traveled - self.last_step_traveled) as f32);
        self.last_step_elapsed_seconds = elapsed_seconds;
        self.last_step_traveled = traveled;
        if self.curve.is_over_at(elapsed_seconds, self.initial_speed) {
            self.finished = true;
        }
        Some(displacement)
    }
}

impl ScrollFlingBooster {
    pub fn fling_was_interrupted(&mut self, velocity: FloatPoint, now: MonotonicTime) {
        if speed_of(velocity) < MINIMUM_BOOSTED_FLING_SPEED {
            self.interrupted_fling = None;
            return;
        }
        self.interrupted_fling = Some(InterruptedFling {
            velocity,
            interrupted_at: now,
        });
    }

    pub fn boosted_velocity(&mut self, velocity: FloatPoint, now: MonotonicTime) -> FloatPoint {
        let Some(interrupted_fling) = self.interrupted_fling.take() else {
            return velocity;
        };
        if now - interrupted_fling.interrupted_at > MAXIMUM_BOOST_DELAY {
            return velocity;
        }
        if speed_of(velocity) < MINIMUM_BOOSTING_FLICK_SPEED {
            return velocity;
        }
        let direction_agreement = velocity.x * interrupted_fling.velocity.x + velocity.y * interrupted_fling.velocity.y;
        if direction_agreement <= 0.0 {
            return velocity;
        }
        with_speed_capped(velocity + interrupted_fling.velocity)
    }

    pub fn reset(&mut self) {
        self.interrupted_fling = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANDROID_DECELERATION: f64 = 778.4;

    // Runs the fling at 120 frames per second, and returns the displacement of each frame.
    fn steps_of(mut fling: ScrollFling) -> Vec<f64> {
        let mut now = MonotonicTime::from_nanoseconds(0);
        let mut steps = Vec::new();
        loop {
            now = now + Duration::from_nanoseconds(8_333_333);
            let Some(step) = fling.step(now) else {
                return steps;
            };
            steps.push(step.y as f64);
        }
    }

    fn android_fling(speed: f32) -> Option<ScrollFling> {
        let velocity = FloatPoint { x: 0.0, y: speed };
        ScrollFling::start_as_android_does(velocity, ANDROID_DECELERATION, MonotonicTime::from_nanoseconds(0))
    }

    // The distances and durations are what the formulas of OverScroller give for the same flicks at 160 dpi.
    #[test]
    fn a_fling_of_android_goes_as_far_and_as_long_as_its_scrollers() {
        for (speed, distance, duration) in [(1000.0, 194.3, 0.555), (4000.0, 2157.0, 1.541), (8000.0, 7186.4, 2.567)] {
            let steps = steps_of(android_fling(speed).unwrap());
            let traveled: f64 = steps.iter().sum();
            assert!((traveled / distance - 1.0).abs() < 0.001, "{speed}: {traveled}");
            let frames = steps.len() as f64 / 120.0;
            assert!((frames - duration).abs() < 0.01, "{speed}: {frames}");
        }
    }

    #[test]
    fn a_fling_of_android_starts_at_the_speed_of_the_flick_and_only_slows_down() {
        let steps = steps_of(android_fling(4000.0).unwrap());
        assert!((steps[0] * 120.0 / 4000.0 - 1.0).abs() < 0.05, "{}", steps[0] * 120.0);
        for steps in steps.windows(2) {
            assert!(steps[1] <= steps[0] + 0.01);
        }

        let fling = android_fling(4000.0).unwrap();
        let velocity = fling.velocity_at(MonotonicTime::from_nanoseconds(0));
        assert!((velocity.y / 4000.0 - 1.0).abs() < 0.01, "{}", velocity.y);
    }

    #[test]
    fn a_finger_that_came_to_rest_flings_nothing() {
        assert!(android_fling(0.0).is_none());
        let velocity = FloatPoint { x: 0.0, y: 1000.0 };
        assert!(ScrollFling::start_as_android_does(velocity, 0.0, MonotonicTime::from_nanoseconds(0)).is_none());
    }
}
