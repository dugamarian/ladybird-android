/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Synthesizes the momentum of a touchpad flick as wheel events, for platforms that send no momentum scroll events.

use crate::input_event::wheel_tick_120ths_from_pixel_delta;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::scrolling::scroll_fling::{ScrollFling, ScrollFlingBooster, ScrollVelocityTracker};
use libcompositing_rust::scrolling::{
    DevicePixelPoint, KeyModifier, MouseButton, MouseEvent, MouseEventType, PointerInputData, ScrollFeel,
    ScrollGesturePhase, WheelDeltaPrecision, WheelGestureMark,
};
use libgfx_rust::FloatPoint;

// The fling of a flick that says when the page was where the finger lifted goes on from then, on the clock of the frames,
// which is the clock that the steps of the finger moved the page by. The lift reaches the Compositor a few milliseconds
// after that time, or just before it. One that took much longer than that, such as while the UI was busy, would have the
// fling leap to catch up with the finger, so the fling goes on from no earlier than this before the lift arrived.
const LONGEST_DELAY_OF_A_LIFT: Duration = Duration::from_milliseconds(20);
// No frame that shows the finger's last step can be for a refresh as far after the lift arrived as this.
const LONGEST_WAIT_FOR_THE_FRAME_OF_A_LIFT: Duration = Duration::from_milliseconds(20);

#[derive(Default)]
pub struct ScrollFlingController {
    feel: ScrollFeel,
    velocity_tracker: ScrollVelocityTracker,
    booster: ScrollFlingBooster,
    active_fling: Option<ActiveFling>,
}

struct ActiveFling {
    fling: ScrollFling,
    // The fling steps use the position, modifiers and gesture of the gesture end event, and are touch scrolls if it is one.
    position: DevicePixelPoint,
    screen_position: DevicePixelPoint,
    modifiers: KeyModifier,
    wheel_gesture_mark: Option<WheelGestureMark>,
    is_touch_scroll: bool,
    ends_on_next_step: bool,
}

fn is_touchpad_step(event: &MouseEvent) -> bool {
    event.wheel_delta_precision == WheelDeltaPrecision::Precise
        && event.scroll_gesture_phase == ScrollGesturePhase::Ongoing
}

impl ScrollFlingController {
    // How a flick that the platform measured flings, from the next one on.
    pub fn set_feel(&mut self, feel: ScrollFeel) {
        self.feel = feel;
    }

    pub fn note_wheel_event(&mut self, event: &MouseEvent, now: MonotonicTime) {
        if is_touchpad_step(event) {
            self.velocity_tracker.add_step(
                FloatPoint {
                    x: event.wheel_delta_x as f32,
                    y: event.wheel_delta_y as f32,
                },
                now,
            );
            return;
        }
        self.velocity_tracker.reset();
        // Other wheel input cancels the boost of the next fling.
        if event.scroll_gesture_phase != ScrollGesturePhase::Ended {
            self.booster.reset();
        }
    }

    // Starts a fling if the gesture that the event ends was a flick.
    pub fn start_if_flicked(&mut self, gesture_end_event: &MouseEvent, now: MonotonicTime) -> bool {
        assert!(gesture_end_event.scroll_gesture_phase == ScrollGesturePhase::Ended);
        let tracked_velocity = self.velocity_tracker.velocity_at_lift(now);
        self.velocity_tracker.reset();
        // A platform that measured the flick did so by when the finger moved, rather than by when its steps arrived here.
        let fling = if let Some(flick) = &gesture_end_event.scroll_flick {
            let velocity = FloatPoint {
                x: flick.velocity_x as f32,
                y: flick.velocity_y as f32,
            };
            let start = flick.lift_frame_time.map_or(now, |lift_frame_time| {
                lift_frame_time.clamp(
                    now - LONGEST_DELAY_OF_A_LIFT,
                    now + LONGEST_WAIT_FOR_THE_FRAME_OF_A_LIFT,
                )
            });
            match self.feel {
                ScrollFeel::Touchpad => {
                    let velocity = self.booster.boosted_velocity(velocity, now);
                    ScrollFling::start_as_android_does(velocity, flick.deceleration, start)
                }
                ScrollFeel::Touchscreen => {
                    let velocity = self.booster.boosted_velocity_as_uikit_does(velocity, now);
                    ScrollFling::start_as_uikit_does(velocity, start)
                }
            }
        } else {
            tracked_velocity.and_then(|velocity| ScrollFling::start(self.booster.boosted_velocity(velocity, now), now))
        };
        let Some(fling) = fling else {
            return false;
        };
        self.active_fling = Some(ActiveFling {
            fling,
            position: gesture_end_event.position,
            screen_position: gesture_end_event.screen_position,
            modifiers: gesture_end_event.modifiers,
            wheel_gesture_mark: gesture_end_event.wheel_gesture_mark.clone(),
            is_touch_scroll: gesture_end_event.is_touch_scroll,
            ends_on_next_step: false,
        });
        true
    }

