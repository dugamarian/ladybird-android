/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::MonotonicTime;
use libcompositing_rust::scrolling::elastic_overscroll::ElasticOverscroll;
use libcompositing_rust::scrolling::scroll_fling::ScrollVelocityTracker;
use libcompositing_rust::scrolling::{
    AsyncScrollNode, AsyncScrollNodeStableID, AsyncScrollTree, ScrollFeel, ScrollGesturePhase, ScrollStateSnapshot,
    WheelDeltaPrecision,
};
use libgfx_rust::{FloatPoint, FloatSize};

#[derive(Default)]
pub struct ElasticOverscrollController {
    enabled: bool,
    feel: ScrollFeel,
    active_overscrolls: Vec<ActiveOverscroll>,
    step_velocity_tracker: ScrollVelocityTracker,
}

// A scroller that a touchpad gesture holds past an edge of its scroll range, or that is springing back from there.
// The stretch is only presented: it is in no scroll offset that the scroll tree or WebContent sees.
struct ActiveOverscroll {
    stable_node_id: AsyncScrollNodeStableID,
    overscroll: ElasticOverscroll,
}

impl ElasticOverscrollController {
    pub fn set_enabled(&mut self, enabled: bool, feel: ScrollFeel) {
        let changes_feel = feel != self.feel;
        self.enabled = enabled;
        self.feel = feel;
        if !enabled || changes_feel {
            self.forget();
        }
    }

    pub fn step_can_stretch(
        &self,
        wheel_delta_precision: WheelDeltaPrecision,
        scroll_gesture_phase: ScrollGesturePhase,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        // Only a touchpad gesture says when the fingers lift, which is when a stretch has to spring back.
        if wheel_delta_precision != WheelDeltaPrecision::Precise {
            return false;
        }
        scroll_gesture_phase == ScrollGesturePhase::Ongoing || scroll_gesture_phase == ScrollGesturePhase::Momentum
    }

    pub fn note_step_from_ui(&mut self, delta: FloatPoint, now: MonotonicTime) {
        self.step_velocity_tracker.add_step(delta, now);
    }

    fn active_overscroll_of(&mut self, stable_node_id: AsyncScrollNodeStableID) -> Option<&mut ActiveOverscroll> {
        self.active_overscrolls
            .iter_mut()
            .find(|active| active.stable_node_id == stable_node_id)
    }

    pub fn has_active_overscroll_of(&self, stable_node_id: AsyncScrollNodeStableID) -> bool {
        self.active_overscrolls
            .iter()
            .any(|active| active.stable_node_id == stable_node_id)
    }

    pub fn stretch_of(&self, stable_node_id: AsyncScrollNodeStableID) -> FloatPoint {
        self.active_overscrolls
            .iter()
            .find(|active| active.stable_node_id == stable_node_id)
            .map_or_else(FloatPoint::default, |active| active.overscroll.stretch())
    }

    // Uses the part of a finger step that points back to the scroll range to relax the stretch of the scroller, and
    // returns the rest of the step.
    pub fn relax_by(&mut self, stable_node_id: AsyncScrollNodeStableID, step_delta: FloatPoint) -> FloatPoint {
        let Some(active) = self.active_overscroll_of(stable_node_id) else {
            return step_delta;
        };
        let delta_left_to_scroll_with = active.overscroll.relax_by(step_delta);
        if active.overscroll.is_at_rest() {
            self.active_overscrolls
                .retain(|candidate| candidate.stable_node_id != stable_node_id);
        }
        delta_left_to_scroll_with
    }

