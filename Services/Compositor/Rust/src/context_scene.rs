/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What WebContent last sent a context to draw, and the visual context tree it is drawn with: the one WebContent sent, with the visual viewport this context has pinch-zoomed or panned since, and with its visual animations sampled.

use crate::changes_by_page::{ChangesByPage, ViewOfPage};
use crate::layer_plan::{
    FARTHEST_THE_PAGE_MOVES_A_BOX_WHILE_A_PLAN_HOLDS, LayerPlan, PreparedLayerPlan, WantedLayerPlan,
};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::{CanvasId, SpatialNodeIndex};
use libcompositing_rust::display_list::layers::ChangeWithinPlan;
use libcompositing_rust::scrolling::{DisplayList, ScrollStateSnapshot, TransformWithOrigin};
use libcompositing_rust::visual_animation::VisualAnimationSample;
use libcompositing_rust::visual_context::VisualContextTree;
use libgfx_rust::{
    AffineTransform, FloatMatrix4x4, FloatPoint, FloatRect, IntRect, IntSize, enclosing_int_rect, multiply_affine,
    scale_matrix,
};
use std::borrow::Cow;
use std::io::Write;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

pub struct PreparedVisualContextTree {
    pub published: Arc<VisualContextTree>,
    pub for_layer_plans: Arc<VisualContextTree>,
}

impl PreparedVisualContextTree {
    pub fn new(published: Arc<VisualContextTree>) -> Self {
        let for_layer_plans = VisualContextTree::with_visual_viewport_at_identity(&published);
        Self {
            published,
            for_layer_plans,
        }
    }
}

/// How many more steps as far as the latest one of the page a plan is to hold for when the next one is asked for, which
/// is made and has the tiles of its stack keyed meanwhile.
const STEPS_OF_THE_PAGE_WHILE_THE_NEXT_PLAN_IS_MADE: f32 = 3.0;

/// The scene's plan and the identity of the list it was made for.
struct HeldLayerPlan {
    plan: LayerPlan,
    display_list: Weak<DisplayList>,
    /// What the raster tree differs in from the tree the plan was made under, or none where the plan is not one for it.
    change_since_made: Option<ChangeWithinPlan>,
    /// How much farther the latest raster tree has the page's boxes and the edges of its clips from where the plan was
    /// made for them than the one before it had them, in device pixels.
    latest_step: f32,
}

impl HeldLayerPlan {
    fn is_of(&self, display_list: &Rc<DisplayList>) -> bool {
        std::ptr::eq(self.display_list.as_ptr(), Rc::as_ptr(display_list))
    }

    fn distance_page_moved_boxes(change: Option<ChangeWithinPlan>) -> f32 {
        change.map_or(0.0, |change| change.farthest_move_in_device_pixels)
    }

    fn holds_under_raster_tree(&self) -> bool {
        LayerPlan::holds_after(self.change_since_made)
    }

    fn serves(&self, wanted: &WantedLayerPlan<'_>) -> bool {
        wanted.matches_but_for_tree(&self.plan.inputs) && self.holds_under_raster_tree()
    }

    fn raster_tree_was_replaced(&mut self, raster_tree: &Arc<VisualContextTree>) {
        let change = self.plan.change_since_made(raster_tree);
        self.latest_step =
            Self::distance_page_moved_boxes(change) - Self::distance_page_moved_boxes(self.change_since_made);
        self.change_since_made = change;
    }

    /// Has frames show the raster tree with the tiles they show an earlier tree with where the plan lets them.
    fn keep_tiles_of_earlier_tree(&self, earlier: &VisualContextTree, raster_tree: &VisualContextTree) {
        let Some(change_since_made) = self.change_since_made else {
            return;
        };
        if change_since_made.keeps_tiles {
            raster_tree.show_with_the_tiles_of(self.plan.inputs.tree());
        } else if (self.plan.stack.change_within_plan(earlier, raster_tree)).is_some_and(|change| change.keeps_tiles) {
            raster_tree.show_with_the_tiles_of(earlier);
        }
    }

    /// Whether to have the next plan made though this one holds, as it soon will not where the page goes on to move its
    /// boxes and the edges of its clips as it did with its latest step.
    fn next_is_due(&self) -> bool {
        let farthest = FARTHEST_THE_PAGE_MOVES_A_BOX_WHILE_A_PLAN_HOLDS
            - STEPS_OF_THE_PAGE_WHILE_THE_NEXT_PLAN_IS_MADE * self.latest_step;
        let farthest = farthest.clamp(0.0, FARTHEST_THE_PAGE_MOVES_A_BOX_WHILE_A_PLAN_HOLDS / 2.0);
        Self::distance_page_moved_boxes(self.change_since_made) > farthest
    }
}

#[derive(Default)]
pub struct ContextScene {
    display_list: Option<Rc<DisplayList>>,
    visual_context_tree: Option<Arc<VisualContextTree>>,
    layer_plan: Option<HeldLayerPlan>,
    async_visual_viewport_transform: Option<TransformWithOrigin>,
    visual_context_tree_for_compositing: Option<Arc<VisualContextTree>>,
    sampled_visual_context_tree: Option<Arc<VisualContextTree>>,
    samples_of_visual_animations: Option<SamplesOfVisualAnimations>,
    has_active_visual_animations: bool,
    /// The published tree with its visual viewport at identity, which plans of layers are made under and frames raster
    /// under. It stays the same copy while the trees WebContent publishes differ from it only in the visual viewport.
    raster_tree: Option<Arc<VisualContextTree>>,
    tree_at_raster_scale: Option<TreeAtRasterScale>,
    sampled_raster_tree: Option<SampledRasterTree>,
    /// The raster scale frames hold while the compositor zooms the page, or none at rest.
    raster_scale_while_zooming: Option<i32>,
    /// The scroll nodes of the scrollers in use, in the order of their indices.
    scrollers_in_use: Arc<[SpatialNodeIndex]>,
    /// The canvases the display list draws that are still, in the order of their IDs.
    still_canvases: Arc<[CanvasId]>,
    changes_by_page: ChangesByPage,
}

/// The values the visual animations took when the compositor last sampled them, and the time of that sample. A sample
/// at which no animation takes another value, as between two steps of a stepped easing, keeps the values it had, so
/// that the trees that hold them stay the same copies and frames keep what they worked out of those.
struct SamplesOfVisualAnimations {
    time_ns: i64,
    values: Rc<[Option<VisualAnimationSample>]>,
}