    pub fn is_active(&self) -> bool {
        self.active_fling.is_some()
    }

    // The velocity of the fling at the time, in wheel delta units per second, if a fling is active.
    pub fn velocity_at(&self, time: MonotonicTime) -> Option<FloatPoint> {
        Some(self.active_fling.as_ref()?.fling.velocity_at(time))
    }

    // The next momentum step of the fling, or the end of its gesture once the fling has run out or was told to end.
    // NB: Each frame moves the page on to where the fling is at the frame's time, as the steps of the finger moved it to
    //     where the finger was at about that time. Sampled at the time that the frame is shown instead, the fling would be
    //     ahead of the finger by as long as frames take to be shown, and the page would leap by that as the finger lifts.
    pub fn take_step(&mut self, frame_time: MonotonicTime) -> Option<MouseEvent> {
        let active = self.active_fling.as_mut()?;
        if active.ends_on_next_step {
            return self.end();
        }

        let Some(delta) = active.fling.step(frame_time) else {
            return self.end();
        };
        if delta.is_zero() {
            return None;
        }
        Some(self.event_of_active_fling(delta, ScrollGesturePhase::Momentum))
    }

    pub fn end_on_next_step(&mut self) {
        assert!(self.active_fling.is_some());
        self.active_fling.as_mut().unwrap().ends_on_next_step = true;
    }

    // The end of the gesture of the fling, if one is active.
    pub fn end(&mut self) -> Option<MouseEvent> {
        self.active_fling.as_ref()?;

        // WebContent holds the gesture open while momentum events arrive. The end of the gesture releases it.
        let event = self.event_of_active_fling(FloatPoint::default(), ScrollGesturePhase::Ended);
        self.active_fling = None;
        Some(event)
    }

    // Ends the fling before a wheel event from a new gesture or other input.
    pub fn interrupt(&mut self, event: &MouseEvent, now: MonotonicTime) -> Option<MouseEvent> {
        let active = self.active_fling.as_ref()?;

        // A new touchpad step stops the fling. The next flick can add the velocity of this fling.
        if is_touchpad_step(event) {
            self.booster.fling_was_interrupted(active.fling.velocity_at(now), now);
        }
        self.end()
    }