    // Returns whether the scroller is at an edge that the step points past, which is what lets the step pull it.
    pub fn pull_by(
        &mut self,
        node: &AsyncScrollNode,
        scroll_offset: FloatPoint,
        step_delta: FloatPoint,
        delta_the_scroller_did_not_scroll_by: FloatPoint,
        visual_viewport_magnification: f32,
    ) -> bool {
        // A touchpad step is rarely along one axis exactly. Only its main direction pulls, so that a vertical pan next to
        // a side edge does not creep past that edge.
        let mut overscroll_delta = FloatPoint::default();
        let step_is_mainly_vertical = step_delta.y.abs() >= step_delta.x.abs();
        // A finger only stretches a scroller along an axis that it has something to scroll along, as in UIKit, except
        // that a page always stretches vertically, as in Safari.
        let is_under_a_finger = self.feel == ScrollFeel::Touchscreen;
        if step_is_mainly_vertical {
            let delta_y = delta_the_scroller_did_not_scroll_by.y;
            let is_at_the_edge_the_delta_points_past = (delta_y < 0.0 && scroll_offset.y <= node.min_scroll_offset.y)
                || (delta_y > 0.0 && scroll_offset.y >= node.max_scroll_offset.y);
            let finger_can_stretch_vertically =
                !is_under_a_finger || node.is_viewport || node.max_scroll_offset.y > node.min_scroll_offset.y;
            if node.can_be_wheel_scrolled_vertically
                && node.shows_overscroll_effect_vertically
                && finger_can_stretch_vertically
                && is_at_the_edge_the_delta_points_past
            {
                overscroll_delta.y = delta_y;
            }
        } else {
            let delta_x = delta_the_scroller_did_not_scroll_by.x;
            let is_at_the_edge_the_delta_points_past = (delta_x < 0.0 && scroll_offset.x <= node.min_scroll_offset.x)
                || (delta_x > 0.0 && scroll_offset.x >= node.max_scroll_offset.x);
            let finger_can_stretch_horizontally =
                !is_under_a_finger || node.max_scroll_offset.x > node.min_scroll_offset.x;
            if node.can_be_wheel_scrolled_horizontally
                && node.shows_overscroll_effect_horizontally
                && finger_can_stretch_horizontally
                && is_at_the_edge_the_delta_points_past
            {
                overscroll_delta.x = delta_x;
            }
        }
        if overscroll_delta.is_zero() {
            return false;
        }

        let active = match self
            .active_overscrolls
            .iter()
            .position(|active| active.stable_node_id == node.stable_node_id)
        {
            Some(index) => &mut self.active_overscrolls[index],
            None => {
                // A zoomed page shows only the part of the viewport's scrollport that its visual viewport is on, and that part
                // is what bounds how far the viewport stretches.
                let mut scrollport_size = FloatSize {
                    width: node.scrollport_rect.width as f32,
                    height: node.scrollport_rect.height as f32,
                };
                if node.is_viewport {
                    scrollport_size.width *= 1.0_f32 / visual_viewport_magnification;
                    scrollport_size.height *= 1.0_f32 / visual_viewport_magnification;
                }
                if scrollport_size.width.is_nan()
                    || scrollport_size.height.is_nan()
                    || scrollport_size.width < 0.0
                    || scrollport_size.height < 0.0
                {
                    return false;
                }
                self.active_overscrolls.push(ActiveOverscroll {
                    stable_node_id: node.stable_node_id,
                    overscroll: ElasticOverscroll::new(scrollport_size, visual_viewport_magnification, self.feel),
                });
                self.active_overscrolls.last_mut().unwrap()
            }
        };
        active.overscroll.pull_by(overscroll_delta);
        true
    }

    // Lets go of what the fingers hold stretched, with the velocity of the steps as they arrived here unless the platform
    // measured how fast the fingers moved as they lifted, or momentum carried the scroller into its edge with a velocity
    // of its own. The velocity is in the pixels of the steps per second.
    pub fn release_held_by_fingers(&mut self, measured_velocity: Option<FloatPoint>, now: MonotonicTime) {
        let velocity = measured_velocity
            .or_else(|| self.step_velocity_tracker.velocity_at_lift(now))
            .unwrap_or_default();
        for active in &mut self.active_overscrolls {
            active.overscroll.release(velocity, now);
        }
    }

    // Whether fingers hold a scroller stretched past an edge.
    pub fn holds_stretch(&self) -> bool {
        self.active_overscrolls
            .iter()
            .any(|active| active.overscroll.is_held_stretched())
    }

    // A scroller that something else scrolls along an axis it is stretched in lets go of the stretch at once, while one
    // that something else scrolls smoothly springs back from it.
    pub fn drop_stretch_moved_by(&mut self, stable_node_id: AsyncScrollNodeStableID, scroll_delta: FloatPoint) {
        let stretch = self.stretch_of(stable_node_id);
        if (stretch.x != 0.0 && scroll_delta.x != 0.0) || (stretch.y != 0.0 && scroll_delta.y != 0.0) {
            self.active_overscrolls
                .retain(|active| active.stable_node_id != stable_node_id);
        }
    }

