/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The inputs of a scene's plan and the work of planning its layers.

use crate::core::messages::display_list_timing_enabled;
use libcompositing_rust::display_list::animated_transform_spaces::LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS;
use libcompositing_rust::display_list::commands::{CanvasId, SpatialNodeIndex};
use libcompositing_rust::display_list::layers::planning::InputsOfLayerPlan;
use libcompositing_rust::display_list::layers::{ChangeWithinPlan, LayerStack, NoteOnStack};
use libcompositing_rust::display_list::storage::DisplayListStorage;
use libcompositing_rust::scrolling::DisplayList;
use libcompositing_rust::visual_context::{NodesThePageKeepsChanging, VisualContextTree};
use libgfx_rust::{FloatPoint, IntRect};
use std::borrow::Cow;
use std::io::Write;
use std::rc::Weak;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(crate) struct LayerPlan {
    pub inputs: Arc<InputsOfLayerPlan>,
    pub stack: Arc<LayerStack>,
    /// What geometry updates must watch. A stack that replays the whole list reads all its offsets during replay.
    pub nodes_whose_scroll_offset_plan_reads: Arc<[u32]>,
    pub notes: Arc<[NoteOnStack]>,
}

/// How far the page can move a box that it keeps moving from where a plan was made for it, and take an edge of a clip
/// that it keeps changing out from there: the leeway plans give both but for a pixel, which the rounding of where frames
/// draw them takes.
pub(crate) const FARTHEST_THE_PAGE_MOVES_A_BOX_WHILE_A_PLAN_HOLDS: f32 =
    (LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS - 1) as f32;

impl LayerPlan {
    /// What `tree` differs in from the tree that the plan was made under, or none where the plan is not one for `tree`
    /// however little the page moves its boxes and the edges of its clips.
    pub fn change_since_made(&self, tree: &Arc<VisualContextTree>) -> Option<ChangeWithinPlan> {
        if Arc::ptr_eq(self.inputs.tree(), tree) {
            return Some(ChangeWithinPlan {
                farthest_move_in_device_pixels: 0.0,
                keeps_tiles: true,
            });
        }
        self.stack.change_within_plan(self.inputs.tree(), tree)
    }

    /// Whether a plan is still one for a tree that `change` made of the tree it was made under.
    pub fn holds_after(change: Option<ChangeWithinPlan>) -> bool {
        change.is_some_and(|change| {
            change.farthest_move_in_device_pixels <= FARTHEST_THE_PAGE_MOVES_A_BOX_WHILE_A_PLAN_HOLDS
        })
    }
}

#[derive(Clone)]
pub(crate) enum LayerPlanForFrame {
    Held(LayerPlan),
    Pending,
}

impl LayerPlanForFrame {
    pub fn held(&self) -> Option<&LayerPlan> {
        match self {
            Self::Held(plan) => Some(plan),
            Self::Pending => None,
        }
    }
}

/// A snapshot of the scene's inputs. The job works out the anchors unless `earlier`, the inputs of the plan before for a
/// tree of the same structure, holds them for the same tree.
pub(crate) struct WantedLayerPlan<'a> {
    pub list: Arc<DisplayListStorage>,
    pub tree: Arc<VisualContextTree>,
    pub scroll_offsets: Cow<'a, [FloatPoint]>,
    pub viewport_rect: IntRect,
    pub scrollers_in_use: Arc<[SpatialNodeIndex]>,
    pub still_canvases: Arc<[CanvasId]>,
    pub nodes_the_page_keeps_changing: Arc<NodesThePageKeepsChanging>,
    pub earlier: Option<Arc<InputsOfLayerPlan>>,
}