/// The raster tree with its visual viewport at a raster scale other than 1.
struct TreeAtRasterScale {
    raster_scale: i32,
    raster_tree: Arc<VisualContextTree>,
    tree: Arc<VisualContextTree>,
}

/// The tree frames raster with, holding the samples of the visual animations, with the number of the copy the samples
/// were written into and the values of the samples.
struct SampledRasterTree {
    copy_without_samples: u64,
    values_of_samples: Rc<[Option<VisualAnimationSample>]>,
    tree: Arc<VisualContextTree>,
}

/// What sampling the visual animations for a frame found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdvanceOfVisualAnimations {
    pub some_animation_is_active: bool,
    /// Whether an animation took another value than at the sample before, which a frame is to show.
    pub some_animation_took_another_value: bool,
}

/// What a frame rasters the page with and how it shows that raster.
pub struct RasterOfFrame {
    pub visual_context_tree: Arc<VisualContextTree>,
    /// `visual_context_tree` at a raster scale of 1, without the samples of the visual animations.
    pub tree_as_layers_are_planned: Arc<VisualContextTree>,
    pub raster_to_frame: Option<AffineTransform>,
    /// How many raster pixels the frame rasters each device pixel of the layout viewport at: a power of two, at which
    /// the rects of a plan stay on whole pixels.
    pub raster_scale: i32,
}

// A scale this close to another shows the raster at that scale.
const SCALE_ROUNDING_OF_RASTER_TO_FRAME: f32 = 1e-4;
const LARGEST_RASTER_SCALE: i32 = 8;

/// The raster scale of frames that show the page zoomed by `zoom` at rest: the smallest power of two the zoom does not
/// pass, so that frames scale their raster down, by at most half.
fn raster_scale_at_rest_for(zoom: f32) -> i32 {
    let mut raster_scale = 1;
    while raster_scale < LARGEST_RASTER_SCALE
        && (raster_scale as f32) < zoom * (1.0 - SCALE_ROUNDING_OF_RASTER_TO_FRAME)
    {
        raster_scale *= 2;
    }
    raster_scale
}

/// The largest power of two, from 1, that `zoom` reaches.
fn largest_raster_scale_reached_by(zoom: f32) -> i32 {
    let mut raster_scale = 1;
    while raster_scale < LARGEST_RASTER_SCALE
        && (raster_scale * 2) as f32 <= zoom * (1.0 + SCALE_ROUNDING_OF_RASTER_TO_FRAME)
    {
        raster_scale *= 2;
    }
    raster_scale
}

/// The raster scale of frames that show the page zoomed by `zoom` while the compositor zooms it, which keeps `held` for
/// as long as frames scale it by between half and twice: past twice, the largest power of two the zoom reaches, and
/// below half, the scale at rest.
fn raster_scale_while_zooming_to(held: i32, zoom: f32) -> i32 {
    let frame_scales_held_by = zoom / held as f32;
    if frame_scales_held_by > 2.0 {
        largest_raster_scale_reached_by(zoom)
    } else if frame_scales_held_by < 0.5 {
        raster_scale_at_rest_for(zoom)
    } else {
        held
    }
}

/// How a frame that places the layout viewport in its pixels through `viewport_to_frame` maps a raster of the raster tree
/// at `raster_scale` to its pixels through the visual viewport `transform`: none where it shows the raster as it is, a
/// translation alone rounded to whole pixels, or a scale and a translation. A visual viewport that does more than scale
/// and translate the page, which no page gets, is left out.
fn raster_to_frame_through_visual_viewport(
    transform: &TransformWithOrigin,
    raster_scale: i32,
    viewport_to_frame: AffineTransform,
) -> Option<AffineTransform> {
    let matrix = transform.matrix_including_origin();
    let visual_viewport = matrix
        .is_2d_affine()
        .then(|| matrix.extract_2d_affine())
        .filter(|visual_viewport| {
            visual_viewport.b() == 0.0
                && visual_viewport.c() == 0.0
                && visual_viewport.a() > 0.0
                && visual_viewport.d() > 0.0
                && visual_viewport.values.iter().all(|value| value.is_finite())
        })
        .unwrap_or(AffineTransform::identity());
    let raster_to_layout_viewport = 1.0 / raster_scale as f32;
    let raster_to_frame = multiply_affine(viewport_to_frame, visual_viewport)
        .scaled(raster_to_layout_viewport, raster_to_layout_viewport);
    let keeps_size = |scale: f32| (scale - 1.0).abs() <= SCALE_ROUNDING_OF_RASTER_TO_FRAME;
    if !keeps_size(raster_to_frame.a()) || !keeps_size(raster_to_frame.d()) {
        return Some(raster_to_frame);
    }
    let (x, y) = (raster_to_frame.e().round(), raster_to_frame.f().round());
    (x != 0.0 || y != 0.0).then(|| AffineTransform::new(1.0, 0.0, 0.0, 1.0, x, y))
}

impl ContextScene {
    /// Takes a list with its tree while `view` is shown of the page.
    pub fn install(
        &mut self,
        display_list: Rc<DisplayList>,
        visual_context_tree: PreparedVisualContextTree,
        view: ViewOfPage<'_>,
        now: MonotonicTime,
    ) {
        self.display_list = Some(display_list);
        self.take_visual_context_tree(visual_context_tree, view, now);
    }

    fn take_visual_context_tree(
        &mut self,
        visual_context_tree: PreparedVisualContextTree,
        view: ViewOfPage<'_>,
        now: MonotonicTime,
    ) {
        self.take_visual_context_tree_unless_content_is_unchanged(visual_context_tree, view, now);
        let visual_context_tree = self.visual_context_tree.as_ref().unwrap();
        self.has_active_visual_animations = visual_context_tree.has_active_visual_animation_at(now.nanoseconds());
        // A replacement tree can be presented before the next vsync. Keep the time of the most recent sample so that
        // presentation remains continuous, but sample dormant and completed descriptors at the current boundary when
        // necessary.
        let sample_time_ns = if !visual_context_tree.has_visual_animations() {
            None
        } else if !self.has_active_visual_animations {
            Some(now.nanoseconds())
        } else {
            self.samples_of_visual_animations
                .as_ref()
                .map(|samples| samples.time_ns)
        };
        match sample_time_ns {
            Some(sample_time_ns) => {
                self.sample_visual_animations_at(sample_time_ns);
            }
            None => self.samples_of_visual_animations = None,
        }
    }