    pub fn release_stretch_of(&mut self, stable_node_id: AsyncScrollNodeStableID, now: MonotonicTime) {
        if let Some(active) = self.active_overscroll_of(stable_node_id)
            && !active.overscroll.is_rebounding()
        {
            active.overscroll.release(FloatPoint::default(), now);
        }
    }

    pub fn end_gesture(&mut self, measured_velocity: Option<FloatPoint>, now: MonotonicTime) {
        self.release_held_by_fingers(measured_velocity, now);
        self.step_velocity_tracker.reset();
    }

    pub fn forget(&mut self) {
        self.active_overscrolls.clear();
        self.step_velocity_tracker.reset();
    }

    pub fn did_install_scrolling_state(&mut self, async_scroll_tree: &AsyncScrollTree) {
        self.active_overscrolls.retain(|active| {
            let node = async_scroll_tree
                .scroll_node_index_for_stable_id(active.stable_node_id)
                .and_then(|index| async_scroll_tree.scroll_node_for_index(index));
            let Some(node) = node else {
                return false;
            };
            // A scroller that has been told not to stretch along an axis since it was pulled lets go at once.
            let stretch = active.overscroll.stretch();
            !((stretch.x != 0.0 && !node.shows_overscroll_effect_horizontally)
                || (stretch.y != 0.0 && !node.shows_overscroll_effect_vertically))
        });
    }

    pub fn has_rebound(&self) -> bool {
        self.active_overscrolls
            .iter()
            .any(|active| active.overscroll.is_rebounding())
    }

    pub fn advance_rebounds(&mut self, frame_time: MonotonicTime) -> bool {
        let mut a_presented_stretch_changed = false;
        self.active_overscrolls.retain_mut(|active| {
            if !active.overscroll.is_rebounding() {
                return true;
            }
            let stretch_before = active.overscroll.stretch();
            let is_still_rebounding = active.overscroll.advance_rebound_to(frame_time);
            if active.overscroll.stretch() != stretch_before {
                a_presented_stretch_changed = true;
            }
            is_still_rebounding
        });
        a_presented_stretch_changed
    }