impl WantedLayerPlan<'_> {
    fn into_owned(self) -> WantedLayerPlan<'static> {
        WantedLayerPlan {
            list: self.list,
            tree: self.tree,
            scroll_offsets: Cow::Owned(self.scroll_offsets.into_owned()),
            viewport_rect: self.viewport_rect,
            scrollers_in_use: self.scrollers_in_use,
            still_canvases: self.still_canvases,
            nodes_the_page_keeps_changing: self.nodes_the_page_keeps_changing,
            earlier: self.earlier,
        }
    }

    /// The inputs of a plan made under `tree`.
    pub fn inputs_under(&self, tree: &Arc<VisualContextTree>) -> InputsOfLayerPlan {
        InputsOfLayerPlan::new_after(
            self.earlier.as_deref(),
            self.list.clone(),
            tree.clone(),
            self.scrollers_in_use.clone(),
            self.nodes_the_page_keeps_changing.clone(),
            &self.scroll_offsets,
            self.viewport_rect,
        )
        .with_still_canvases(self.still_canvases.clone())
    }

    /// Whether `plan` is one for all that is wanted.
    pub fn is_served_by(&self, plan: &LayerPlan) -> bool {
        self.matches_but_for_tree(&plan.inputs) && LayerPlan::holds_after(plan.change_since_made(&self.tree))
    }

    pub fn matches_but_for_tree(&self, inputs: &InputsOfLayerPlan) -> bool {
        // With the same list object only the tree, the viewport, the scrollers in use, the still canvases, the nodes the
        // page keeps changing and the offsets the plan reads can differ.
        Arc::ptr_eq(&self.list, inputs.list())
            && self.viewport_rect == inputs.viewport_rect()
            && (Arc::ptr_eq(&self.scrollers_in_use, inputs.scrollers_in_use())
                || self.scrollers_in_use == *inputs.scrollers_in_use())
            && (Arc::ptr_eq(&self.still_canvases, inputs.still_canvases())
                || self.still_canvases == *inputs.still_canvases())
            && (Arc::ptr_eq(
                &self.nodes_the_page_keeps_changing,
                inputs.nodes_the_page_keeps_changing(),
            ) || self.nodes_the_page_keeps_changing == *inputs.nodes_the_page_keeps_changing())
            && inputs.reads_same_offsets(&self.scroll_offsets)
    }
}

pub(crate) struct PreparedLayerPlan {
    pub plan: LayerPlan,
    timing: Option<LayerPlanTiming>,
}

struct LayerPlanTiming {
    inputs: Arc<InputsOfLayerPlan>,
    asked_at: Instant,
    duration: Duration,
    layer_count: usize,
    outcome: &'static str,
}

impl Drop for LayerPlanTiming {
    fn drop(&mut self) {
        let _ = writeln!(
            std::io::stderr(),
            "LAYER_PLAN layers={} runs={} plan={} waited={} outcome={}",
            self.layer_count,
            self.inputs.list().run_count(),
            self.duration.as_micros(),
            self.asked_at.elapsed().as_micros(),
            self.outcome,
        );
    }
}

impl PreparedLayerPlan {
    pub fn new(wanted: WantedLayerPlan<'_>, asked_at: Instant) -> Self {
        let started_at = Instant::now();
        let inputs = Arc::new(wanted.inputs_under(&wanted.tree));
        let planned = inputs.plan();
        let notes = planned.notes_for_layers_overlay().into();
        let stack = Arc::new(planned.stack);
        let nodes_whose_scroll_offset_plan_reads = if stack.replays_whole_list() {
            Arc::default()
        } else {
            inputs.nodes_whose_scroll_offset_plan_reads().collect()
        };
        let duration = started_at.elapsed();
        let timing = display_list_timing_enabled().then(|| LayerPlanTiming {
            inputs: inputs.clone(),
            asked_at,
            duration,
            layer_count: stack.layers().len(),
            outcome: "dropped",
        });
        Self {
            plan: LayerPlan {
                inputs,
                stack,
                nodes_whose_scroll_offset_plan_reads,
                notes,
            },
            timing,
        }
    }

    pub fn into_plan(mut self, outcome: &'static str) -> LayerPlan {
        if let Some(timing) = &mut self.timing {
            timing.outcome = outcome;
        }
        self.plan
    }
}

/// Publishes to the context's result slot and reports whether it needs a wake.
pub(crate) type StackPreparationTask = Box<dyn FnOnce() -> bool + Send>;

/// A result slot owned by the context, with the identity of the list on the event loop.
pub(crate) struct PendingLayerPlan {
    display_list: Weak<DisplayList>,
    result: Arc<Mutex<Option<PreparedLayerPlan>>>,
}

impl PendingLayerPlan {
    pub fn new(display_list: Weak<DisplayList>, wanted: WantedLayerPlan<'_>) -> (Self, StackPreparationTask) {
        let result = Arc::new(Mutex::new(None));
        let pending = Arc::downgrade(&result);
        let asked_at = Instant::now();
        let wanted = wanted.into_owned();
        let task = Box::new(move || {
            if pending.strong_count() == 0 {
                return false;
            }
            let plan = PreparedLayerPlan::new(wanted, asked_at);
            let Some(result) = pending.upgrade() else {
                return false;
            };
            *result.lock().unwrap() = Some(plan);
            true
        });
        (Self { display_list, result }, task)
    }

    pub fn is_ready(&self) -> bool {
        self.result.lock().unwrap().is_some()
    }

    pub fn take(self) -> (Weak<DisplayList>, PreparedLayerPlan) {
        let result = self.result.lock().unwrap().take().expect("planning has completed");
        (self.display_list, result)
    }
}