    /// Samples the visual animations of the tree at `time_ns`, and answers whether any of them took another value than
    /// at the sample before.
    fn sample_visual_animations_at(&mut self, time_ns: i64) -> bool {
        let values = self
            .visual_context_tree
            .as_ref()
            .unwrap()
            .visual_animation_samples_at(time_ns);
        if let Some(samples) = &mut self.samples_of_visual_animations
            && *samples.values == *values
        {
            samples.time_ns = time_ns;
            return false;
        }
        self.samples_of_visual_animations = Some(SamplesOfVisualAnimations {
            time_ns,
            values: values.into(),
        });
        self.sampled_visual_context_tree = None;
        true
    }

    // Keeping the held tree keeps what frames cached under the number of its copy, and the main thread publishes most
    // lists with the content of the tree before.
    fn take_visual_context_tree_unless_content_is_unchanged(
        &mut self,
        tree: PreparedVisualContextTree,
        view: ViewOfPage<'_>,
        now: MonotonicTime,
    ) {
        if let Some(held) = &self.visual_context_tree {
            if held.has_same_content_as(&tree.published) {
                return;
            }
            self.changes_by_page.tree_was_replaced(held, &tree.published, view, now);
        }
        self.invalidate_visual_context_tree_for_compositing();
        let raster_tree = VisualContextTree::tree_of_layer_plans_for(&tree.for_layer_plans, self.raster_tree.as_ref());
        if let Some(earlier) = &self.raster_tree
            && !Arc::ptr_eq(earlier, &raster_tree)
            && let Some(held) = &mut self.layer_plan
        {
            held.raster_tree_was_replaced(&raster_tree);
            // Frames go on showing the list before a new one only under the tree that they show it with.
            if self.display_list.as_ref().is_some_and(|list| held.is_of(list)) {
                held.keep_tiles_of_earlier_tree(earlier, &raster_tree);
            }
        }
        self.raster_tree = Some(raster_tree);
        self.visual_context_tree = Some(tree.published);
    }

    /// Whether the plan after the one that the scene holds is to be made ahead of when frames need it.
    pub(crate) fn next_layer_plan_is_due(&self) -> bool {
        self.layer_plan.as_ref().is_some_and(HeldLayerPlan::next_is_due)
    }