    fn event_of_active_fling(&self, delta: FloatPoint, phase: ScrollGesturePhase) -> MouseEvent {
        assert!(self.active_fling.is_some());
        let active = self.active_fling.as_ref().unwrap();
        MouseEvent {
            r#type: MouseEventType::MouseWheel,
            position: active.position,
            screen_position: active.screen_position,
            button: MouseButton::None,
            buttons: MouseButton::None,
            modifiers: active.modifiers,
            wheel_delta_x: delta.x as f64,
            wheel_delta_y: delta.y as f64,
            wheel_tick_120ths_x: wheel_tick_120ths_from_pixel_delta(delta.x as f64, WheelDeltaPrecision::Precise),
            wheel_tick_120ths_y: wheel_tick_120ths_from_pixel_delta(delta.y as f64, WheelDeltaPrecision::Precise),
            wheel_delta_precision: WheelDeltaPrecision::Precise,
            scroll_gesture_phase: phase,
            click_count: 0,
            async_scroll_performed_default_action: false,
            // The IDs of UI input events start at 1. Thus, ID 0 does not match a UI event.
            id: 0,
            scrollbar_dragged_by_compositor: None,
            pointer_data: PointerInputData { properties: None },
            wheel_gesture_mark: active.wheel_gesture_mark.clone(),
            locked_pointer_movement: None,
            scroll_flick: None,
            ends_middle_button_scroll: false,
            is_touch_scroll: active.is_touch_scroll,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ak::time::Duration;
    use libcompositing_rust::ipc_types::Web_ScrollFlick as ScrollFlick;

    // The end of a touchscreen gesture whose finger lifted moving at the speed, which Android flings to a stop with the
    // deceleration.
    fn end_of_flick(velocity_y: f64, deceleration: f64) -> MouseEvent {
        MouseEvent {
            r#type: MouseEventType::MouseWheel,
            position: DevicePixelPoint { x: 10, y: 10 },
            screen_position: DevicePixelPoint { x: 10, y: 10 },
            button: MouseButton::None,
            buttons: MouseButton::None,
            modifiers: KeyModifier::Mod_None,
            wheel_delta_x: 0.0,
            wheel_delta_y: 0.0,
            wheel_tick_120ths_x: 0.0,
            wheel_tick_120ths_y: 0.0,
            wheel_delta_precision: WheelDeltaPrecision::Precise,
            scroll_gesture_phase: ScrollGesturePhase::Ended,
            click_count: 0,
            async_scroll_performed_default_action: false,
            id: 1,
            scrollbar_dragged_by_compositor: None,
            pointer_data: PointerInputData { properties: None },
            wheel_gesture_mark: None,
            locked_pointer_movement: None,
            scroll_flick: Some(ScrollFlick {
                velocity_x: 0.0,
                velocity_y,
                deceleration,
                lift_frame_time: None,
            }),
            ends_middle_button_scroll: false,
            is_touch_scroll: true,
        }
    }

    // The same, from a platform that says as of which frame time its frames show the page where the finger lifted.
    fn end_of_flick_shown_as_of(velocity_y: f64, lift_frame_time: MonotonicTime) -> MouseEvent {
        let mut event = end_of_flick(velocity_y, 4000.0);
        event.scroll_flick.as_mut().unwrap().lift_frame_time = Some(lift_frame_time);
        event
    }

    // How far and for how long the fling of the flick scrolls, at 120 frames a second.
    fn fling_of(feel: ScrollFeel, velocity_y: f64) -> (f64, Duration) {
        let mut controller = ScrollFlingController::default();
        controller.set_feel(feel);
        let start = MonotonicTime::from_nanoseconds(0);
        assert!(controller.start_if_flicked(&end_of_flick(velocity_y, 4000.0), start));
        let mut traveled = 0.0;
        let mut frame_time = start;
        loop {
            frame_time = frame_time + Duration::from_nanoseconds(8_333_333);
            assert!(frame_time - start < Duration::from_milliseconds(10_000));
            let Some(step) = controller.take_step(frame_time) else {
                continue;
            };
            if step.scroll_gesture_phase == ScrollGesturePhase::Ended {
                return (traveled, frame_time - start);
            }
            traveled += step.wheel_delta_y;
        }
    }

    // A finger that scrolls a page at a steady speed until it lifts, with a step for each refresh, as Android gives them:
    // each frame shows the page where the finger was a little before the refresh that the frame is for. The fling that
    // takes over goes on from where the finger lifted as fast as it went, however soon or late the lift arrives, rather
    // than leap ahead of it.
    #[test]
    fn a_touchscreen_fling_takes_over_from_the_finger_without_a_leap() {
        let velocity = FloatPoint { x: 0.0, y: 2000.0 };
        for rate in [60.0, 90.0, 120.0, 144.0] {
            let interval = Duration::from_seconds_f64(1.0 / rate);
            let refresh =
                |index: i64| MonotonicTime::from_nanoseconds(1_000_000_000 + interval.to_nanoseconds() * index);
            // What a frame of the finger moved the page by, which no frame of the fling may exceed.
            let finger_step = velocity.y as f64 * interval.to_seconds_f64();
            for lift_after_refresh in [1, 3, 5] {
                let lift_frame_time = refresh(0) + Duration::from_milliseconds(lift_after_refresh);
                for arrival_after_lift in [-2, 0, 3, 8] {
                    let arrival = lift_frame_time + Duration::from_milliseconds(arrival_after_lift);
                    let mut controller = ScrollFlingController::default();
                    controller.set_feel(ScrollFeel::Touchscreen);
                    assert!(
                        controller
                            .start_if_flicked(&end_of_flick_shown_as_of(velocity.y as f64, lift_frame_time), arrival)
                    );
                    let mut trajectory = ScrollFling::start_as_uikit_does(velocity, lift_frame_time).unwrap();
                    for index in 1..=4 {
                        let expected = trajectory.step(refresh(index)).unwrap();
                        let event = controller.take_step(refresh(index)).unwrap();
                        assert_eq!(event.scroll_gesture_phase, ScrollGesturePhase::Momentum);
                        assert!(event.is_touch_scroll);
                        assert_eq!(event.wheel_delta_y, expected.y as f64);
                        assert!(
                            event.wheel_delta_y > 0.0 && event.wheel_delta_y <= finger_step,
                            "{rate} Hz: {}",
                            event.wheel_delta_y
                        );
                    }
                }
            }
        }
    }

    // A lift that arrives long after the finger lifted, as when the UI was busy, goes on from shortly before it arrived,
    // rather than leap to where the fling would be by then. A frame time from the future goes no further ahead either.
    #[test]
    fn a_fling_whose_lift_arrived_late_does_not_leap_to_catch_up() {
        let velocity = FloatPoint { x: 0.0, y: 2000.0 };
        let arrival = MonotonicTime::from_nanoseconds(1_000_000_000);
        let next_refresh = arrival + Duration::from_milliseconds(8);
        for (lift_frame_time, takes_over_at) in [
            (
                arrival - Duration::from_milliseconds(200),
                arrival - LONGEST_DELAY_OF_A_LIFT,
            ),
            (
                arrival + Duration::from_milliseconds(200),
                arrival + LONGEST_WAIT_FOR_THE_FRAME_OF_A_LIFT,
            ),
        ] {
            let mut controller = ScrollFlingController::default();
            controller.set_feel(ScrollFeel::Touchscreen);
            assert!(
                controller.start_if_flicked(&end_of_flick_shown_as_of(velocity.y as f64, lift_frame_time), arrival)
            );
            let mut trajectory = ScrollFling::start_as_uikit_does(velocity, takes_over_at).unwrap();
            for refresh in [
                next_refresh,
                next_refresh + Duration::from_milliseconds(16),
                arrival + Duration::from_milliseconds(40),
            ] {
                let expected = trajectory.step(refresh).unwrap();
                let event = controller.take_step(refresh);
                if expected.is_zero() {
                    assert!(event.is_none());
                } else {
                    assert_eq!(event.unwrap().wheel_delta_y, expected.y as f64);
                }
            }
        }
    }

    // Without a frame time, a fling goes on from when the lift arrived, and moves nothing in a frame from before that.
    #[test]
    fn a_fling_moves_nothing_in_a_frame_from_before_it_takes_over() {
        for feel in [ScrollFeel::Touchpad, ScrollFeel::Touchscreen] {
            let mut controller = ScrollFlingController::default();
            controller.set_feel(feel);
            let tick = MonotonicTime::from_nanoseconds(1_000_000_000);
            let lift = tick + Duration::from_milliseconds(3);
            assert!(controller.start_if_flicked(&end_of_flick(2000.0, 4000.0), lift));
            assert!(controller.take_step(tick).is_none());
            assert!(controller.take_step(tick + Duration::from_milliseconds(16)).is_some());
        }
    }

    #[test]
    fn a_flick_on_a_touchscreen_glides_on_for_longer_than_android_flings_it() {
        let (android_distance, android_duration) = fling_of(ScrollFeel::Touchpad, 2000.0);
        let (uikit_distance, uikit_duration) = fling_of(ScrollFeel::Touchscreen, 2000.0);
        // UIKit's fling of 2000 pixels a second goes on for 2000 * 0.4995 pixels, over 0.4995 * ln(2000 / 8) seconds.
        assert!(uikit_distance > 990.0 && uikit_distance < 1000.0, "{uikit_distance}");
        assert!(uikit_duration > Duration::from_milliseconds(2700), "{uikit_duration:?}");
        assert!(uikit_duration < Duration::from_milliseconds(2800), "{uikit_duration:?}");
        assert!(android_distance < uikit_distance, "{android_distance}");
        assert!(android_duration < uikit_duration, "{android_duration:?}");
    }

    #[test]
    fn a_flick_soon_after_one_that_the_finger_stopped_goes_faster_still_on_a_touchscreen() {
        let mut controller = ScrollFlingController::default();
        controller.set_feel(ScrollFeel::Touchscreen);
        let start = MonotonicTime::from_nanoseconds(0);
        assert!(controller.start_if_flicked(&end_of_flick(3000.0, 4000.0), start));
        let stopped_at = start + Duration::from_milliseconds(100);
        let fling_velocity = controller.velocity_at(stopped_at).unwrap();
        let mut hold = end_of_flick(0.0, 0.0);
        hold.scroll_gesture_phase = ScrollGesturePhase::Ongoing;
        hold.scroll_flick = None;
        assert!(controller.interrupt(&hold, stopped_at).is_some());
        assert!(!controller.is_active());
        let flicked_again_at = stopped_at + Duration::from_milliseconds(200);
        assert!(controller.start_if_flicked(&end_of_flick(2000.0, 4000.0), flicked_again_at));
        let boosted_velocity = controller.velocity_at(flicked_again_at).unwrap();
        assert!(boosted_velocity.y > 2000.0 + fling_velocity.y, "{}", boosted_velocity.y);
    }
}