    // The scroll offsets to present when a scroller is stretched, which are the only ones that leave a scroll range.
    pub fn stretched_scroll_state_snapshot(
        &self,
        scroll_state_snapshot: &ScrollStateSnapshot,
        async_scroll_tree: &AsyncScrollTree,
    ) -> Option<ScrollStateSnapshot> {
        let mut stretched_scroll_state_snapshot = None;
        for active in &self.active_overscrolls {
            let stretch = active.overscroll.stretch();
            if stretch.is_zero() {
                continue;
            }
            let Some(scroll_node_index) = async_scroll_tree.scroll_node_index_for_stable_id(active.stable_node_id)
            else {
                continue;
            };
            let snapshot = stretched_scroll_state_snapshot.get_or_insert_with(|| scroll_state_snapshot.clone());
            // Only the scroller's own entry moves. The sticky boxes in it keep the shifts resolved for the scroll offset
            // it really has, so they move with its content.
            snapshot.set_device_offset_for_index(
                scroll_node_index,
                snapshot.device_offset_for_index(scroll_node_index) - stretch,
            );
        }
        stretched_scroll_state_snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ak::time::Duration;
    use libcompositing_rust::display_list::commands::UniqueNodeId;
    use libcompositing_rust::scrolling::{AsyncScrollNodeKind, SpatialNodeIndex};
    use libgfx_rust::IntRect;

    fn scroller(is_viewport: bool, max_scroll_offset: FloatPoint) -> AsyncScrollNode {
        AsyncScrollNode {
            scroll_node_index: SpatialNodeIndex(1),
            stable_node_id: AsyncScrollNodeStableID {
                node_id: UniqueNodeId(1),
                kind: if is_viewport {
                    AsyncScrollNodeKind::Viewport
                } else {
                    AsyncScrollNodeKind::Element
                },
                pseudo_element_type: 0,
            },
            parent_scroll_node_index: None,
            scrollport_rect: IntRect::new(0, 0, 1000, 2000),
            page_step: FloatPoint::default(),
            min_scroll_offset: FloatPoint::default(),
            max_scroll_offset,
            is_viewport,
            can_be_wheel_scrolled_horizontally: true,
            can_be_wheel_scrolled_vertically: true,
            chains_scroll_to_ancestors_horizontally: true,
            chains_scroll_to_ancestors_vertically: true,
            shows_overscroll_effect_horizontally: true,
            shows_overscroll_effect_vertically: true,
        }
    }

    fn controller_for(feel: ScrollFeel) -> ElasticOverscrollController {
        let mut controller = ElasticOverscrollController::default();
        controller.set_enabled(true, feel);
        controller
    }

    // A step that the scroller cannot scroll by at all, from the top left of its scroll range.
    fn pulls(controller: &mut ElasticOverscrollController, node: &AsyncScrollNode, step: FloatPoint) -> bool {
        controller.pull_by(node, FloatPoint::default(), step, step, 1.0)
    }

    const UP: FloatPoint = FloatPoint { x: 0.0, y: -100.0 };
    const LEFT: FloatPoint = FloatPoint { x: -100.0, y: 0.0 };

    #[test]
    fn a_finger_stretches_a_page_down_past_its_top_even_if_it_has_nothing_to_scroll() {
        let mut controller = controller_for(ScrollFeel::Touchscreen);
        let short_page = scroller(true, FloatPoint::default());
        assert!(pulls(&mut controller, &short_page, UP));
        assert!(controller.stretch_of(short_page.stable_node_id).y < 0.0);
    }

    #[test]
    fn a_finger_only_stretches_a_page_sideways_if_it_scrolls_sideways() {
        let mut controller = controller_for(ScrollFeel::Touchscreen);
        let narrow_page = scroller(true, FloatPoint { x: 0.0, y: 5000.0 });
        assert!(!pulls(&mut controller, &narrow_page, LEFT));
        assert!(controller.stretch_of(narrow_page.stable_node_id).is_zero());
        let wide_page = scroller(true, FloatPoint { x: 500.0, y: 5000.0 });
        assert!(pulls(&mut controller, &wide_page, LEFT));
    }

    #[test]
    fn a_finger_only_stretches_a_box_along_an_axis_that_it_scrolls_along() {
        let mut controller = controller_for(ScrollFeel::Touchscreen);
        let box_without_overflow = scroller(false, FloatPoint::default());
        assert!(!pulls(&mut controller, &box_without_overflow, UP));
        assert!(!pulls(&mut controller, &box_without_overflow, LEFT));
        let tall_box = scroller(false, FloatPoint { x: 0.0, y: 500.0 });
        assert!(pulls(&mut controller, &tall_box, UP));
    }

    #[test]
    fn a_touchpad_stretches_a_box_along_either_axis_as_before() {
        let box_without_overflow = scroller(false, FloatPoint::default());
        let mut controller = controller_for(ScrollFeel::Touchpad);
        assert!(pulls(&mut controller, &box_without_overflow, UP));
        let mut controller = controller_for(ScrollFeel::Touchpad);
        assert!(pulls(&mut controller, &box_without_overflow, LEFT));
    }

    #[test]
    fn a_stretch_that_fingers_let_go_of_springs_back_with_the_speed_that_the_platform_measured() {
        let page = scroller(true, FloatPoint { x: 0.0, y: 5000.0 });
        let start = MonotonicTime::from_nanoseconds(0);
        let farthest_stretch_after_release = |velocity: FloatPoint| {
            let mut controller = controller_for(ScrollFeel::Touchscreen);
            assert!(!controller.holds_stretch());
            pulls(&mut controller, &page, UP);
            assert!(controller.holds_stretch());
            let held_stretch = controller.stretch_of(page.stable_node_id).y;
            controller.end_gesture(Some(velocity), start);
            assert!(!controller.holds_stretch());
            let mut farthest_stretch = held_stretch;
            let mut frame_time = start;
            while controller.has_rebound() {
                frame_time = frame_time + Duration::from_milliseconds(8);
                assert!(frame_time - start < Duration::from_milliseconds(2000));
                controller.advance_rebounds(frame_time);
                farthest_stretch = farthest_stretch.min(controller.stretch_of(page.stable_node_id).y);
            }
            assert!(controller.stretch_of(page.stable_node_id).is_zero());
            (held_stretch, farthest_stretch)
        };
        // Fingers that lift still spring the page straight back. Fingers that lift as they pull carry it further first.
        let (held_stretch, farthest_stretch) = farthest_stretch_after_release(FloatPoint::default());
        assert_eq!(farthest_stretch, held_stretch);
        let (held_stretch, farthest_stretch) = farthest_stretch_after_release(FloatPoint { x: 0.0, y: -3000.0 });
        assert!(farthest_stretch < held_stretch - 10.0, "{farthest_stretch}");
    }
}