    /// Takes a tree for the installed display list while `view` is shown of the page. Returns false, leaving everything as
    /// it was, for one that does not fit the list.
    pub fn replace_visual_context_tree(
        &mut self,
        visual_context_tree: PreparedVisualContextTree,
        view: ViewOfPage<'_>,
        now: MonotonicTime,
    ) -> bool {
        if self.display_list.as_ref().is_none_or(|list| {
            list.compatible_visual_context_tree_structural_epoch() != visual_context_tree.published.structural_epoch
        }) {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping stale visual context tree update (tree epoch {}, display list epoch {})",
                visual_context_tree.published.structural_epoch,
                self.display_list
                    .as_ref()
                    .map_or(0, |list| list.compatible_visual_context_tree_structural_epoch())
            );
            return false;
        }
        if self.display_list.as_ref().is_some_and(|list| {
            !visual_context_tree
                .published
                .display_list_contexts_are_valid(list.storage().runs())
        }) {
            let _ = writeln!(
                std::io::stderr(),
                "Compositor: Dropping visual context tree update incompatible with the display list's recorded contexts"
            );
            return false;
        }
        self.take_visual_context_tree(visual_context_tree, view, now);
        true
    }

    pub(crate) fn wanted_layer_plan<'a>(
        &self,
        viewport_rect: IntRect,
        scroll_offsets: &'a [FloatPoint],
    ) -> Option<(Weak<DisplayList>, WantedLayerPlan<'a>)> {
        let list = self.display_list.as_ref()?;
        let tree = self.raster_tree.as_ref()?;
        let earlier = self
            .layer_plan
            .as_ref()
            .map(|held| &held.plan.inputs)
            .filter(|inputs| inputs.tree().structural_epoch == tree.structural_epoch)
            .cloned();
        Some((
            Rc::downgrade(list),
            WantedLayerPlan {
                list: list.storage().clone(),
                tree: tree.clone(),
                scroll_offsets: Cow::Borrowed(scroll_offsets),
                viewport_rect,
                scrollers_in_use: self.scrollers_in_use.clone(),
                still_canvases: self.still_canvases.clone(),
                nodes_the_page_keeps_changing: self.changes_by_page.nodes_the_page_keeps_changing().clone(),
                earlier,
            },
        ))
    }

    /// Takes the scroll nodes of the scrollers in use, in the order of their indices, which the plans of layers asked
    /// for from now on are made with.
    pub fn set_scrollers_in_use(&mut self, scrollers_in_use: &[SpatialNodeIndex]) {
        if *self.scrollers_in_use != *scrollers_in_use {
            self.scrollers_in_use = scrollers_in_use.into();
        }
    }

    /// Answers whether other canvases are still than before.
    pub fn set_still_canvases(&mut self, still_canvases: Vec<CanvasId>) -> bool {
        if *self.still_canvases == *still_canvases {
            return false;
        }
        self.still_canvases = still_canvases.into();
        true
    }

    /// Notes which of the transforms that the page keeps changing have come to rest by `now`. Answers whether some
    /// have, so that a frame is to show what they hold as it is rastered at rest.
    pub fn note_transforms_at_rest(&mut self, now: MonotonicTime) -> bool {
        self.changes_by_page.note_transforms_at_rest(now)
    }

    /// How long after `now` the next transform that the page keeps changing comes to rest unless the page changes it
    /// before, if there is one that is not at rest.
    pub fn time_until_a_transform_is_at_rest(&self, now: MonotonicTime) -> Option<Duration> {
        self.changes_by_page.time_until_a_transform_is_at_rest(now)
    }

    pub(crate) fn reuse_layer_plan(&self, list: &Weak<DisplayList>, wanted: &WantedLayerPlan<'_>) -> Option<LayerPlan> {
        let held = self.layer_plan.as_ref()?;
        if Weak::ptr_eq(list, &held.display_list) {
            return held.serves(wanted).then(|| held.plan.clone());
        }

        // A new list can contain exactly the same chunks. Give it its own stack identity even in that case.
        if !held.holds_under_raster_tree() {
            return None;
        }
        let inputs = wanted.inputs_under(held.plan.inputs.tree());
        held.plan.inputs.plan_alike_as(&inputs).then(|| LayerPlan {
            inputs: Arc::new(inputs),
            stack: Arc::new((*held.plan.stack).clone()),
            ..held.plan.clone()
        })
    }

    /// Holds a plan for the frames of the scene as it is.
    pub(crate) fn hold_layer_plan(&mut self, display_list: Weak<DisplayList>, plan: LayerPlan) {
        if let Some(held) = &self.layer_plan
            && Arc::ptr_eq(&held.plan.stack, &plan.stack)
        {
            return;
        }
        self.layer_plan = Some(HeldLayerPlan {
            change_since_made: self
                .raster_tree
                .as_ref()
                .and_then(|raster_tree| plan.change_since_made(raster_tree)),
            latest_step: self.layer_plan.as_ref().map_or(0.0, |held| held.latest_step),
            plan,
            display_list,
        });
    }

    pub(crate) fn make_layer_plan(wanted: WantedLayerPlan<'_>) -> LayerPlan {
        PreparedLayerPlan::new(wanted, Instant::now()).into_plan("on-event-loop")
    }

    pub fn display_list(&self) -> &Option<Rc<DisplayList>> {
        &self.display_list
    }
    pub fn visual_context_tree(&self) -> &Option<Arc<VisualContextTree>> {
        &self.visual_context_tree
    }

    pub fn current_visual_context_tree(&self) -> &Arc<VisualContextTree> {
        assert!(self.display_list.is_some());
        assert!(self.visual_context_tree.is_some());
        self.visual_context_tree.as_ref().unwrap()
    }

    pub fn visual_context_tree_for_compositing(&mut self) -> &Arc<VisualContextTree> {
        if let Some(transform) = self.async_visual_viewport_transform
            && self.visual_context_tree_for_compositing.is_none()
        {
            self.sampled_visual_context_tree = None;
            self.visual_context_tree_for_compositing = Some(Arc::new(
                self.current_visual_context_tree()
                    .with_visual_viewport_transform(&transform),
            ));
        }
        let unsampled_tree = self
            .visual_context_tree_for_compositing
            .as_ref()
            .unwrap_or_else(|| self.visual_context_tree.as_ref().unwrap());
        let Some(samples) = &self.samples_of_visual_animations else {
            return unsampled_tree;
        };
        if self.sampled_visual_context_tree.is_none() {
            self.sampled_visual_context_tree = Some(Arc::new(
                unsampled_tree.with_samples_of_visual_animations(&samples.values),
            ));
        }
        self.sampled_visual_context_tree.as_ref().unwrap()
    }

    /// A frame rasters the raster tree at a power of two of the layout viewport's device pixels, at least as many as
    /// `viewport_to_frame` places each of them in the frame with, and maps the raster to its pixels through the visual
    /// viewport and through `viewport_to_frame`.
    pub fn raster_of_frame(&mut self, viewport_to_frame: AffineTransform) -> RasterOfFrame {
        let scale_of_viewport_in_frame = viewport_to_frame.a().max(viewport_to_frame.d());
        let raster_scale = raster_scale_at_rest_for(scale_of_viewport_in_frame).max(self.raster_scale_of_frames());
        RasterOfFrame {
            visual_context_tree: self.sampled_tree_at_raster_scale(raster_scale),
            tree_as_layers_are_planned: self
                .raster_tree
                .clone()
                .expect("a frame draws a scene that holds a tree"),
            raster_to_frame: raster_to_frame_through_visual_viewport(
                &self.visual_viewport_transform(),
                raster_scale,
                viewport_to_frame,
            ),
            raster_scale,
        }
    }

    /// The raster scale of frames: the one they hold while the compositor zooms the page, and the one for the zoom at
    /// rest.
    pub fn raster_scale_of_frames(&self) -> i32 {
        self.raster_scale_while_zooming
            .unwrap_or_else(|| raster_scale_at_rest_for(self.visual_viewport_magnification()))
    }

    /// Zooms the visual viewport to `transform` for a step of a pinch, which frames show from a raster they hold the
    /// scale of until the zoom leaves the range they scale it by.
    pub fn zoom_visual_viewport(&mut self, transform: TransformWithOrigin) {
        let held = self.raster_scale_of_frames();
        self.set_async_visual_viewport_transform(transform);
        self.raster_scale_while_zooming = Some(raster_scale_while_zooming_to(
            held,
            self.visual_viewport_magnification(),
        ));
    }

    /// Ends the zoom of the compositor, after which frames raster at the scale for the zoom at rest. Answers whether
    /// that is another scale than the one they held.
    pub fn settle_raster_scale(&mut self) -> bool {
        let Some(held) = self.raster_scale_while_zooming.take() else {
            return false;
        };
        held != self.raster_scale_of_frames()
    }

    fn sampled_tree_at_raster_scale(&mut self, raster_scale: i32) -> Arc<VisualContextTree> {
        let raster_tree = self
            .raster_tree
            .clone()
            .expect("a frame draws a scene that holds a tree");
        let tree = if raster_scale == 1 {
            self.tree_at_raster_scale = None;
            raster_tree
        } else {
            match &self.tree_at_raster_scale {
                Some(at_scale)
                    if at_scale.raster_scale == raster_scale && Arc::ptr_eq(&at_scale.raster_tree, &raster_tree) =>
                {
                    at_scale.tree.clone()
                }
                earlier => {
                    let tree = Arc::new(raster_tree.with_visual_viewport_transform(&TransformWithOrigin {
                        matrix: scale_matrix(raster_scale as f32, raster_scale as f32, 1.0),
                        origin: FloatPoint::default(),
                    }));
                    if let Some(earlier) = earlier
                        && earlier.raster_scale == raster_scale
                        && earlier.raster_tree.copy_without_animation_samples()
                            == raster_tree.copy_without_animation_samples()
                    {
                        tree.show_with_the_tiles_of(&earlier.tree);
                    }
                    self.tree_at_raster_scale = Some(TreeAtRasterScale {
                        raster_scale,
                        raster_tree,
                        tree: tree.clone(),
                    });
                    tree
                }
            }
        };
        let Some(samples) = &self.samples_of_visual_animations else {
            return tree;
        };
        let copy_without_samples = tree.copy.number();
        if let Some(sampled) = &self.sampled_raster_tree
            && sampled.copy_without_samples == copy_without_samples
            && Rc::ptr_eq(&sampled.values_of_samples, &samples.values)
        {
            return sampled.tree.clone();
        }
        let sampled = Arc::new(tree.with_samples_of_visual_animations(&samples.values));
        self.sampled_raster_tree = Some(SampledRasterTree {
            copy_without_samples,
            values_of_samples: samples.values.clone(),
            tree: sampled.clone(),
        });
        sampled
    }

    pub fn visual_viewport_transform(&self) -> TransformWithOrigin {
        if let Some(transform) = self.async_visual_viewport_transform {
            return transform;
        }
        if let Some(tree) = &self.visual_context_tree {
            return tree.visual_viewport_transform();
        }
        TransformWithOrigin {
            matrix: FloatMatrix4x4::identity(),
            origin: Default::default(),
        }
    }

    pub fn visual_viewport_scale(&self) -> Option<f32> {
        let tree = self.visual_context_tree.as_ref()?;
        if let Some(transform) = self.async_visual_viewport_transform {
            return Some(transform.matrix.elements[0][0]);
        }
        Some(tree.visual_viewport_transform().matrix.elements[0][0])
    }

    /// How many screen pixels a zoomed visual viewport shows one pixel of the layout viewport with. Scrollers scroll
    /// and stretch in the pixels of the layout viewport.
    pub fn visual_viewport_magnification(&self) -> f32 {
        let scale = self.visual_viewport_scale().unwrap_or(1.0);
        if scale < 1.0 { 1.0 } else { scale }
    }

    pub fn has_async_visual_viewport_transform(&self) -> bool {
        self.async_visual_viewport_transform.is_some()
    }

    pub fn set_async_visual_viewport_transform(&mut self, transform: TransformWithOrigin) {
        self.invalidate_visual_context_tree_for_compositing();
        self.async_visual_viewport_transform = Some(transform);
    }

    pub fn drop_async_visual_viewport_transform(&mut self) {
        self.invalidate_visual_context_tree_for_compositing();
        self.async_visual_viewport_transform = None;
        self.raster_scale_while_zooming = None;
    }

    /// Samples the visual animations at `now`, for a frame that shows them as of then.
    pub fn advance_visual_animations(&mut self, now: MonotonicTime) -> AdvanceOfVisualAnimations {
        let visual_context_tree = self.visual_context_tree.as_ref().unwrap();
        if !visual_context_tree.has_visual_animations() {
            return AdvanceOfVisualAnimations::default();
        }
        self.has_active_visual_animations = visual_context_tree.has_active_visual_animation_at(now.nanoseconds());
        AdvanceOfVisualAnimations {
            some_animation_is_active: self.has_active_visual_animations,
            some_animation_took_another_value: self.sample_visual_animations_at(now.nanoseconds()),
        }
    }

    /// Whether the visual animations need a frame in a viewport of `viewport_size` scrolled as `scroll_state_snapshot`
    /// tells: whether an animation still running at the time they were last sampled changes pixels that frames show,
    /// as the plan of layers the scene holds tells. Without a plan made for that viewport, every active animation needs
    /// one.
    pub fn visual_animations_need_frame(
        &self,
        scroll_state_snapshot: &ScrollStateSnapshot,
        viewport_size: IntSize,
        now: MonotonicTime,
    ) -> bool {
        let viewport_rect = IntRect::new(0, 0, viewport_size.width, viewport_size.height);
        if !self.has_active_visual_animations || viewport_rect.is_empty() {
            return false;
        }
        let Some(held) = &self.layer_plan else {
            return true;
        };
        let Some((list, wanted)) = self.wanted_layer_plan(viewport_rect, scroll_state_snapshot.device_offsets()) else {
            return true;
        };
        if !Weak::ptr_eq(&held.display_list, &list) || !held.serves(&wanted) {
            return true;
        }
        let Some(part_of_viewport_frames_show) = self.part_of_layout_viewport_frames_show(viewport_rect) else {
            return true;
        };
        let sample_time_ns = self
            .samples_of_visual_animations
            .as_ref()
            .map_or(now.nanoseconds(), |samples| samples.time_ns);
        let animations = held.plan.inputs.tree().visual_animations();
        let stack = &held.plan.stack;
        stack.running_animations_can_show_within(
            |animation_index| {
                animations
                    .get(animation_index as usize)
                    .is_none_or(|animation| !animation.has_finished_at(sample_time_ns))
            },
            &stack.composite_offsets(scroll_state_snapshot.device_offsets()),
            part_of_viewport_frames_show,
        )
    }

    /// The part of the layout viewport, in its device pixels, that frames within `viewport_rect` show through the
    /// visual viewport.
    fn part_of_layout_viewport_frames_show(&self, viewport_rect: IntRect) -> Option<IntRect> {
        let raster_scale = self.raster_scale_of_frames();
        let shown_in_raster = match raster_to_frame_through_visual_viewport(
            &self.visual_viewport_transform(),
            raster_scale,
            AffineTransform::identity(),
        ) {
            Some(raster_to_frame) => raster_to_frame.inverse()?.map_rect(viewport_rect.to_float()),
            None => viewport_rect.to_float(),
        };
        let raster_to_layout_viewport = 1.0 / raster_scale as f32;
        let shown = FloatRect::new(
            shown_in_raster.x * raster_to_layout_viewport,
            shown_in_raster.y * raster_to_layout_viewport,
            shown_in_raster.width * raster_to_layout_viewport,
            shown_in_raster.height * raster_to_layout_viewport,
        );
        // A pixel more on each side covers the rounding of the transform.
        Some(
            enclosing_int_rect(shown)
                .inflated_edges(1, 1, 1, 1)
                .intersected(viewport_rect),
        )
    }

    fn invalidate_visual_context_tree_for_compositing(&mut self) {
        self.sampled_visual_context_tree = None;
        self.visual_context_tree_for_compositing = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::animation_timing::{AnimationEffectTiming, TimeValue};
    use libcompositing_rust::display_list::builder::{DisplayListBuilder, RecordedDisplayList};
    use libcompositing_rust::display_list::commands::{ContextRef, EffectNodeIndex, FillRect, SpatialNodeIndex};
    use libcompositing_rust::display_list::storage::DisplayListStorage;
    use libcompositing_rust::easing::{Easing, STEP_POSITION_JUMP_START};
    use libcompositing_rust::host::FfiVisualAnimationTargetKind;
    use libcompositing_rust::node_slot_id::NodeSlotId;
    use libcompositing_rust::visual_animation::{VisualAnimation, VisualAnimationKeyframe, VisualAnimationValue};
    use libcompositing_rust::visual_context::scroll_state::NO_SCROLL_STATE_SLOT;
    use libcompositing_rust::visual_context::{
        ClipNodeIndex, CompositorScrollNodeRecord, CompositorScrollTable, EffectNodeData, EffectsData, ScrollData,
        SpatialData, TransformData, TransformDataRole, VISUAL_VIEWPORT_NODE_INDEX, VisualContextTree,
    };
    use libgfx_rust::{Color, CompositingAndBlendingOperator, FloatRect, translation_matrix};
    use std::sync::Arc;

    const VIEWPORT: IntRect = IntRect::new(0, 0, 800, 600);
    const DISPLAY_LIST_ID: u64 = 7;

    fn fill_of(rect: IntRect) -> FillRect {
        FillRect {
            rect,
            color: Color::from_rgb(0, 128, 0),
            compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
            background_color_animation_effect: EffectNodeIndex::NONE,
        }
    }

    fn scene_installing(list: Arc<DisplayListStorage>, tree: Arc<VisualContextTree>) -> ContextScene {
        let display_list = DisplayList::new(
            list,
            DISPLAY_LIST_ID,
            tree.structural_epoch,
            None,
            None,
            Default::default(),
        );
        let mut scene = ContextScene::default();
        scene.install(
            Rc::new(display_list),
            PreparedVisualContextTree::new(tree),
            ViewOfPage::default(),
            MonotonicTime::default(),
        );
        scene
    }

    const VIEWPORT_SIZE: IntSize = IntSize {
        width: 800,
        height: 600,
    };
    const DOCUMENT_SCROLL_NODE: SpatialNodeIndex = SpatialNodeIndex(1);
    const BOX_ON_SCREEN: IntRect = IntRect::new(600, 400, 50, 50);
    const BOX_BELOW_SCREEN: IntRect = IntRect::new(100, 1500, 50, 50);
    const RUNS_FOREVER: f64 = f64::INFINITY;

    // A box of the document that an animation of one-second iterations, from time zero, fades out: evenly, or in
    // `step_count` steps.
    struct FadingBox {
        rect: IntRect,
        iteration_count: f64,
        step_count: Option<i32>,
    }

    const fn fading_forever(rect: IntRect) -> FadingBox {
        FadingBox {
            rect,
            iteration_count: RUNS_FOREVER,
            step_count: None,
        }
    }

    // A scene of a document that scrolls by up to 2000 px and holds `boxes`, with the plan of its layers where
    // `takes_plan` says so.
    fn scene_with_fading_boxes(boxes: &[FadingBox], takes_plan: bool) -> ContextScene {
        let mut tree = VisualContextTree::create_identity();
        let document = tree.append_spatial(
            SpatialData::Scroll(ScrollData {
                state_slot: NO_SCROLL_STATE_SLOT,
                owner_paintable: NodeSlotId::INVALID,
            }),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        assert_eq!(document, DOCUMENT_SCROLL_NODE);
        assert!(
            tree.set_compositor_scroll_table(CompositorScrollTable {
                nodes: vec![CompositorScrollNodeRecord {
                    scroll_node_index: document,
                    parent_scroll_node_index: VISUAL_VIEWPORT_NODE_INDEX,
                    scrollport_rect: VIEWPORT,
                    max_scroll_offset: FloatPoint { x: 0.0, y: 2000.0 },
                    is_viewport: true,
                    can_be_wheel_scrolled_vertically: true,
                    ..CompositorScrollNodeRecord::default()
                }]
                .into(),
                ..CompositorScrollTable::default()
            })
        );
        let document_context = ContextRef {
            spatial: document,
            ..ContextRef::default()
        };
        let mut builder = DisplayListBuilder::new();
        builder.append(&fill_of(IntRect::new(0, 0, 800, 2600)), &[], document_context);
        let keyframe = |offset: f64, opacity: f32| VisualAnimationKeyframe {
            offset,
            easing: Easing::default(),
            value: VisualAnimationValue::Opacity(opacity),
        };
        let mut animations = Vec::new();
        for fading_box in boxes {
            let effect = tree.append_effect(
                EffectNodeData::Effects(EffectsData {
                    isolation: false,
                    opacity: 1.0,
                    blend_mode: CompositingAndBlendingOperator::Normal,
                    filter: None,
                    backdrop_filter: None,
                }),
                EffectNodeIndex::NONE,
                document,
                ClipNodeIndex::NONE,
            );
            builder.append(
                &fill_of(fading_box.rect),
                &[],
                ContextRef {
                    effect,
                    ..document_context
                },
            );
            animations.push(VisualAnimation {
                target_kind: FfiVisualAnimationTargetKind::Opacity,
                node_indices: vec![effect.0],
                timing: AnimationEffectTiming {
                    iteration_duration: TimeValue::milliseconds(1000.0),
                    iteration_count: fading_box.iteration_count,
                    ..VisualAnimation::default().timing
                },
                easing: fading_box
                    .step_count
                    .map_or_else(Easing::default, |interval_count| Easing::Steps {
                        interval_count,
                        position: STEP_POSITION_JUMP_START,
                    }),
                keyframes: vec![keyframe(0.0, 1.0), keyframe(1.0, 0.0)],
                ..VisualAnimation::default()
            });
        }
        tree.set_visual_animations(animations);
        let tree = Arc::new(tree);
        let list = DisplayListStorage::recorded(&builder.finish(), tree.clone());
        let mut scene = scene_installing(list, tree);
        if takes_plan {
            let (list, wanted) = scene.wanted_layer_plan(VIEWPORT, &[]).unwrap();
            let plan = ContextScene::make_layer_plan(wanted);
            assert_eq!(plan.stack.why_list_is_one_layer, None);
            scene.hold_layer_plan(list, plan);
        }
        scene
    }

    fn view_through(scene: &mut ContextScene, visual_viewport: FloatMatrix4x4) {
        scene.set_async_visual_viewport_transform(TransformWithOrigin {
            matrix: visual_viewport,
            origin: FloatPoint::default(),
        });
    }

    fn needs_frame(scene: &ContextScene, document_scrolled_by: f32, viewport_size: IntSize, now_ns: i64) -> bool {
        let mut device_offsets = vec![FloatPoint::default(); 2];
        device_offsets[DOCUMENT_SCROLL_NODE.0 as usize] = FloatPoint {
            x: 0.0,
            y: -document_scrolled_by,
        };
        scene.visual_animations_need_frame(
            &ScrollStateSnapshot::from_device_offsets(device_offsets),
            viewport_size,
            MonotonicTime::from_nanoseconds(now_ns),
        )
    }

    #[test]
    fn every_active_animation_needs_frames_without_a_plan_made_for_the_viewport() {
        let box_below_screen = [fading_forever(BOX_BELOW_SCREEN)];
        assert!(needs_frame(
            &scene_with_fading_boxes(&box_below_screen, false),
            0.0,
            VIEWPORT_SIZE,
            0
        ));
        let scene = scene_with_fading_boxes(&box_below_screen, true);
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        let wider_viewport = IntSize {
            width: 1000,
            height: 600,
        };
        assert!(needs_frame(&scene, 0.0, wider_viewport, 0));
        let empty_viewport = IntSize { width: 0, height: 0 };
        assert!(!needs_frame(&scene, 0.0, empty_viewport, 0));
    }

    #[test]
    fn an_animation_below_the_viewport_needs_frames_once_scrolled_into_view() {
        let scene = scene_with_fading_boxes(&[fading_forever(BOX_BELOW_SCREEN)], true);
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        assert!(needs_frame(&scene, 1200.0, VIEWPORT_SIZE, 0));
    }

    #[test]
    fn a_zoomed_in_visual_viewport_needs_frames_only_for_animations_it_shows() {
        let mut scene = scene_with_fading_boxes(&[fading_forever(BOX_ON_SCREEN)], true);
        assert!(needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        // Zoomed in on the top left quarter of the layout viewport, away from the box.
        view_through(&mut scene, scale_matrix(2.0, 2.0, 1.0));
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
        // Panned to the bottom right quarter, which shows the box.
        let mut panned = scale_matrix(2.0, 2.0, 1.0);
        panned.elements[0][3] = -800.0;
        panned.elements[1][3] = -600.0;
        view_through(&mut scene, panned);
        assert!(needs_frame(&scene, 0.0, VIEWPORT_SIZE, 0));
    }

    #[test]
    fn a_finite_animation_needs_one_more_frame_after_it_ends() {
        let mut scene = scene_with_fading_boxes(
            &[
                FadingBox {
                    rect: BOX_ON_SCREEN,
                    iteration_count: 1.0,
                    step_count: None,
                },
                fading_forever(BOX_BELOW_SCREEN),
            ],
            true,
        );
        let (before_end_ns, past_end_ns) = (900_000_000, 1_100_000_000);
        let advance_to = |scene: &mut ContextScene, time_ns: i64| {
            scene.advance_visual_animations(MonotonicTime::from_nanoseconds(time_ns))
        };
        assert!(advance_to(&mut scene, before_end_ns).some_animation_is_active);
        // Sampled before it ended, the animation of the box on screen needs the frame that shows its end.
        assert!(needs_frame(&scene, 0.0, VIEWPORT_SIZE, past_end_ns));
        assert!(advance_to(&mut scene, past_end_ns).some_animation_is_active);
        // The animation below the viewport runs on, and needs no frame.
        assert!(!needs_frame(&scene, 0.0, VIEWPORT_SIZE, past_end_ns));
    }

    // The scene of a page with a box that a script moves down with a new tree every 10 ms, from where the page kept
    // moving it when the plan of the scene was made.
    struct SceneWithMovingBox {
        scene: ContextScene,
        tree: VisualContextTree,
        moving_box: SpatialNodeIndex,
        records: RecordedDisplayList,
        milliseconds: i64,
    }

    impl SceneWithMovingBox {
        fn new() -> Self {
            let mut tree = VisualContextTree::create_identity();
            let transform = TransformData {
                matrix: translation_matrix(0.0, 0.0, 0.0),
                origin: FloatPoint::default(),
                sorting_context_root_index: None,
                flattens_inherited_transform: false,
                role: TransformDataRole::CssTransform,
                synthetic_plane: false,
                establishes_sorting_context: false,
                bounds: FloatRect::default(),
            };
            let moving_box = tree.append_spatial(SpatialData::Transform(transform), VISUAL_VIEWPORT_NODE_INDEX);
            let mut builder = DisplayListBuilder::new();
            builder.append(&fill_of(VIEWPORT), &[], ContextRef::default());
            let context_of_box = ContextRef {
                spatial: moving_box,
                ..ContextRef::default()
            };
            builder.append(&fill_of(BOX_ON_SCREEN), &[], context_of_box);
            let records = builder.finish();
            let published = Arc::new(tree.clone());
            let mut scene = Self {
                scene: scene_installing(DisplayListStorage::recorded(&records, published.clone()), published),
                tree,
                moving_box,
                records,
                milliseconds: 0,
            };
            scene.move_box_to(1.0);
            scene.move_box_to(2.0);
            let nodes = scene.scene.changes_by_page.nodes_the_page_keeps_changing();
            assert_eq!(nodes.transforms, [moving_box]);
            scene.take_new_plan();
            scene
        }

        fn take_new_plan(&mut self) {
            let (list, wanted) = self.scene.wanted_layer_plan(VIEWPORT, &[]).unwrap();
            let plan = ContextScene::make_layer_plan(wanted);
            assert_eq!(plan.stack.why_list_is_one_layer, None);
            self.scene.hold_layer_plan(list, plan);
        }

        fn next_tree_with_box_at(&mut self, y: f32) -> (PreparedVisualContextTree, MonotonicTime) {
            self.milliseconds += 10;
            let SpatialData::Transform(transform) = &mut self.tree.spatial_nodes[self.moving_box.0 as usize].data
            else {
                unreachable!("the box has a transform")
            };
            transform.matrix = translation_matrix(0.0, y, 0.0);
            (
                PreparedVisualContextTree::new(Arc::new(self.tree.clone())),
                MonotonicTime::from_nanoseconds(self.milliseconds * 1_000_000),
            )
        }

        fn move_box_to(&mut self, y: f32) {
            let (tree, now) = self.next_tree_with_box_at(y);
            assert!(self.scene.replace_visual_context_tree(tree, ViewOfPage::default(), now));
        }

        // As a page does that records its boxes again and finds them as they were.
        fn move_box_with_new_list_to(&mut self, y: f32) {
            let (tree, now) = self.next_tree_with_box_at(y);
            let list = DisplayListStorage::recorded(&self.records, tree.published.clone());
            let epoch = tree.published.structural_epoch;
            let list = DisplayList::new(list, DISPLAY_LIST_ID, epoch, None, None, Default::default());
            self.scene.install(Rc::new(list), tree, ViewOfPage::default(), now);
        }

        fn plan_that_serves(&self) -> Option<LayerPlan> {
            let (list, wanted) = self.scene.wanted_layer_plan(VIEWPORT, &[]).unwrap();
            self.scene.reuse_layer_plan(&list, &wanted)
        }

        // Whether a frame takes `plan` from a worker that made it for the scene as it was.
        fn takes(&self, plan: &LayerPlan) -> bool {
            let (_, wanted) = self.scene.wanted_layer_plan(VIEWPORT, &[]).unwrap();
            wanted.is_served_by(plan)
        }

        // The number under which frames find what they worked out of the tree they raster the page with.
        fn number_of_tree_of_frames(&self) -> u64 {
            let raster_tree = self.scene.raster_tree.as_ref().unwrap();
            raster_tree.copy_without_animation_samples()
        }
    }

    #[test]
    fn a_plan_serves_a_scene_while_a_script_moves_a_box_within_the_leeway_of_the_plan() {
        let mut scene = SceneWithMovingBox::new();
        let plan = scene.plan_that_serves().unwrap();
        let number_of_tree = scene.number_of_tree_of_frames();
        for y in [3.0, 100.0, 257.0, -253.0, 2.0] {
            scene.move_box_to(y);
            assert!(Arc::ptr_eq(&scene.plan_that_serves().unwrap().stack, &plan.stack));
            assert!(scene.takes(&plan));
            assert_eq!(scene.number_of_tree_of_frames(), number_of_tree);
        }
        for y in [258.0, -254.0] {
            scene.move_box_to(y);
            assert!(scene.plan_that_serves().is_none());
            assert!(!scene.takes(&plan));
        }
        // The plan is one for where the script takes the box back to.
        scene.move_box_to(20.0);
        assert!(scene.plan_that_serves().is_some());
    }

    #[test]
    fn the_next_plan_is_due_a_few_steps_of_the_script_before_the_scene_needs_it() {
        let mut scene = SceneWithMovingBox::new();
        assert!(!scene.scene.next_layer_plan_is_due());
        // Slow steps leave time to make a plan from half of the leeway on.
        for (y, is_due) in [
            (120.0, true),
            (125.0, false),
            (129.0, false),
            (130.0, true),
            (2.0, false),
        ] {
            scene.move_box_to(y);
            assert_eq!(scene.scene.next_layer_plan_is_due(), is_due, "box moved to {y}");
        }
        // With steps of 60 pixels the fourth of them is the last that the plan holds for.
        for (y, is_due) in [(62.0, false), (122.0, true)] {
            scene.move_box_to(y);
            assert_eq!(scene.scene.next_layer_plan_is_due(), is_due, "box moved to {y}");
        }
        scene.take_new_plan();
        assert!(!scene.scene.next_layer_plan_is_due());
    }

    #[test]
    fn a_new_list_that_records_the_same_takes_the_plan_with_a_box_moved_since_it_was_made() {
        let mut scene = SceneWithMovingBox::new();
        let plan = scene.plan_that_serves().unwrap();
        scene.move_box_to(30.0);
        scene.move_box_with_new_list_to(40.0);
        let plan_of_new_list = scene.plan_that_serves().unwrap();
        assert!(!Arc::ptr_eq(&plan_of_new_list.stack, &plan.stack));
        assert_eq!(plan_of_new_list.stack, plan.stack);
        assert!(!Arc::ptr_eq(plan_of_new_list.inputs.list(), plan.inputs.list()));
        // How far the box goes on to move counts from where the plan was made for it.
        assert!(Arc::ptr_eq(plan_of_new_list.inputs.tree(), plan.inputs.tree()));
        let (list, _) = scene.scene.wanted_layer_plan(VIEWPORT, &[]).unwrap();
        scene.scene.hold_layer_plan(list, plan_of_new_list);
        scene.move_box_to(257.0);
        assert!(scene.plan_that_serves().is_some());
        scene.move_box_with_new_list_to(258.0);
        assert!(scene.plan_that_serves().is_none());
    }

    #[test]
    fn a_stepped_animation_takes_another_value_and_frames_another_tree_only_at_its_steps() {
        let mut scene = scene_with_fading_boxes(
            &[FadingBox {
                rect: BOX_ON_SCREEN,
                iteration_count: RUNS_FOREVER,
                step_count: Some(4),
            }],
            true,
        );
        let mut value_changed_and_tree_of_frame_at = |time_ms: i64| {
            let advance = scene.advance_visual_animations(MonotonicTime::from_nanoseconds(time_ms * 1_000_000));
            (
                advance.some_animation_took_another_value,
                scene.raster_of_frame(AffineTransform::identity()).visual_context_tree,
            )
        };
        let (_, tree_within_first_step) = value_changed_and_tree_of_frame_at(50);
        let (value_changed, tree) = value_changed_and_tree_of_frame_at(200);
        assert!(!value_changed);
        assert!(Arc::ptr_eq(&tree, &tree_within_first_step));
        let (value_changed, tree) = value_changed_and_tree_of_frame_at(300);
        assert!(value_changed);
        assert!(!Arc::ptr_eq(&tree, &tree_within_first_step));
    }
}
