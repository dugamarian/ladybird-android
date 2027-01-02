/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Presents whole frames of pages that the compositor scrolls and animates, with a raster host that paints into
//! memory. What each frame shows is compared with its display list replayed whole, and the tiles the frames rastered
//! are counted by layer and by why.

use super::frame_statistics::FrameWorkCounts;
use super::layer_overlay::{RasterCause, RasterCountsByCause};
use super::{
    ContextPresenting, FrameToPaint, LayerPlanRequest, PresentingEnvironment, RasterCachesOfContexts, replay_into,
};
use crate::backing_stores::StorePublication;
use crate::canvas_activity::CanvasActivity;
use crate::changes_by_page::ViewOfPage;
use crate::context_scene::{ContextScene, PreparedVisualContextTree};
use crate::frame_inputs::FrameInputs;
use crate::host::{FfiCompositorCoreHost, FfiOverlayLabel, Host, PendingFrame, WebContentClientId};
use crate::layer_plan::{LayerPlanForFrame, StackPreparationTask};
use crate::overlays::{CompositorLayersOverlayState, ContextOverlays, OverlayLabel, OverlayLabelShaper, UIOverlays};
use crate::page_for_testing::{
    CornersOfPath, Page, PageBuilder, color_of_part, set_clip_path, set_clip_rect, set_matrix, set_opacity,
};
use crate::raster_host::RasterHost;
use crate::raster_host::software_raster_for_testing::{
    RasterWork, bounds_of_pixels_differing_within, only_count_work, pixels_of, software_raster_host, take_work,
};
use crate::surfaces::painting_surface::{PaintingSurface, PixelRange};
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::{CanvasId, CompositorContextId, ContextRef, SpatialNodeIndex};
use libcompositing_rust::display_list::layers::{LayerStack, RasterSpaceAnchorKind};
use libcompositing_rust::display_list::replay::{NoCompositedContexts, ReplaySelection};
use libcompositing_rust::display_list::tile_keys::TileKeyChange;
use libcompositing_rust::display_list::tiles::SIZE_OF_TILE_SURFACE;
use libcompositing_rust::scrolling::{DisplayList, ScrollStateSnapshot, resolve_sticky_offsets};
use libcompositing_rust::visual_context::{TransformDataRole, VisualContextTree};
use libgfx_rust::{Color, FloatMatrix4x4, FloatPoint, IntRect, IntSize, scale_matrix, translation_matrix};
use libipc_rust::cpp_connection::RawAttachment;
use std::cell::RefCell;
use std::ffi::c_void;
use std::fmt::Write;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

mod blurred_groups;
mod random_pages;

const FRAME_INTERVAL: Duration = Duration::from_microseconds(8333);

unsafe extern "C" fn post_message(_: *mut c_void, _: u64, _: ak::Span<'_, u8>, _: ak::Span<'_, RawAttachment>) {}
unsafe extern "C" fn set_timer(_: *mut c_void, _: u64, _: i64) {}
unsafe extern "C" fn drop_timer(_: *mut c_void, _: u64) {}
unsafe extern "C" fn shape_overlay_label(
    _: *mut c_void,
    _: u64,
    _: bool,
    _: ak::Span<'_, u8>,
    _: f32,
    _: f64,
    _: ak::Span<'_, u8>,
    _: *mut c_void,
    _: unsafe extern "C" fn(*mut c_void, *const FfiOverlayLabel<'_>),
) {
}
unsafe extern "C" fn video_sinks_may_have_caught_up(_: *mut c_void) {}
unsafe extern "C" fn web_content_misbehaved(_: *mut c_void, _: u64, _: ak::Span<'_, u8>) {}

fn host_without_clients() -> Host {
    // SAFETY: The functions need no host, and none of them calls back into the core.
    unsafe {
        Host::new(FfiCompositorCoreHost {
            host: std::ptr::null_mut(),
            post_message_to_web_content: post_message,
            post_message_to_render_clock_of_web_content: post_message,
            post_message_to_presentation: post_message,
            set_timer,
            cancel_timer: drop_timer,
            destroy_timer: drop_timer,
            shape_overlay_label,
            video_sinks_may_have_caught_up,
            web_content_misbehaved,
        })
    }
}

struct ShaperWithoutFonts;

impl OverlayLabelShaper for ShaperWithoutFonts {
    fn shape_overlay_label(&self, _: Option<&str>, _: f32, _: f64, _: &str) -> Option<OverlayLabel> {
        None
    }
}

impl ContextPresenting {
    /// The list that the frame painted last drew, and what it drew the list with.
    pub(crate) fn list_painted_last(&self) -> Option<(Rc<DisplayList>, FrameInputs)> {
        let painted = self.painted_frame.as_ref()?;
        Some((painted.display_list.clone(), painted.frame_inputs.clone()))
    }

    /// What the frame painted last took, if the compositor layers overlay is on, which tells it.
    pub(crate) fn work_of_frame_painted_last(&self) -> Option<FrameWorkCounts> {
        let frame = self.layer_overlay.latest_frame()?;
        Some(frame.model.work_counts_of_frame)
    }
}

/// Whether the compositor layers overlay is on, which counts rasters and draws over the frames.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LayersOverlay {
    On,
    Off,
}

/// A context that presents frames of a page, with the work it takes the frames to do counted.
struct PresentedPage {
    raster: RasterHost,
    host: Host,
    raster_caches: RasterCachesOfContexts,
    published_tree: Arc<VisualContextTree>,
    scene: ContextScene,
    presenting: ContextPresenting,
    overlays: ContextOverlays,
    scroll_state: ScrollStateSnapshot,
    viewport_size: IntSize,
    now: MonotonicTime,
    /// How often a frame had to wait until the layers of the next stack were planned or their tiles keyed.
    waits_for_next_stack: u64,
    /// How many plans of layers the frames took, and the stack of the latest.
    plans_taken: u64,
    stack_of_latest_plan: Option<Arc<LayerStack>>,
    /// How long a worker planned layers and keyed tiles for the frames, and the event loop prepared them.
    time_of_worker: std::time::Duration,
    time_of_event_loop: std::time::Duration,
    frames: u64,
    latest_surface: Option<Rc<PaintingSurface>>,
}

impl PresentedPage {
    fn new(page: &Page, layers_overlay: LayersOverlay) -> Self {
        let now = MonotonicTime::from_nanoseconds(1_000_000_000);
        let mut scene = ContextScene::default();
        scene.install(
            page.list.clone(),
            PreparedVisualContextTree::new(page.tree.clone()),
            ViewOfPage::default(),
            now,
        );
        scene.set_scrollers_in_use(&page.tree.compositor_scroll_table().scrollers_a_wheel_can_scroll());
        let mut overlays = ContextOverlays::default();
        if layers_overlay == LayersOverlay::On {
            overlays.set_ui_overlays(
                UIOverlays {
                    compositor_layers: Some(CompositorLayersOverlayState::default()),
                    ..UIOverlays::default()
                },
                now,
            );
        }
        let mut presenting = ContextPresenting::new(true);
        presenting.set_viewport_size(page.viewport_size, 1.0, false);
        let mut presented_page = Self {
            raster: software_raster_host(),
            host: host_without_clients(),
            raster_caches: RasterCachesOfContexts::default(),
            published_tree: page.tree.clone(),
            scene,
            presenting,
            overlays,
            scroll_state: ScrollStateSnapshot::from_device_offsets(vec![
                FloatPoint::default();
                page.tree.spatial_nodes.len()
            ]),
            viewport_size: page.viewport_size,
            now,
            waits_for_next_stack: 0,
            plans_taken: 0,
            stack_of_latest_plan: None,
            time_of_worker: std::time::Duration::ZERO,
            time_of_event_loop: std::time::Duration::ZERO,
            frames: 0,
            latest_surface: None,
        };
        presented_page.scroll_to(page.document, 0);
        presented_page
    }

    fn environment<'a>(
        raster: &'a RasterHost,
        host: &'a Host,
        raster_caches: &'a RasterCachesOfContexts,
        now: MonotonicTime,
    ) -> PresentingEnvironment<'a> {
        PresentingEnvironment {
            context_id: CompositorContextId(1),
            web_content_client_id: WebContentClientId(1),
            remote_layer: None,
            raster,
            raster_caches_of_contexts: raster_caches,
            host,
            now,
            has_gpu: false,
            window_server_may_show_high_dynamic_range: false,
            nested_contexts: &NoCompositedContexts,
        }
    }

    fn scroll_to(&mut self, scroller: SpatialNodeIndex, offset: i32) {
        self.scroll_by_offsets(scroller, 0, offset);
    }

    fn scroll_by_offsets(&mut self, scroller: SpatialNodeIndex, x: i32, y: i32) {
        self.scroll_state.set_device_offset_for_index(
            scroller,
            FloatPoint {
                x: -x as f32,
                y: -y as f32,
            },
        );
        resolve_sticky_offsets(self.scene.current_visual_context_tree(), &mut self.scroll_state);
    }

    /// Has the page publish its tree with one node changed, as after a script moved or faded a box.
    fn change_tree(&mut self, change: impl FnOnce(&mut VisualContextTree)) {
        let mut tree = (*self.published_tree).clone();
        change(&mut tree);
        self.published_tree = Arc::new(tree);
        let tree = PreparedVisualContextTree::new(self.published_tree.clone());
        let view = ViewOfPage {
            viewport_size: self.viewport_size,
            scroll_offsets: self.scroll_state.device_offsets(),
        };
        let started_at = Instant::now();
        assert!(self.scene.replace_visual_context_tree(tree, view, self.now));
        resolve_sticky_offsets(self.scene.current_visual_context_tree(), &mut self.scroll_state);
        let tasks = RefCell::new(Vec::new());
        self.presenting.request_layer_plan(
            &mut self.scene,
            self.presenting.layer_plan_viewport(),
            self.scroll_state.device_offsets(),
            &|task| tasks.borrow_mut().push(task),
        );
        self.time_of_event_loop += started_at.elapsed();
        self.do_work_of_workers(tasks.into_inner());
    }

    /// Has the page publish a new list, as after a script changed what boxes draw, with the transforms the same boxes
    /// have in `page`, which is recorded with the same boxes as the page before.
    fn record_anew(&mut self, page: PageBuilder) {
        let mut tree = (*self.published_tree).clone();
        for (index, node) in page.tree.spatial_nodes.iter().enumerate() {
            if tree.spatial_nodes[index] != *node {
                assert!(tree.replace_spatial_node(SpatialNodeIndex(index as u32), node.clone()));
            }
        }
        self.published_tree = Arc::new(tree);
        self.publish_list_of(page);
    }

    /// Has the page publish the list of `page`, which has the same boxes, under its tree as it is.
    fn publish_list_of(&mut self, page: PageBuilder) {
        let list = page.list_recorded_under(self.published_tree.clone());
        let view = ViewOfPage {
            viewport_size: self.viewport_size,
            scroll_offsets: self.scroll_state.device_offsets(),
        };
        let started_at = Instant::now();
        let tree = PreparedVisualContextTree::new(self.published_tree.clone());
        self.scene.install(Rc::new(list), tree, view, self.now);
        let tasks = RefCell::new(Vec::new());
        self.presenting.request_layer_plan(
            &mut self.scene,
            self.presenting.layer_plan_viewport(),
            self.scroll_state.device_offsets(),
            &|task| tasks.borrow_mut().push(task),
        );
        self.time_of_event_loop += started_at.elapsed();
        self.do_work_of_workers(tasks.into_inner());
    }

    /// Does the work that workers are given for the next frame, which they are done with by then.
    fn do_work_of_workers(&mut self, tasks: Vec<StackPreparationTask>) {
        let started_at = Instant::now();
        for task in tasks {
            task();
        }
        self.time_of_worker += started_at.elapsed();
    }

    fn transform_box(&mut self, moved_box: ContextRef, matrix: FloatMatrix4x4) {
        self.change_tree(|tree| set_matrix(tree, moved_box, matrix));
    }

    fn move_box(&mut self, moved_box: ContextRef, by: FloatPoint) {
        self.transform_box(moved_box, translation_matrix(by.x, by.y, 0.0));
    }

    fn fade_group(&mut self, group: ContextRef, opacity: f32) {
        self.change_tree(|tree| set_opacity(tree, group, opacity));
    }

    /// Has a canvas show new content of the color, as after a script drew it.
    fn draw_canvas(&mut self, canvas: CanvasId, color: Color) {
        let surface = self
            .raster
            .create_surface(IntSize { width: 8, height: 8 }, None, false, PixelRange::Standard)
            .expect("a surface in memory");
        self.raster.clear(&surface, color);
        self.raster.canvas_surfaces().show(CLIENT, canvas, &surface);
    }

    fn frame_inputs(&mut self, layer_plan: LayerPlanForFrame) -> FrameInputs {
        let raster = self.scene.raster_of_frame(self.presenting.viewport_to_frame());
        FrameInputs {
            visual_context_tree: raster.visual_context_tree,
            tree_as_layers_are_planned: raster.tree_as_layers_are_planned,
            raster_to_frame: raster.raster_to_frame,
            layer_plan,
            raster_scale: raster.raster_scale,
            presented_scroll_state_snapshot: self.scroll_state.clone(),
            device_pixels_per_css_pixel: 1.0,
            scrollbars: Vec::new(),
            painted_at: self.now,
            overlays: Rc::new(
                self.overlays
                    .picture_of_frame(self.viewport_size, 1.0, &ShaperWithoutFonts),
            ),
        }
    }

    /// Presents a frame a refresh after the one before, as the display ticks. What a worker prepares for the frame is
    /// ready by the next refresh.
    fn present(&mut self) {
        self.now += FRAME_INTERVAL;
        // As the timer of the context does that waits for them to come to rest.
        self.scene.note_transforms_at_rest(self.now);
        self.scene.advance_visual_animations(self.now);
        let viewport_rect = IntRect::new(0, 0, self.viewport_size.width, self.viewport_size.height);
        loop {
            let started_at = Instant::now();
            let tasks = RefCell::new(Vec::new());
            let submit = |task| tasks.borrow_mut().push(task);
            let layer_plan = self
                .presenting
                .layer_plan_for_frame(
                    &mut self.scene,
                    self.presenting.layer_plan_viewport(),
                    self.scroll_state.device_offsets(),
                    LayerPlanRequest::Present(&submit),
                )
                .expect("the scene has a display list");
            if let Some(plan) = layer_plan.held()
                && !(self.stack_of_latest_plan.as_ref()).is_some_and(|stack| Arc::ptr_eq(stack, &plan.stack))
            {
                self.stack_of_latest_plan = Some(plan.stack.clone());
                self.plans_taken += 1;
            }
            let frame_inputs = self.frame_inputs(layer_plan);
            let env = Self::environment(&self.raster, &self.host, &self.raster_caches, self.now);
            self.presenting
                .resize_backing_stores_if_needed(&env, StorePublication::Unpublished, false, None);
            let prepared = self.presenting.prepare_frame(
                &env,
                PendingFrame::within(viewport_rect),
                self.scene.display_list().as_ref(),
                Some(frame_inputs),
                &submit,
            );
            let waits = prepared.is_none() && self.presenting.is_waiting_for_stack_preparation();
            self.time_of_event_loop += started_at.elapsed();
            self.do_work_of_workers(tasks.into_inner());
            self.presenting.queue_frame_for_ready_stack_preparation();
            self.presenting.take_pending_present_frame_if_unblocked();
            if waits {
                self.waits_for_next_stack += 1;
                self.now += FRAME_INTERVAL;
                continue;
            }
            self.frames += 1;
            if let Some(prepared) = prepared {
                self.presenting.did_submit_prepared_frame(viewport_rect);
                self.presenting
                    .did_finish_gpu_present(prepared.bitmap_id, self.viewport_size);
                self.latest_surface = prepared.rendered_surface;
            }
            return;
        }
    }

    /// Presents frames until one shows the list of the page: while its layers are planned, frames can show the list
    /// before it.
    fn present_until_page_shows(&mut self) {
        self.present();
        while !self.latest_frame_shows_list_of_page() {
            self.present();
        }
    }

    fn latest_frame_shows_list_of_page(&self) -> bool {
        let list_of_page = self.scene.display_list().as_ref();
        let painted = self.presenting.list_painted_last();
        painted.is_some_and(|(painted, _)| list_of_page.is_some_and(|list| Rc::ptr_eq(list, &painted)))
    }

    /// The list of the scene replayed whole into a surface of its own, without layers or tiles.
    fn list_replayed_whole(&mut self) -> Rc<PaintingSurface> {
        let frame_inputs = self.frame_inputs(LayerPlanForFrame::Pending);
        let env = Self::environment(&self.raster, &self.host, &self.raster_caches, self.now);
        let target = self
            .raster
            .create_surface(self.viewport_size, None, false, PixelRange::Standard)
            .expect("a surface in memory");
        let frame = FrameToPaint {
            display_list: self
                .scene
                .display_list()
                .as_ref()
                .expect("the scene has a display list"),
            frame_inputs: &frame_inputs,
            updates_layer_overlay: false,
        };
        self.raster.clear(&target, frame.surface_clear_color());
        replay_into(&env, &target, &frame, ReplaySelection::default());
        target
    }

    /// The bounds of the pixels that the latest frame shows otherwise than the list replayed whole does.
    fn difference_of_latest_frame_from_page(&mut self) -> IntRect {
        self.difference_of_latest_frame_from_page_within(IntRect::new(
            0,
            0,
            self.viewport_size.width,
            self.viewport_size.height,
        ))
    }

    fn difference_of_latest_frame_from_page_within(&mut self, rect: IntRect) -> IntRect {
        let latest_surface = self.latest_surface.clone().expect("a frame was presented");
        let expected = self.list_replayed_whole();
        bounds_of_pixels_differing_within(rect, pixels_of(&latest_surface), pixels_of(&expected))
    }

    fn assert_latest_frame_shows_page(&mut self, when: &str) {
        let differing = self.difference_of_latest_frame_from_page();
        assert!(
            differing.is_empty(),
            "the frame {when} differs from the page within {differing:?}"
        );
    }

    fn raster_counts(&self) -> RasterCountsByCause {
        self.presenting
            .layer_overlay
            .latest_frame()
            .map(|frame| frame.model.raster_counts_since_reset)
            .unwrap_or_default()
    }

    /// The lines of the layers of the latest frame that had tiles rastered, with how many and why.
    fn lines_of_layers_rastered(&self) -> Vec<String> {
        let Some(frame) = self.presenting.layer_overlay.latest_frame() else {
            return Vec::new();
        };
        frame
            .model
            .layers
            .iter()
            .filter(|layer| layer.raster_counts_since_reset.total() != 0)
            .map(|layer| {
                let key_changes: Vec<_> = layer
                    .key_changes_since_reset
                    .iter()
                    .map(|(change, tile_count)| format!("; {} x{tile_count}", change.text()))
                    .collect();
                format!(
                    "{}: {}{}",
                    layer.name,
                    layer.raster_counts_since_reset.text(),
                    key_changes.concat()
                )
            })
            .collect()
    }

    /// What changed the keys of the tiles rastered since the counts were zeroed.
    fn key_changes(&self) -> Vec<(TileKeyChange, u64)> {
        self.presenting
            .layer_overlay
            .latest_frame()
            .map(|frame| frame.model.key_changes_since_reset.clone())
            .unwrap_or_default()
    }

    fn reset_counts(&mut self) {
        let mut state = self
            .overlays
            .ui_overlays()
            .compositor_layers
            .clone()
            .expect("the overlay is on");
        state.raster_count_reset_generation += 1;
        self.overlays.set_ui_overlays(
            UIOverlays {
                compositor_layers: Some(state),
                ..UIOverlays::default()
            },
            self.now,
        );
        self.present();
        self.waits_for_next_stack = 0;
        self.plans_taken = 0;
        self.time_of_worker = std::time::Duration::ZERO;
        self.time_of_event_loop = std::time::Duration::ZERO;
        self.frames = 0;
        take_work();
    }
}

/// What a page does before each of its frames. The number of the frame starts at zero.
type ChangeOfFrame = Box<dyn FnMut(&mut PresentedPage, i32)>;

struct Scenario {
    name: &'static str,
    page: Page,
    frame_count: i32,
    change_before_frame: ChangeOfFrame,
}

/// The offset at a frame of a page that scrolls down by a step a frame, and back up again from `largest`.
fn offset_down_and_up(frame: i32, step: i32, largest: i32) -> i32 {
    let distance = (frame * step) % (2 * largest);
    distance.min(2 * largest - distance)
}

fn long_page(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 6 * viewport_size.height);
    let document = page.document;
    for picture in 0..60 {
        let rect = IntRect::new(
            (picture % 3) * viewport_size.width / 3 + 10,
            picture * viewport_size.height / 10 + 10,
            viewport_size.width / 4,
            viewport_size.height / 6,
        );
        page.fill_rounded(rect, 12, color_of_part(500 + picture), document);
    }
    Scenario {
        name: "long page",
        page: page.finish(),
        frame_count: 2 * 5 * viewport_size.height / step,
        change_before_frame: Box::new(move |presented, frame| {
            presented.scroll_to(
                document.spatial,
                offset_down_and_up(frame, step, 5 * viewport_size.height),
            );
        }),
    }
}

fn page_nobody_touches(viewport_size: IntSize) -> Scenario {
    Scenario {
        name: "page nobody touches",
        page: page_with_controls_stuck_in_clipped_section(viewport_size),
        frame_count: 20,
        change_before_frame: Box::new(|_, _| {}),
    }
}

/// The controls of a gallery: frosted pills in a box that sticks to the bottom of the viewport within a section that
/// clips what overflows it, where the box comes to rest at the section's end.
fn page_with_controls_stuck_in_clipped_section(viewport_size: IntSize) -> Page {
    let mut page = PageBuilder::new(viewport_size, 4 * viewport_size.height);
    let width = viewport_size.width;
    let section = IntRect::new(0, viewport_size.height, width, 2 * viewport_size.height);
    let in_section = page.clipped(page.document, section, 0);
    page.fill(section, Color::from_rgb(29, 29, 31), in_section);
    for part in 0..section.height / 60 {
        let rect = IntRect::new(width / 4, section.y + 20 + part * 60, width / 2, 30);
        page.fill(rect, color_of_part(1000 + part), in_section);
    }
    let controls = IntRect::new(0, section.bottom() - 80, width, 80);
    let stuck = page.stuck_to_bottom(in_section, controls, 0.0, section);
    for pill in 0..4 {
        let rect = IntRect::new(20 + pill * (width / 4), controls.y + 20, width / 5, 40);
        page.frosted_pill(stuck, rect, 6.0);
    }
    page.finish()
}

fn controls_stuck_in_clipped_section(viewport_size: IntSize, step: i32) -> Scenario {
    let page = page_with_controls_stuck_in_clipped_section(viewport_size);
    let document = page.document;
    Scenario {
        name: "controls stuck in a clipped section",
        page,
        frame_count: 2 * 3 * viewport_size.height / step,
        change_before_frame: Box::new(move |presented, frame| {
            presented.scroll_to(document, offset_down_and_up(frame, step, 3 * viewport_size.height));
        }),
    }
}

/// A stage that sticks to the top of the viewport while a tall section passes, and in it a caption and the controls of a
/// gallery that stick to the bottom of the viewport while the stage comes in and goes.
fn controls_stuck_in_stuck_stage(viewport_size: IntSize, step: i32) -> Scenario {
    let (width, height) = (viewport_size.width, viewport_size.height);
    let mut page = PageBuilder::new(viewport_size, 5 * height);
    let document = page.document;
    let section = IntRect::new(0, height, width, 3 * height);
    page.fill(section, Color::from_rgb(29, 29, 31), document);
    let stage = IntRect::new(0, section.y, width, height);
    let stuck_stage = page.stuck_to_top(document, stage, 0.0, section);
    page.fill(stage, Color::from_rgb(40, 40, 60), stuck_stage);
    for part in 0..stage.height / 60 {
        let rect = IntRect::new(width / 4, stage.y + 20 + part * 60, width / 2, 30);
        page.fill(rect, color_of_part(1400 + part), stuck_stage);
    }
    let caption = IntRect::new(width / 8, stage.y + stage.height / 2, width / 2, stage.height / 8);
    let stuck_caption = page.stuck_to_bottom(stuck_stage, caption, 100.0, stage);
    add_stripes(&mut page, caption, 1500, stuck_caption);
    let controls = IntRect::new(0, stage.bottom() - 80, width, 80);
    let stuck_controls = page.stuck_to_bottom(stuck_stage, controls, 0.0, stage);
    for pill in 0..4 {
        let rect = IntRect::new(20 + pill * (width / 4), controls.y + 20, width / 5, 40);
        page.frosted_pill(stuck_controls, rect, 6.0);
    }
    Scenario {
        name: "controls stuck in a stuck stage",
        page: page.finish(),
        frame_count: 2 * 4 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            presented.scroll_to(document.spatial, offset_down_and_up(frame, step, 4 * height));
        }),
    }
}

/// A section with rounded corners that clips a box stuck in it, which holds a scroller of frosted pills past the most
/// scrollers that get raster spaces.
fn pills_in_scroller_without_space(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 4 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    for index in 0..8 {
        let scrollport = IntRect::new(10, 10 + 40 * index, 60, 30);
        let clipped = page.clipped(document, scrollport, 0);
        let scroller = page.scroller(clipped, scrollport, FloatPoint { x: 0.0, y: 300.0 });
        page.fill(scrollport, color_of_part(700 + index), scroller);
    }
    let section = IntRect::new(10, height, width - 20, 2 * height);
    let in_section = page.clipped(document, section, 30);
    page.fill(section, Color::from_rgb(29, 29, 31), in_section);
    for part in 0..section.height / 60 {
        let rect = IntRect::new(width / 4, section.y + 20 + part * 60, width / 2, 30);
        page.fill(rect, color_of_part(1000 + part), in_section);
    }
    let bar = IntRect::new(section.x, section.bottom() - 100, section.width, 100);
    let stuck = page.stuck_to_bottom(in_section, bar, 0.0, section);
    let clipped = page.clipped(stuck, bar.inflated_edges(-10, -15, -10, -15), 12);
    let pills = page.scroller(clipped, bar, FloatPoint { x: 200.0, y: 0.0 });
    for pill in 0..6 {
        page.frosted_pill(pills, IntRect::new(bar.x + 20 + pill * 90, bar.y + 30, 70, 40), 6.0);
    }
    Scenario {
        name: "pills in a scroller without a space",
        page: page.finish(),
        frame_count: 2 * 3 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            presented.scroll_to(document.spatial, offset_down_and_up(frame, step, 3 * height));
            presented.scroll_by_offsets(pills.spatial, offset_down_and_up(frame, 7, 200), 0);
        }),
    }
}

/// Cards with frosted pills in a gallery that scrolls sideways, in a page that scrolls down.
fn gallery_of_cards_with_pills(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 3 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let scrollport = IntRect::new(0, height / 2, width, height / 2);
    let clipped = page.clipped(document, scrollport, 0);
    let largest_offset = 4 * width;
    let gallery = page.scroller(
        clipped,
        scrollport,
        FloatPoint {
            x: largest_offset as f32,
            y: 0.0,
        },
    );
    for card in 0..7 {
        let rect = IntRect::new(
            20 + card * width * 5 / 7,
            scrollport.y + 20,
            width * 9 / 14,
            height / 2 - 40,
        );
        let in_card = page.clipped(gallery, rect, 20);
        page.fill(rect, color_of_part(2000 + card), in_card);
        for part in 0..6 {
            let stripe = IntRect::new(rect.x + part * rect.width / 6, rect.y, rect.width / 12, rect.height);
            page.fill(stripe, color_of_part(2100 + 10 * card + part), in_card);
        }
        page.frosted_pill(
            gallery,
            IntRect::new(rect.right() - 70, rect.bottom() - 60, 40, 40),
            5.0,
        );
    }
    Scenario {
        name: "gallery of cards with pills",
        page: page.finish(),
        frame_count: 2 * largest_offset / step + 2 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let frames_of_gallery = 2 * largest_offset / step;
            if frame < frames_of_gallery {
                presented.scroll_by_offsets(gallery.spatial, offset_down_and_up(frame, step, largest_offset), 0);
            } else {
                presented.scroll_to(
                    document.spatial,
                    offset_down_and_up(frame - frames_of_gallery, step, height),
                );
            }
        }),
    }
}

/// A bar that sticks to the top of the viewport, or is fixed there, and frosts the page that scrolls below it.
fn frosted_bar(viewport_size: IntSize, step: i32, is_fixed: bool) -> Scenario {
    let page_height = 4 * viewport_size.height;
    let mut page = PageBuilder::new(viewport_size, page_height);
    let document = page.document;
    let bar_rect = IntRect::new(0, if is_fixed { 0 } else { 60 }, viewport_size.width, 56);
    let in_bar = if is_fixed {
        page.viewport
    } else {
        page.stuck_to_top(
            document,
            bar_rect,
            0.0,
            IntRect::new(0, 0, viewport_size.width, page_height),
        )
    };
    let glass = page.frosted(in_bar, bar_rect, 0, 9.0);
    page.fill(bar_rect, Color::from_rgba(250, 250, 252, 180), glass);
    page.fill(
        IntRect::new(20, bar_rect.y + 20, 60, 16),
        Color::from_rgb(20, 20, 20),
        in_bar,
    );
    Scenario {
        name: if is_fixed {
            "fixed frosted bar"
        } else {
            "sticky frosted bar"
        },
        page: page.finish(),
        frame_count: 2 * 3 * viewport_size.height / step,
        change_before_frame: Box::new(move |presented, frame| {
            presented.scroll_to(
                document.spatial,
                offset_down_and_up(frame, step, 3 * viewport_size.height),
            );
        }),
    }
}

/// A panel within `bounds` with stripes, frosted pills and a frosted box that draws far more than the label in it,
/// whose transform the page says will change.
fn add_panel_with_pills(page: &mut PageBuilder, bounds: IntRect) -> ContextRef {
    let panel = page.box_to_move(page.document, bounds);
    for part in 0..10 {
        let stripe = IntRect::new(
            bounds.x,
            bounds.y + part * bounds.height / 10,
            bounds.width,
            bounds.height / 20,
        );
        page.fill(stripe, color_of_part(3000 + part), panel);
    }
    for pill in 0..3 {
        let rect = IntRect::new(
            bounds.x + 10 + pill * bounds.width / 3,
            bounds.y + bounds.height / 3,
            bounds.width / 4,
            44,
        );
        page.frosted_pill(panel, rect, 5.0);
    }
    let box_past_panel = IntRect::new(bounds.x - 20, bounds.bottom() - 30, bounds.width / 2, 50);
    let glass = page.frosted(panel, box_past_panel, 8, 5.0);
    let label = IntRect::new(box_past_panel.x + 30, box_past_panel.y + 20, 20, 10);
    page.fill(label, Color::from_rgb(20, 20, 20), glass);
    panel
}

/// A panel that a script moves at each frame, whose transform the page says will change, with frosted pills in it.
fn panel_with_pills_moved_by_script(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 3 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let bounds = IntRect::new(width / 8, height / 2, width * 3 / 4, height);
    let panel = add_panel_with_pills(&mut page, bounds);
    Scenario {
        name: "panel with pills moved by script",
        page: page.finish(),
        frame_count: 2 * 2 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, 2 * height);
            presented.scroll_to(document.spatial, offset);
            let by = FloatPoint {
                x: 0.0,
                y: (offset / 3) as f32,
            };
            presented.move_box(panel, by);
        }),
    }
}

/// How far a panel is from its place at a frame that moves it back and forth in a page at rest.
fn move_of_panel_in_page_at_rest(frame: i32) -> FloatPoint {
    FloatPoint {
        x: offset_down_and_up(frame, 6, 40) as f32,
        y: offset_down_and_up(frame, 10, 150) as f32,
    }
}

/// A panel with frosted pills that a script moves at each frame while nothing scrolls, so that frames repaint only what
/// the panel and what its pills read leave and reach. A card of the page is above the panel, and below some of what the
/// pills read.
fn panel_with_pills_moved_in_page_at_rest(viewport_size: IntSize) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 2 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let bounds = IntRect::new(width / 6, height / 4, width / 2, height / 3);
    let panel = add_panel_with_pills(&mut page, bounds);
    page.fill(
        IntRect::new(width / 2, height / 2, width / 3, height / 5),
        color_of_part(3100),
        document,
    );
    Scenario {
        name: "panel with pills moved in a page at rest",
        page: page.finish(),
        frame_count: 60,
        change_before_frame: Box::new(move |presented, frame| {
            presented.move_box(panel, move_of_panel_in_page_at_rest(frame));
        }),
    }
}

/// A panel with frosted pills that the compositor animates by itself while nothing scrolls, by whole pixels.
fn panel_with_pills_animated_in_page_at_rest(viewport_size: IntSize) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 2 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let bounds = IntRect::new(width / 6, height / 4, width / 2, height / 3);
    let panel = add_panel_with_pills(&mut page, bounds);
    page.fill(
        IntRect::new(width / 2, height / 2, width / 3, height / 5),
        color_of_part(3100),
        document,
    );
    page.animate_down_in_steps(panel, 160.0, 16);
    Scenario {
        name: "panel with pills animated in a page at rest",
        page: page.finish(),
        frame_count: 70,
        change_before_frame: Box::new(|_, _| {}),
    }
}

/// Stripes from the top to the bottom of a box.
fn add_stripes(page: &mut PageBuilder, bounds: IntRect, first_part: i32, context: ContextRef) {
    for part in 0..6 {
        let stripe = IntRect::new(
            bounds.x,
            bounds.y + part * bounds.height / 6,
            bounds.width - part * bounds.width / 12,
            bounds.height / 8,
        );
        page.fill(stripe, color_of_part(first_part + part), context);
    }
}

/// Two cards that a script moves against the scroll at each frame, as a parallax does, without the page saying that it
/// will. One of them is in a box that stays where it is, though the page says that its transform will change.
fn cards_moved_by_script_without_a_word(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 3 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let bounds = IntRect::new(width / 10, height / 2, width / 3, height / 2);
    let card = page.box_to_move_without_a_word(document, bounds);
    add_stripes(&mut page, bounds, 5000, card);
    let bounds_of_wrapper = IntRect::new(width / 2, height / 3, width / 2, height);
    let wrapper = page.box_to_move(document, bounds_of_wrapper);
    page.fill(bounds_of_wrapper, color_of_part(5100), wrapper);
    let bounds_in_wrapper = IntRect::new(width / 2 + 20, height / 2, width / 3, height / 3);
    let card_in_wrapper = page.box_to_move_without_a_word(wrapper, bounds_in_wrapper);
    add_stripes(&mut page, bounds_in_wrapper, 5200, card_in_wrapper);
    page.fill(
        IntRect::new(width / 4, height * 3 / 4, width / 2, height / 10),
        color_of_part(5300),
        document,
    );
    Scenario {
        name: "cards moved by script without a word",
        page: page.finish(),
        frame_count: 2 * 2 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, 2 * height);
            presented.scroll_to(document.spatial, offset);
            let by = |part: i32| FloatPoint {
                x: 0.0,
                y: (offset / part) as f32,
            };
            presented.move_box(card, by(3));
            presented.move_box(card_in_wrapper, by(4));
        }),
    }
}

/// A list of cards, more than get layers, whose transforms the page all says will change, and the last of which a script
/// moves at each frame.
fn last_of_many_cards_moved_by_script(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 2 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let cards: Vec<ContextRef> = (0..40)
        .map(|index| {
            let bounds = IntRect::new(
                10 + index % 4 * width / 4,
                10 + index / 4 * height / 6,
                width / 5,
                height / 7,
            );
            let card = page.box_to_move(document, bounds);
            add_stripes(&mut page, bounds, 6000 + 10 * index, card);
            card
        })
        .collect();
    let last_card = cards[cards.len() - 1];
    Scenario {
        name: "last of many cards moved by script",
        page: page.finish(),
        frame_count: 2 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, height);
            presented.scroll_to(document.spatial, offset);
            let by = FloatPoint {
                x: -(offset / 6) as f32,
                y: -(offset / 3) as f32,
            };
            presented.move_box(last_card, by);
        }),
    }
}

/// A section that a script fades in, leaves as it is, and fades out as the page scrolls. The page says that it will, so
/// that the section is a group at full opacity too.
fn section_revealed_by_script(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 3 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let section = page.group(document, 1.0);
    add_stripes(
        &mut page,
        IntRect::new(0, height / 2, width, height * 3 / 2),
        4500,
        section,
    );
    Scenario {
        name: "section revealed by script",
        page: page.finish(),
        frame_count: 2 * 2 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, 2 * height);
            presented.scroll_to(document.spatial, offset);
            presented.fade_group(
                section,
                (3.0 * offset as f32 / (2 * height) as f32 - 0.5).clamp(0.0, 1.0),
            );
        }),
    }
}

/// A section that a script fades as the page scrolls.
fn section_faded_by_script(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 3 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let bounds = IntRect::new(0, height / 2, width, height);
    let group = page.group(document, 0.5);
    for part in 0..10 {
        let stripe = IntRect::new(bounds.x, bounds.y + part * height / 10, bounds.width, height / 15);
        page.fill(stripe, color_of_part(4000 + part), group);
    }
    Scenario {
        name: "section faded by script",
        page: page.finish(),
        frame_count: 2 * 2 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, 2 * height);
            presented.scroll_to(document.spatial, offset);
            presented.fade_group(group, 0.1 + 0.8 * offset as f32 / (2 * height) as f32);
        }),
    }
}

/// Sections down a page, each with a text that is transparent until a script fades it in as the section comes into view,
/// without the page saying that it will. It stays a little transparent, as a page has no effect left at an opacity of 1.
fn texts_revealed_by_script_without_a_word(viewport_size: IntSize, step: i32) -> Scenario {
    const SECTION_COUNT: i32 = 5;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let mut page = PageBuilder::new(viewport_size, SECTION_COUNT * height);
    let document = page.document;
    let mut texts = Vec::new();
    for section in 0..SECTION_COUNT {
        let top = section * height;
        add_stripes(
            &mut page,
            IntRect::new(0, top, width, height),
            6500 + 10 * section,
            document,
        );
        let text = page.group(document, 0.0);
        let bounds = IntRect::new(width / 8, top + height / 4, width * 3 / 4, height / 2);
        add_stripes(&mut page, bounds, 6700 + 10 * section, text);
        texts.push((bounds.y, text));
        // What the page paints after the text and over it.
        let badge = IntRect::new(width / 2, top + height / 3, width / 3, height / 8);
        page.fill_rounded(badge, 8, color_of_part(6900 + section), document);
    }
    let largest_offset = (SECTION_COUNT - 1) * height;
    Scenario {
        name: "texts revealed by script without a word",
        page: page.finish(),
        frame_count: 2 * largest_offset / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, largest_offset);
            presented.scroll_to(document.spatial, offset);
            presented.change_tree(|tree| {
                for &(top, text) in &texts {
                    let part_of_way_up = 2.0 * (offset + height - top) as f32 / height as f32 - 0.5;
                    set_opacity(tree, text, part_of_way_up.clamp(0.0, 0.98));
                }
            });
        }),
    }
}

/// A stage that sticks while the page scrolls past it, whose slides lie on top of each other and fade into one another
/// with the scroll, below a title and controls that stay.
fn slides_cross_faded_in_stuck_stage(viewport_size: IntSize, step: i32) -> Scenario {
    const SLIDE_COUNT: i32 = 5;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let container = IntRect::new(0, height / 2, width, (SLIDE_COUNT + 1) * height);
    let mut page = PageBuilder::new(viewport_size, container.bottom() + height);
    let document = page.document;
    add_stripes(&mut page, IntRect::new(0, 0, width, height / 2), 7500, document);
    let bounds_of_stage = IntRect::new(0, container.y, width, height);
    let stage = page.stuck_to_top(document, bounds_of_stage, 0.0, container);
    page.fill(bounds_of_stage, Color::from_rgb(245, 245, 247), stage);
    let slides: Vec<ContextRef> = (0..SLIDE_COUNT)
        .map(|slide| {
            let group = page.group(stage, if slide == 0 { 1.0 } else { 0.0 });
            let bounds = IntRect::new(
                width / 20,
                bounds_of_stage.y + height / 8,
                width * 9 / 10,
                height * 3 / 4,
            );
            add_stripes(&mut page, bounds, 7600 + 10 * slide, group);
            group
        })
        .collect();
    let title = IntRect::new(width / 6, bounds_of_stage.y + height / 6, width / 2, height / 16);
    page.fill(title, color_of_part(7700), stage);
    let controls = IntRect::new(width / 4, bounds_of_stage.y + height * 3 / 4, width / 2, height / 20);
    page.fill_rounded(controls, 8, color_of_part(7701), stage);
    add_stripes(
        &mut page,
        IntRect::new(0, container.bottom(), width, height),
        7800,
        document,
    );
    let largest_offset = container.bottom();
    Scenario {
        name: "slides cross-faded in a stuck stage",
        page: page.finish(),
        frame_count: 2 * largest_offset / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, largest_offset);
            presented.scroll_to(document.spatial, offset);
            let slide_at_offset = ((offset - container.y) as f32 / height as f32).clamp(0.0, (SLIDE_COUNT - 1) as f32);
            presented.change_tree(|tree| {
                for (slide, &group) in slides.iter().enumerate() {
                    // Each slide shows alone for a while.
                    let distance = (slide_at_offset - slide as f32).abs();
                    set_opacity(tree, group, (1.5 - 2.0 * distance).clamp(0.0, 1.0));
                }
            });
        }),
    }
}

/// Sections down a page, each with frosted pills that a script fades in as the section comes into view.
fn pills_faded_in_by_script(viewport_size: IntSize, step: i32) -> Scenario {
    const SECTION_COUNT: i32 = 4;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let mut page = PageBuilder::new(viewport_size, SECTION_COUNT * height);
    let document = page.document;
    let mut pills = Vec::new();
    for section in 0..SECTION_COUNT {
        let top = section * height;
        let bounds = IntRect::new(0, top + height / 4, width, height / 2);
        add_stripes(&mut page, bounds, 6000 + 10 * section, document);
        for pill in 0..3 {
            let rect = IntRect::new(10 + pill * width / 3, top + height * 2 / 5, width / 4, 44);
            pills.push((rect.y, page.frosted_pill(document, rect, 5.0)));
        }
    }
    let largest_offset = (SECTION_COUNT - 1) * height;
    Scenario {
        name: "pills faded in by script",
        page: page.finish(),
        frame_count: 2 * largest_offset / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, largest_offset);
            presented.scroll_to(document.spatial, offset);
            presented.change_tree(|tree| {
                for &(top, pill) in &pills {
                    let part_of_way_up = (offset + height - top) as f32 / height as f32;
                    set_opacity(tree, pill, part_of_way_up.clamp(0.1, 1.0));
                }
            });
        }),
    }
}

/// A page of many cards, each clipped to rounded corners, with a group and boxes of its own, and among them a section
/// that a script fades and a card that it moves with the scroll.
fn many_cards_around_section_faded_by_script(viewport_size: IntSize, step: i32) -> Scenario {
    const CARD_COUNT: i32 = 400;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let page_height = 10 * height;
    let mut page = PageBuilder::new(viewport_size, page_height);
    let document = page.document;
    let height_of_card = page_height / (CARD_COUNT / 4);
    let add_cards = |page: &mut PageBuilder, cards: std::ops::Range<i32>| {
        for card in cards {
            let bounds = IntRect::new(
                card % 4 * width / 4 + 4,
                card / 4 * height_of_card + 4,
                width / 4 - 8,
                height_of_card - 8,
            );
            let clipped = page.clipped(document, bounds, 8);
            let boxed = page.box_with_transform(clipped, bounds, TransformDataRole::CssTransform);
            page.fill(bounds, color_of_part(9000 + card), clipped);
            for part in 0..8 {
                let y = bounds.y + 8 + part * bounds.height / 9;
                let context = if part % 2 == 0 { clipped } else { boxed };
                let line = IntRect::new(bounds.x + 8, y, bounds.width - 16, bounds.height / 18);
                page.fill(line, color_of_part(10_000 + part), context);
            }
        }
    };
    add_cards(&mut page, 0..CARD_COUNT / 2);
    let section = page.group(document, 0.9);
    let bounds = IntRect::new(width / 8, height / 2, width * 3 / 4, height);
    add_stripes(&mut page, bounds, 9900, section);
    let bounds_of_moved_card = IntRect::new(width / 8, 2 * height, width / 4, height / 4);
    let moved_card = page.box_to_move(document, bounds_of_moved_card);
    add_stripes(&mut page, bounds_of_moved_card, 9950, moved_card);
    add_cards(&mut page, CARD_COUNT / 2..CARD_COUNT);
    Scenario {
        name: "many cards around a section faded by script",
        page: page.finish(),
        frame_count: 2 * 2 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, 2 * height);
            presented.scroll_to(document.spatial, offset);
            presented.fade_group(section, 0.2 + 0.7 * (frame % 90) as f32 / 90.0);
            presented.move_box(
                moved_card,
                FloatPoint {
                    x: 0.0,
                    y: (offset / 3) as f32,
                },
            );
        }),
    }
}

/// Boxes down a page that the compositor fades out and back in by itself, each with texts above and below it.
fn boxes_faded_by_the_compositor(viewport_size: IntSize, step: i32) -> Scenario {
    let (width, height) = (viewport_size.width, viewport_size.height);
    let mut page = PageBuilder::new(viewport_size, 4 * height);
    let document = page.document;
    for part in 0..8 {
        let bounds = IntRect::new(width / 8, part * height / 2 + height / 8, width / 3, height / 6);
        let group = page.group(document, 1.0);
        add_stripes(&mut page, bounds, 6200 + 10 * part, group);
        page.animate_opacity(group);
        let text = IntRect::new(width / 2, bounds.y + height / 12, width / 3, height / 24);
        page.fill(text, color_of_part(6300 + part), document);
    }
    Scenario {
        name: "boxes faded by the compositor",
        page: page.finish(),
        frame_count: 2 * 3 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            presented.scroll_to(document.spatial, offset_down_and_up(frame, step, 3 * height));
        }),
    }
}

/// A stage that a script moves against the scroll, and in it cards that it moves at rates of their own, as pages do
/// whose parts lie at different depths.
fn cards_moved_in_stage_moved_by_script(viewport_size: IntSize, step: i32) -> Scenario {
    let (width, height) = (viewport_size.width, viewport_size.height);
    let mut page = PageBuilder::new(viewport_size, 4 * height);
    let document = page.document;
    let bounds_of_stage = IntRect::new(0, height / 2, width, 2 * height);
    let stage = page.box_to_move_without_a_word(document, bounds_of_stage);
    page.fill(bounds_of_stage, color_of_part(6400), stage);
    let cards: Vec<ContextRef> = (0..3)
        .map(|card| {
            let bounds = IntRect::new(
                width / 20 + card * width * 3 / 10,
                bounds_of_stage.y + height / 6 + card * height / 3,
                width / 4,
                height / 3,
            );
            let moved = page.box_to_move_without_a_word(stage, bounds);
            add_stripes(&mut page, bounds, 6410 + 10 * card, moved);
            moved
        })
        .collect();
    let caption = IntRect::new(width / 10, bounds_of_stage.y + height * 3 / 2, width / 2, height / 10);
    page.fill(caption, color_of_part(6450), stage);
    Scenario {
        name: "cards moved in a stage moved by script",
        page: page.finish(),
        frame_count: 2 * 3 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, 3 * height);
            presented.scroll_to(document.spatial, offset);
            presented.change_tree(|tree| {
                set_matrix(tree, stage, translation_matrix(0.0, (offset / 4) as f32, 0.0));
                for (card, &moved) in cards.iter().enumerate() {
                    let by = -(offset / (8 + 4 * card as i32));
                    set_matrix(tree, moved, translation_matrix(0.0, by as f32, 0.0));
                }
            });
        }),
    }
}

/// A page that is read a stretch at a time: it scrolls for a while and then rests for longer than what a script moves
/// takes to come to rest. A script moves a card and grows a picture as far as the page has scrolled, by parts of a
/// pixel as well, and changes nothing while the page rests.
fn boxes_moved_by_script_between_rests(viewport_size: IntSize, step: i32) -> Scenario {
    const FRAMES_OF_STRETCH: i32 = 30;
    const FRAMES_OF_REST: i32 = 90;
    const STRETCH_COUNT: i32 = 10;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let largest_offset = STRETCH_COUNT * FRAMES_OF_STRETCH * step;
    let mut page = PageBuilder::new(viewport_size, largest_offset + height);
    let document = page.document;
    let bounds_of_picture = IntRect::new(width / 10, height / 3, width * 4 / 5, height / 2);
    let picture = page.box_to_move_without_a_word(document, bounds_of_picture);
    add_stripes(&mut page, bounds_of_picture, 6500, picture);
    let bounds_of_card = IntRect::new(width / 5, height, width / 2, height / 3);
    let card = page.box_to_move_without_a_word(document, bounds_of_card);
    add_stripes(&mut page, bounds_of_card, 6510, card);
    Scenario {
        name: "boxes moved by script between rests",
        page: page.finish(),
        frame_count: STRETCH_COUNT * (FRAMES_OF_STRETCH + FRAMES_OF_REST),
        change_before_frame: Box::new(move |presented, frame| {
            let stretch = frame / (FRAMES_OF_STRETCH + FRAMES_OF_REST);
            let frame_of_stretch = frame % (FRAMES_OF_STRETCH + FRAMES_OF_REST);
            if frame_of_stretch >= FRAMES_OF_STRETCH {
                return;
            }
            let offset = (stretch * FRAMES_OF_STRETCH + frame_of_stretch + 1) * step;
            presented.scroll_to(document.spatial, offset);
            presented.change_tree(|tree| {
                let moved = translation_matrix(0.0, offset as f32 * 0.31, 0.0);
                set_matrix(tree, card, moved);
                let scale = 1.0 + 0.2 * offset as f32 / largest_offset as f32;
                let corner = bounds_of_picture.to_float();
                let grown = translation_matrix(0.0, offset as f32 * 0.9, 0.0)
                    .multiplied(translation_matrix(corner.x, corner.y, 0.0))
                    .multiplied(scale_matrix(scale, scale, 1.0))
                    .multiplied(translation_matrix(-corner.x, -corner.y, 0.0));
                set_matrix(tree, picture, grown);
            });
        }),
    }
}

/// A long page whose script moves every picture by a part of how far the page is scrolled past it, wherever it is, as
/// scripts do that give a page depth: more pictures at a time than get layers, and few of them in view.
fn pictures_moved_by_script_all_down_the_page(viewport_size: IntSize, step: i32) -> Scenario {
    let (width, height) = (viewport_size.width, viewport_size.height);
    let largest_offset = 9 * height;
    let mut page = PageBuilder::new(viewport_size, largest_offset + height);
    let document = page.document;
    let pictures: Vec<(ContextRef, i32)> = (0..40)
        .map(|index| {
            let bounds = IntRect::new(
                width / 20 + index % 3 * width * 3 / 10,
                height / 10 + index * height / 4,
                width / 4,
                height / 6,
            );
            let picture = page.box_to_move_without_a_word(document, bounds);
            add_stripes(&mut page, bounds, 8000 + 10 * index, picture);
            (picture, bounds.y)
        })
        .collect();
    Scenario {
        name: "pictures moved by script all down the page",
        page: page.finish(),
        frame_count: 2 * largest_offset / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, largest_offset);
            presented.scroll_to(document.spatial, offset);
            presented.change_tree(|tree| {
                for (index, &(picture, y)) in pictures.iter().enumerate() {
                    let by = (offset - y) / (5 + index as i32 % 3);
                    set_matrix(tree, picture, translation_matrix(0.0, by as f32, 0.0));
                }
            });
        }),
    }
}

/// A section that a script widens to the edges of the viewport as the page scrolls to it: with each step it changes the
/// path that the section is clipped to.
fn section_widened_by_script(viewport_size: IntSize, step: i32) -> Scenario {
    let mut page = PageBuilder::new(viewport_size, 3 * viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let bounds = IntRect::new(0, height * 3 / 4, width, height * 2 / 3);
    let inset_at = move |offset: i32| (1.0 - offset as f32 / height as f32).max(0.0) * width as f32 / 8.0;
    let rect_shown_at = move |offset: i32| bounds.to_float().inflated(-2.0 * inset_at(offset), 0.0);
    let section = page.clipped_to_path(document, rect_shown_at(0), inset_at(0), CornersOfPath::Rounded);
    add_stripes(&mut page, bounds, 9000, section);
    Scenario {
        name: "section widened by script",
        page: page.finish(),
        frame_count: 2 * 2 * height / step,
        change_before_frame: Box::new(move |presented, frame| {
            let offset = offset_down_and_up(frame, step, 2 * height);
            presented.scroll_to(document.spatial, offset);
            presented.change_tree(|tree| {
                set_clip_path(
                    tree,
                    section,
                    rect_shown_at(offset),
                    inset_at(offset),
                    CornersOfPath::Rounded,
                );
            });
        }),
    }
}

/// Texts as large as most of the viewport and all over each other, each of which a script moves and colors otherwise at
/// each frame.
fn page_of_texts_a_script_colors_and_moves(viewport_size: IntSize, count: i32, frame: i32) -> PageBuilder {
    let mut page = PageBuilder::new(viewport_size, viewport_size.height);
    let document = page.document;
    let (width, height) = (viewport_size.width, viewport_size.height);
    let stage = page.clipped(document, IntRect::new(0, 0, width, height), 0);
    let bounds = IntRect::new(width / 10, height / 20, width * 4 / 5, height * 9 / 10);
    for text in 0..count {
        let moved_box = page.box_to_move_without_a_word(stage, bounds);
        let angle = frame as f32 / 60.0;
        let distance = (height / 8 * text) as f32 / count as f32;
        set_matrix(
            &mut page.tree,
            moved_box,
            translation_matrix((angle.sin() * distance).floor(), (angle.cos() * distance).floor(), 0.0),
        );
        for word in 0..12 {
            let rect = IntRect::new(
                bounds.x + (word % 3) * bounds.width / 3 + 20,
                bounds.y + (word / 3) * bounds.height / 4 + bounds.height / 10,
                bounds.width / 4,
                bounds.height / 40,
            );
            page.fill(rect, color_of_part(9000 + frame * 100 + text), moved_box);
        }
    }
    page
}

fn texts_colored_and_moved_by_script(viewport_size: IntSize, count: i32) -> Scenario {
    Scenario {
        name: match count {
            1 => "1 text colored and moved by script",
            4 => "4 texts colored and moved by script",
            16 => "16 texts colored and moved by script",
            _ => "many texts colored and moved by script",
        },
        page: page_of_texts_a_script_colors_and_moves(viewport_size, count, 0).finish(),
        frame_count: 60,
        change_before_frame: Box::new(move |presented, frame| {
            presented.record_anew(page_of_texts_a_script_colors_and_moves(viewport_size, count, frame));
        }),
    }
}

const CLIENT: WebContentClientId = WebContentClientId(1);

/// A product that a script turns in a WebGL canvas for a while whenever the page scrolls, and leaves as it is in
/// between. Pictures lie below and above the canvas, which boxes with transforms hold, one within another.
fn canvas_turned_in_bursts(viewport_size: IntSize, step: i32) -> Scenario {
    const FRAMES_OF_BURST: i32 = 60;
    const FRAMES_BETWEEN_BURSTS: i32 = 240;
    let IntSize { width, height } = viewport_size;
    let mut page = PageBuilder::new(viewport_size, 3 * height);
    let document = page.document;
    let stage = IntRect::new(0, height / 2, width, height * 3 / 5);
    page.fill_rounded(
        stage.inflated(-width / 20, -width / 20),
        12,
        color_of_part(8000),
        document,
    );
    let viewer = page.box_to_move_without_a_word(document, IntRect::new(width / 2, stage.y, width, stage.height));
    let holder = page.box_to_move_without_a_word(viewer, IntRect::new(width / 2, stage.y, width, stage.height));
    let canvas = CanvasId(1);
    page.draw_canvas(IntRect::new(width / 2, stage.y, width, stage.height), canvas, holder);
    set_matrix(
        &mut page.tree,
        viewer,
        translation_matrix(-width as f32 / 2.0, 0.0, 0.0),
    );
    for picture in 0..3 {
        let top = stage.y + picture * stage.height / 3 + height / 40;
        let bounds = IntRect::new(width / 10, top, width / 3, height / 20);
        page.fill_rounded(bounds, 8, color_of_part(8010 + picture), document);
    }
    let mut activity = CanvasActivity::default();
    activity.webgl_canvas_was_created(CLIENT, canvas);
    Scenario {
        name: "canvas turned in bursts",
        page: page.finish(),
        frame_count: 4 * (FRAMES_OF_BURST + FRAMES_BETWEEN_BURSTS),
        change_before_frame: Box::new(move |presented, frame| {
            let frame_of_burst = frame % (FRAMES_OF_BURST + FRAMES_BETWEEN_BURSTS);
            presented.scroll_to(document.spatial, offset_down_and_up(frame, step / 20 + 1, height / 3));
            activity.take_canvases_that_came_to_rest(presented.now);
            if frame_of_burst < FRAMES_OF_BURST {
                presented.draw_canvas(canvas, color_of_part(8100 + frame));
                activity.canvas_changed(CLIENT, canvas, presented.now);
            }
            presented
                .scene
                .set_still_canvases(activity.still_canvases_among(CLIENT, &[canvas.0]));
        }),
    }
}

fn scenarios(viewport_size: IntSize, step: i32) -> Vec<Scenario> {
    vec![
        page_nobody_touches(viewport_size),
        long_page(viewport_size, step),
        controls_stuck_in_clipped_section(viewport_size, step),
        controls_stuck_in_stuck_stage(viewport_size, step),
        pills_in_scroller_without_space(viewport_size, step),
        gallery_of_cards_with_pills(viewport_size, step),
        frosted_bar(viewport_size, step, false),
        frosted_bar(viewport_size, step, true),
        panel_with_pills_moved_by_script(viewport_size, step),
        panel_with_pills_moved_in_page_at_rest(viewport_size),
        panel_with_pills_animated_in_page_at_rest(viewport_size),
        section_faded_by_script(viewport_size, step),
        section_revealed_by_script(viewport_size, step),
        pills_faded_in_by_script(viewport_size, step),
        texts_revealed_by_script_without_a_word(viewport_size, step),
        slides_cross_faded_in_stuck_stage(viewport_size, step),
        cards_moved_by_script_without_a_word(viewport_size, step),
        last_of_many_cards_moved_by_script(viewport_size, step),
        many_cards_around_section_faded_by_script(viewport_size, step),
        boxes_faded_by_the_compositor(viewport_size, step),
        cards_moved_in_stage_moved_by_script(viewport_size, step),
        boxes_moved_by_script_between_rests(viewport_size, step),
        pictures_moved_by_script_all_down_the_page(viewport_size, step),
        section_widened_by_script(viewport_size, step),
        canvas_turned_in_bursts(viewport_size, step),
        texts_colored_and_moved_by_script(viewport_size, 1),
        texts_colored_and_moved_by_script(viewport_size, 4),
        texts_colored_and_moved_by_script(viewport_size, 16),
        texts_colored_and_moved_by_script(viewport_size, 40),
    ]
}

const SMALL_VIEWPORT: IntSize = IntSize {
    width: 300,
    height: 600,
};

fn assert_frames_show_page(mut scenario: Scenario) {
    let mut presented = PresentedPage::new(&scenario.page, LayersOverlay::Off);
    for frame in 0..scenario.frame_count {
        (scenario.change_before_frame)(&mut presented, frame);
        presented.present();
        presented.assert_latest_frame_shows_page(&format!("{frame} of the {}", scenario.name));
    }
}

#[test]
fn frames_of_a_long_page_show_its_list() {
    assert_frames_show_page(long_page(SMALL_VIEWPORT, 170));
}

#[test]
fn frames_with_controls_stuck_in_a_clipped_section_show_their_list() {
    assert_frames_show_page(controls_stuck_in_clipped_section(SMALL_VIEWPORT, 110));
}

#[test]
fn frames_with_controls_stuck_in_a_stuck_stage_show_their_list() {
    assert_frames_show_page(controls_stuck_in_stuck_stage(SMALL_VIEWPORT, 70));
}

#[test]
fn frames_with_pills_in_a_scroller_without_a_space_show_their_list() {
    assert_frames_show_page(pills_in_scroller_without_space(SMALL_VIEWPORT, 110));
}

#[test]
fn frames_with_a_gallery_of_cards_with_pills_show_their_list() {
    assert_frames_show_page(gallery_of_cards_with_pills(SMALL_VIEWPORT, 90));
}

#[test]
fn frames_with_a_sticky_frosted_bar_show_their_list() {
    assert_frames_show_page(frosted_bar(SMALL_VIEWPORT, 130, false));
}

#[test]
fn frames_with_a_fixed_frosted_bar_show_their_list() {
    assert_frames_show_page(frosted_bar(SMALL_VIEWPORT, 130, true));
}

#[test]
fn frames_with_a_panel_with_pills_moved_by_script_show_their_list() {
    assert_frames_show_page(panel_with_pills_moved_by_script(SMALL_VIEWPORT, 90));
}

#[test]
fn frames_with_a_panel_with_pills_moved_in_a_page_at_rest_show_their_list() {
    assert_frames_show_page(panel_with_pills_moved_in_page_at_rest(SMALL_VIEWPORT));
}

#[test]
fn frames_with_a_panel_with_pills_animated_in_a_page_at_rest_show_their_list() {
    assert_frames_show_page(panel_with_pills_animated_in_page_at_rest(SMALL_VIEWPORT));
}

#[test]
fn frames_with_a_section_faded_by_script_show_their_list() {
    assert_frames_show_page(section_faded_by_script(SMALL_VIEWPORT, 90));
}

#[test]
fn frames_with_a_section_revealed_by_script_show_their_list() {
    assert_frames_show_page(section_revealed_by_script(SMALL_VIEWPORT, 70));
}

#[test]
fn frames_with_pills_faded_in_by_script_show_their_list() {
    assert_frames_show_page(pills_faded_in_by_script(SMALL_VIEWPORT, 70));
}

#[test]
fn frames_with_texts_revealed_by_script_without_a_word_show_their_list() {
    assert_frames_show_page(texts_revealed_by_script_without_a_word(SMALL_VIEWPORT, 130));
}

#[test]
fn frames_with_slides_cross_faded_in_a_stuck_stage_show_their_list() {
    assert_frames_show_page(slides_cross_faded_in_stuck_stage(SMALL_VIEWPORT, 170));
}

#[test]
fn frames_with_cards_moved_by_script_without_a_word_show_their_list() {
    assert_frames_show_page(cards_moved_by_script_without_a_word(SMALL_VIEWPORT, 70));
}

#[test]
fn frames_with_boxes_faded_by_the_compositor_show_their_list() {
    assert_frames_show_page(boxes_faded_by_the_compositor(SMALL_VIEWPORT, 23));
}

#[test]
fn frames_with_cards_moved_in_a_stage_moved_by_script_show_their_list() {
    assert_frames_show_page(cards_moved_in_stage_moved_by_script(SMALL_VIEWPORT, 23));
}

#[test]
fn frames_with_the_last_of_many_cards_moved_by_script_show_their_list() {
    assert_frames_show_page(last_of_many_cards_moved_by_script(SMALL_VIEWPORT, 30));
}

#[test]
fn frames_with_pictures_moved_by_script_all_down_the_page_show_their_list() {
    assert_frames_show_page(pictures_moved_by_script_all_down_the_page(SMALL_VIEWPORT, 70));
}

#[test]
fn frames_with_a_section_widened_by_script_show_their_list() {
    assert_frames_show_page(section_widened_by_script(SMALL_VIEWPORT, 23));
}

#[test]
fn frames_with_a_canvas_turned_in_bursts_show_their_list() {
    assert_frames_show_page(canvas_turned_in_bursts(SMALL_VIEWPORT, 40));
}

#[test]
fn a_canvas_turned_in_bursts_has_no_tiles_around_it_rastered_anew() {
    let mut scenario = canvas_turned_in_bursts(SMALL_VIEWPORT, 40);
    let mut presented = PresentedPage::new(&scenario.page, LayersOverlay::On);
    presented.present();
    for frame in 0..scenario.frame_count {
        (scenario.change_before_frame)(&mut presented, frame);
        presented.present();
    }
    assert!(
        presented.key_changes().is_empty(),
        "{:?}",
        presented.lines_of_layers_rastered()
    );
}

#[test]
fn pages_scrolled_down_and_up_again_and_again_take_no_more_memory() {
    only_count_work();
    let bytes_of_tile_surface = 4 * SIZE_OF_TILE_SURFACE.width as u64 * SIZE_OF_TILE_SURFACE.height as u64;
    for mut scenario in scenarios(SMALL_VIEWPORT, 20) {
        let mut presented = PresentedPage::new(&scenario.page, LayersOverlay::Off);
        let mut memory_after_round = |round: u32| {
            for frame in 0..scenario.frame_count {
                (scenario.change_before_frame)(&mut presented, frame);
                presented.present();
                // Spare tiles and spare surfaces, each with as many pixels as the tiles held or a few more, those
                // included that take a surface once what they show comes to rest.
                let tiles = &presented.presenting.layers.tiles;
                let memory = tiles.memory();
                let bytes_of_tiles_to_come = tiles.count_of_tiles_only_in_latest_frame() as u64 * bytes_of_tile_surface;
                assert!(
                    memory.kept_for_later
                        <= 2 * (memory.held_by_layers + bytes_of_tiles_to_come) + 6 * bytes_of_tile_surface,
                    "frame {frame} in round {round} of the {} keeps {memory:?}",
                    scenario.name
                );
            }
            let tiles = &presented.presenting.layers.tiles;
            let tiles_to_come = tiles.count_of_tiles_only_in_latest_frame() as u64;
            (tiles.memory(), tiles_to_come * bytes_of_tile_surface)
        };
        let (after_first_round, _) = memory_after_round(1);
        for round in 2..=4 {
            let (memory, bytes_of_tiles_to_come) = memory_after_round(round);
            assert!(
                memory.held_by_layers <= after_first_round.held_by_layers
                    && memory.kept_for_later
                        <= after_first_round
                            .kept_for_later
                            .max(2 * bytes_of_tiles_to_come + 6 * bytes_of_tile_surface),
                "round {round} of the {} leaves {memory:?} rather than {after_first_round:?}",
                scenario.name
            );
        }
    }
}

/// Presents `count` frames, each after `change` with its number, and answers the numbers of those that waited until the
/// layers of the next stack were planned or their tiles keyed. Each frame shows the page.
fn frames_that_waited_of(
    presented: &mut PresentedPage,
    count: i32,
    mut change: impl FnMut(&mut PresentedPage, i32),
) -> Vec<i32> {
    let mut frames_that_waited = Vec::new();
    for frame in 0..count {
        let waits = presented.waits_for_next_stack;
        change(presented, frame);
        presented.present();
        if presented.waits_for_next_stack != waits {
            frames_that_waited.push(frame);
        }
        presented.assert_latest_frame_shows_page(&format!("{frame}"));
    }
    frames_that_waited
}

/// The number of the first frame before which the compositor knows what a script changes with each step.
const FRAMES_UNTIL_CHANGES_ARE_KNOWN: i32 = 4;

// No plan of layers reads how opaque a group is that is neither transparent nor opaque, so once a section that a script
// fades with each step of a scroll has layers of its own, frames wait for no other plan.
#[test]
fn frames_with_a_section_faded_by_script_wait_for_no_plan() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1800);
    let document = page.document;
    let section = page.group(document, 0.5);
    add_stripes(&mut page, IntRect::new(0, 300, 300, 600), 7100, section);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    let frames_that_waited = frames_that_waited_of(&mut presented, 30, |presented, frame| {
        presented.scroll_to(document.spatial, 20 * frame);
        presented.fade_group(section, 0.1 + 0.02 * frame as f32);
    });
    assert!(
        frames_that_waited
            .iter()
            .all(|&frame| frame < FRAMES_UNTIL_CHANGES_ARE_KNOWN),
        "frames waited: {frames_that_waited:?}"
    );

    // A transparent section has no layers, and an opaque one is no group.
    for opacity in [1.0, 0.5, 0.0, 0.5] {
        presented.fade_group(section, opacity);
        presented.present();
        presented.assert_latest_frame_shows_page(&format!("with the section at opacity {opacity}"));
    }
}

/// A page of a card that a script moves, below one box that the page paints after it and in the way of another.
fn page_with_card_to_move() -> (Page, ContextRef) {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 2400);
    let document = page.document;
    let bounds = IntRect::new(40, 100, 160, 200);
    let card = page.box_to_move_without_a_word(document, bounds);
    add_stripes(&mut page, bounds, 7200, card);
    for (part, y) in [250, 900].into_iter().enumerate() {
        let rect = IntRect::new(100, y, 150, 60);
        page.fill(rect, color_of_part(7300 + part as i32), document);
    }
    (page.finish(), card)
}

fn down_by(distance: i32) -> FloatPoint {
    FloatPoint {
        x: 0.0,
        y: distance as f32,
    }
}

// A plan of layers holds while a script moves a box around where the plan was made for it, and the plan after it is made
// before a frame needs it.
#[test]
fn frames_with_a_card_moved_by_script_wait_for_no_plan() {
    const FRAME_COUNT: i32 = 60;
    let (page, card) = page_with_card_to_move();
    for step in [1, 7, 20, 60] {
        let mut presented = PresentedPage::new(&page, LayersOverlay::Off);
        let frames_that_waited = frames_that_waited_of(&mut presented, FRAME_COUNT, |presented, frame| {
            presented.scroll_to(page.document, (step * frame).min(1700));
            presented.move_box(card, down_by(step * frame));
        });
        assert!(
            frames_that_waited
                .iter()
                .all(|&frame| frame < FRAMES_UNTIL_CHANGES_ARE_KNOWN),
            "frames waited at {step} pixels a frame: {frames_that_waited:?}"
        );
        // One plan before the compositor knows what the script moves, and one for each hundred pixels and some after.
        let most_plans = 2 + FRAMES_UNTIL_CHANGES_ARE_KNOWN + FRAME_COUNT * step / 100;
        assert!(
            presented.plans_taken <= most_plans as u64,
            "{} plans at {step} pixels a frame",
            presented.plans_taken
        );
    }
}

// A plan of layers holds while a script opens a clip around where the plan was made for it, and the plan after it is made
// before a frame needs it. The tiles of the layers it plans are keyed meanwhile too, though the frame that shows them has
// the clip open farther. A clip that closes needs no other plan at all.
#[test]
fn frames_with_a_clip_changed_by_script_wait_for_no_plan() {
    const FRAME_COUNT: i32 = 60;
    for clips_to_path in [false, true] {
        for step in [-7, 1, 7, 20] {
            let mut page = PageBuilder::new(SMALL_VIEWPORT, 2400);
            let document = page.document;
            let bounds = IntRect::new(20, 100, 260, 2200);
            let height_at = |frame: i32| if step < 0 { 900 } else { 100 } + step * frame;
            let rect_at = |frame: i32| IntRect::new(bounds.x, bounds.y, bounds.width, height_at(frame));
            let section = if clips_to_path {
                page.clipped_to_path(document, rect_at(0).to_float(), 12.0, CornersOfPath::Rounded)
            } else {
                page.clipped(document, rect_at(0), 12)
            };
            add_stripes(&mut page, bounds, 7800, section);
            for (part, y) in [300, 700, 1300].into_iter().enumerate() {
                let rect = IntRect::new(100, y, 150, 60);
                page.fill(rect, color_of_part(7900 + part as i32), document);
            }
            let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
            let frames_that_waited = frames_that_waited_of(&mut presented, FRAME_COUNT, |presented, frame| {
                presented.scroll_to(document.spatial, (step.abs() * frame).min(1700));
                presented.change_tree(|tree| {
                    if clips_to_path {
                        set_clip_path(tree, section, rect_at(frame).to_float(), 12.0, CornersOfPath::Rounded);
                    } else {
                        set_clip_rect(tree, section, rect_at(frame), 12);
                    }
                });
            });
            let steps = format!("steps of {step} pixels, a path: {clips_to_path}");
            assert!(
                frames_that_waited
                    .iter()
                    .all(|&frame| frame < FRAMES_UNTIL_CHANGES_ARE_KNOWN),
                "frames waited at {steps}: {frames_that_waited:?}"
            );
            let most_plans = 2 + FRAMES_UNTIL_CHANGES_ARE_KNOWN + FRAME_COUNT * step.max(0) / 100;
            assert!(
                presented.plans_taken <= most_plans as u64,
                "{} plans at {steps}",
                presented.plans_taken
            );
        }
    }
}

// A script that takes a card far away at once, to where the page paints a box over it, after the compositor had the next
// plan made for where the card was before.
#[test]
fn a_plan_made_for_a_card_that_has_moved_on_too_far_is_not_taken() {
    let (page, card) = page_with_card_to_move();
    let mut presented = PresentedPage::new(&page, LayersOverlay::Off);
    presented.scroll_to(page.document, 500);
    let mut distance = 0;
    while presented.presenting.pending_stack.plan.is_none() || distance < 100 {
        presented.present();
        distance += 10;
        presented.move_box(card, down_by(distance));
        assert!(distance < 1000, "the next plan is never asked for");
    }
    presented.move_box(card, down_by(distance + 700));
    let waits_before = presented.waits_for_next_stack;
    presented.present();
    presented.assert_latest_frame_shows_page("after the card moved far");
    // The frame makes a plan itself, and waits for the keys of its tiles alone.
    assert_eq!(presented.waits_for_next_stack - waits_before, 1);
}

// A script that shows a section and hides it again before a frame shows it: the plan for the page as it was before is
// one for the tree that the page publishes then too.
#[test]
fn a_page_that_a_script_changes_back_is_not_planned_for_every_frame() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1800);
    let document = page.document;
    let section = page.group(document, 0.0);
    add_stripes(&mut page, IntRect::new(0, 300, 300, 600), 7400, section);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    presented.present();
    presented.fade_group(section, 1.0);
    presented.fade_group(section, 0.0);
    presented.present();
    let plans_taken = presented.plans_taken;
    let frames_that_waited = frames_that_waited_of(&mut presented, 10, |presented, frame| {
        presented.scroll_to(document.spatial, 20 * frame);
    });
    assert_eq!(frames_that_waited, []);
    assert_eq!(presented.plans_taken, plans_taken);
}

// The scene tells by its own plan which trees frames show with the same tiles, while the stack on screen can be that of
// the plan before, as when the tiles of the next stack are still being keyed. A stack that draws the opacity of a group
// in its tiles goes on for no tree of another opacity, and one of a plan that does not hold any more for none at all.
#[test]
fn a_stack_goes_on_only_for_trees_that_its_own_plan_shows_with_the_same_tiles() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1800);
    let document = page.document;
    let section = page.group(document, 0.5);
    add_stripes(&mut page, IntRect::new(0, 300, 300, 600), 7500, section);
    let bounds = IntRect::new(40, 100, 160, 200);
    let card = page.box_to_move_without_a_word(document, bounds);
    add_stripes(&mut page, bounds, 7600, card);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    for step in 0..4 {
        presented.move_box(card, down_by(step));
        presented.present();
    }
    let why_stack_does_not_go_on_for = |presented: &mut PresentedPage, opacity: f32, distance: i32| {
        let mut tree = (*presented.published_tree).clone();
        set_opacity(&mut tree, section, opacity);
        set_matrix(&mut tree, card, translation_matrix(0.0, distance as f32, 0.0));
        let tree = Arc::new(tree);
        let frame_inputs = presented.frame_inputs(LayerPlanForFrame::Pending);
        tree.show_with_the_tiles_of(&frame_inputs.visual_context_tree);
        let frame_inputs = FrameInputs {
            visual_context_tree: tree.clone(),
            tree_as_layers_are_planned: tree,
            ..frame_inputs
        };
        let viewport_rect = IntRect::new(0, 0, SMALL_VIEWPORT.width, SMALL_VIEWPORT.height);
        let live_frame =
            presented
                .presenting
                .live_frame_for(presented.now, PendingFrame::within(viewport_rect), &frame_inputs);
        live_frame.err()
    };
    assert_eq!(why_stack_does_not_go_on_for(&mut presented, 0.5, 3), None);
    assert_eq!(why_stack_does_not_go_on_for(&mut presented, 0.5, 200), None);
    assert_eq!(why_stack_does_not_go_on_for(&mut presented, 0.6, 3), Some("tree"));
    assert_eq!(
        why_stack_does_not_go_on_for(&mut presented, 0.5, 400),
        Some("tree-of-plan")
    );
}

// A card that a script scales and moves with the scroll and leaves between two pixels, at a scale that no raster of a
// moving card has: once it is at rest, a frame shows it pixel for pixel as a raster of the page does, and so does every
// frame that moves it on by whole pixels, from the same tiles.
#[test]
fn a_card_that_a_script_leaves_between_two_pixels_is_shown_as_its_list_has_it() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1800);
    let document = page.document;
    let bounds = IntRect::new(20, 100, 180, 240);
    let card = page.box_to_move_without_a_word(document, bounds);
    add_stripes(&mut page, bounds, 7000, card);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    let present_with_card_at = |presented: &mut PresentedPage, scroll_offset: i32, y: f32| -> RasterWork {
        presented.scroll_to(document.spatial, scroll_offset);
        let matrix = translation_matrix(5.3, y, 0.0).multiplied(scale_matrix(1.23, 1.23, 1.0));
        presented.transform_box(card, matrix);
        take_work();
        presented.present();
        take_work()
    };
    for step in 0..8 {
        present_with_card_at(&mut presented, 10 * step, 3.7 * step as f32);
    }
    // On its way, the card is shown from a raster at another scale.
    assert!(!presented.difference_of_latest_frame_from_page().is_empty());
    for _ in 0..70 {
        presented.present();
    }
    presented.assert_latest_frame_shows_page("with the card at rest");

    for step in 1..8 {
        let work = present_with_card_at(&mut presented, 70 + 10 * step, 3.7 * 7.0 + 5.0 * step as f32);
        assert_eq!(work.pixels_filled, 0, "{step} steps later");
        assert_ne!(work.pixels_drawn_from_surfaces, 0);
        presented.assert_latest_frame_shows_page(&format!("{step} steps later"));
    }
}

// A panel larger than a tile, whose tiles hold a surface where it shows something and are a color where it does not. They
// meet without a line between them wherever a script moves the panel.
#[test]
fn a_panel_moved_by_a_fraction_of_a_pixel_shows_no_lines_between_its_tiles() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1200);
    let document = page.document;
    let bounds = IntRect::new(-20, 60, 1100, 1000);
    let panel = page.box_to_move(document, bounds);
    let color = color_of_part(7100);
    page.fill(bounds, color, panel);
    page.fill(IntRect::new(60, 100, 50, 20), color_of_part(7101), panel);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    let distances = [0.0, 0.3, 0.5, 1.7, 2.25];
    for distance in distances {
        presented.move_box(panel, FloatPoint { x: 0.0, y: distance });
        presented.present();
    }
    for distance in distances {
        presented.move_box(
            panel,
            FloatPoint {
                x: distance,
                y: distance,
            },
        );
        presented.present();
        let surface = presented.latest_surface.clone().expect("a frame was presented");
        let pixels_down_panel: Vec<_> = (70..SMALL_VIEWPORT.height)
            .map(|y| pixels_of(&surface).pixel_at(200, y))
            .collect();
        let differing = pixels_down_panel.iter().filter(|pixel| **pixel != pixels_down_panel[0]);
        assert_eq!(differing.count(), 0, "with the panel moved by {distance}");
    }
}

#[test]
fn a_section_that_only_fades_is_composited_without_a_surface_of_its_own() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1800);
    let document = page.document;
    let section = page.group(document, 0.5);
    add_stripes(&mut page, IntRect::new(0, 200, 300, 900), 7200, section);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    let mut present_faded = |frame: i32| {
        presented.scroll_to(document.spatial, 5 * frame);
        presented.fade_group(section, 0.2 + 0.05 * frame as f32);
        take_work();
        presented.present();
        let work = take_work();
        presented.assert_latest_frame_shows_page(&format!("{frame} of the section"));
        work
    };
    for frame in 0..4 {
        present_faded(frame);
    }
    for frame in 4..12 {
        let work = present_faded(frame);
        assert_eq!((work.layers_opened, work.pixels_filled), (0, 0), "in frame {frame}");
    }
}

// A page fades in most of what it shows at an opacity of zero first. With layers of its own from the first step on, a
// text is rastered once, and the tiles around it are not rastered at all.
#[test]
fn a_text_that_a_script_reveals_is_all_that_is_rastered_for_it() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1200);
    let document = page.document;
    add_stripes(&mut page, IntRect::new(0, 0, 300, 1200), 7210, document);
    let text = page.group(document, 0.0);
    add_stripes(&mut page, IntRect::new(50, 60, 200, 100), 7220, text);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    presented.present();
    let mut surfaces_made_by_step = Vec::new();
    let mut steps_that_filled_pixels = Vec::new();
    for step in 0..6 {
        presented.fade_group(text, 0.15 * (step + 1) as f32);
        take_work();
        presented.present();
        let work = take_work();
        surfaces_made_by_step.push(work.surfaces_made);
        if work.pixels_filled != 0 {
            steps_that_filled_pixels.push(step);
        }
        presented.assert_latest_frame_shows_page(&format!("{step} of the text"));
    }
    assert_eq!(surfaces_made_by_step, [1, 0, 0, 0, 0, 0]);
    assert_eq!(steps_that_filled_pixels, [0]);
}

const VIEWPORT_OF_MANY_TILES: IntSize = IntSize {
    width: 1000,
    height: 1000,
};

// A raster of a tile that the next frame shows other content in serves one frame alone.
#[test]
fn texts_that_a_script_colors_at_each_frame_are_painted_straight_into_the_frames() {
    let page_at = |frame| page_of_texts_a_script_colors_and_moves(VIEWPORT_OF_MANY_TILES, 3, frame);
    let mut presented = PresentedPage::new(&page_at(0).finish(), LayersOverlay::Off);
    for frame in 1..20 {
        presented.record_anew(page_at(frame));
        take_work();
        presented.present();
        let work = take_work();
        presented.assert_latest_frame_shows_page(&format!("{frame} of the texts"));
        if frame > 4 {
            assert_eq!(
                (work.surfaces_made, work.pixels_drawn_from_surfaces),
                (0, 0),
                "in frame {frame}"
            );
            // One clear of the frame, and none of a tile.
            assert!(work.pixels_cleared <= 1000 * 1000, "in frame {frame}: {work:?}");
        }
    }
    // While the page may go on with the next frame, one that shows nothing new is not painted.
    take_work();
    presented.present();
    assert_eq!(take_work().pixels_cleared, 0);
    // Once the texts are at rest, a frame rasters the tiles, and the frames after it have them.
    let mut frames_that_cleared_pixels = 0;
    for _ in 0..20 {
        presented.present();
        frames_that_cleared_pixels += i32::from(take_work().pixels_cleared != 0);
    }
    assert_eq!(frames_that_cleared_pixels, 1);
    presented.assert_latest_frame_shows_page("at rest");
    assert_eq!(
        presented.presenting.layers.tiles.count_of_tiles_only_in_latest_frame(),
        0
    );
}

// Painted straight, the texts would be drawn below the pill once more, which would read and blur them once more.
#[test]
fn texts_that_a_script_colors_below_a_frosted_pill_are_rastered_into_their_tiles() {
    let page_at = |frame| {
        let mut page = page_of_texts_a_script_colors_and_moves(VIEWPORT_OF_MANY_TILES, 3, frame);
        let document = page.document;
        page.frosted_pill(document, IntRect::new(400, 300, 200, 60), 5.0);
        page
    };
    let mut presented = PresentedPage::new(&page_at(0).finish(), LayersOverlay::Off);
    for frame in 1..12 {
        presented.record_anew(page_at(frame));
        presented.present_until_page_shows();
        presented.assert_latest_frame_shows_page(&format!("{frame} of the texts"));
        assert_eq!(
            presented.presenting.layers.tiles.count_of_tiles_only_in_latest_frame(),
            0
        );
    }
}

#[test]
fn a_small_text_that_a_script_colors_at_each_frame_is_rastered_into_its_tile() {
    let page_at = |frame: i32| {
        let mut page = PageBuilder::new(VIEWPORT_OF_MANY_TILES, 1000);
        let document = page.document;
        page.fill(IntRect::new(100, 100, 200, 50), color_of_part(9500 + frame), document);
        page
    };
    let mut presented = PresentedPage::new(&page_at(0).finish(), LayersOverlay::Off);
    for frame in 1..12 {
        presented.record_anew(page_at(frame));
        presented.present_until_page_shows();
        presented.assert_latest_frame_shows_page(&format!("{frame} of the text"));
        assert_eq!(
            presented.presenting.layers.tiles.count_of_tiles_only_in_latest_frame(),
            0
        );
    }
}

#[test]
fn a_group_that_fades_layers_over_each_other_fades_them_as_one() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1200);
    let document = page.document;
    let section = page.group(document, 0.5);
    add_stripes(&mut page, IntRect::new(0, 100, 300, 400), 7250, section);
    let bounds = IntRect::new(40, 150, 160, 200);
    let card = page.box_to_move(section, bounds);
    page.fill(bounds, color_of_part(7260), card);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    for frame in 0..12 {
        presented.move_box(card, down_by(7 * frame));
        presented.fade_group(section, 0.2 + 0.05 * frame as f32);
        take_work();
        presented.present();
        let work = take_work();
        presented.assert_latest_frame_shows_page(&format!("{frame} of the section"));
        if frame >= 4 {
            assert_eq!((work.layers_opened, work.pixels_filled), (1, 0), "in frame {frame}");
        }
    }
}

#[test]
fn boxes_that_fade_alone_are_painted_straight_into_the_frames_without_layers() {
    let page_at = |frame: i32| {
        let mut page = PageBuilder::new(VIEWPORT_OF_MANY_TILES, 1000);
        let document = page.document;
        for leaf in 0..30 {
            let faded = page.group(document, 0.3 + 0.02 * leaf as f32);
            let bounds = IntRect::new(30 * leaf, 25 * leaf + 3 * frame, 120, 90);
            page.fill(bounds, color_of_part(7270 + leaf + frame), faded);
        }
        page
    };
    let mut presented = PresentedPage::new(&page_at(0).finish(), LayersOverlay::Off);
    for frame in 1..12 {
        presented.record_anew(page_at(frame));
        take_work();
        presented.present_until_page_shows();
        let work = take_work();
        presented.assert_latest_frame_shows_page(&format!("{frame} of the boxes"));
        if frame > 4 {
            assert_eq!((work.surfaces_made, work.layers_opened), (0, 0), "in frame {frame}");
        }
    }
}

#[test]
fn a_clip_that_a_script_changes_alone_is_shown_as_it_is() {
    #[derive(Clone, Copy, Debug)]
    enum Content {
        Fill,
        FadedGroup,
        FrostedGroup,
        FrostedPillInStuckGroup,
    }
    let bounds = IntRect::new(40, 150, 160, 200);
    type Steps = (i32, i32);
    let show_clip_changed = |path: Option<CornersOfPath>, (inset_step, radius_step): Steps, content: Content| {
        let mut page = PageBuilder::new(SMALL_VIEWPORT, 1200);
        let document = page.document;
        add_stripes(&mut page, IntRect::new(0, 100, 300, 400), 7270, document);
        let section = match path {
            Some(corners) => page.clipped_to_path(document, bounds.to_float(), 0.0, corners),
            None => page.clipped(document, bounds, 0),
        };
        let context = match content {
            Content::Fill => section,
            Content::FadedGroup => page.group(section, 0.5),
            Content::FrostedGroup => page.frosted(section, bounds, 0, 5.0),
            Content::FrostedPillInStuckGroup => {
                let stage = bounds.inflated_edges(0, 0, -80, 0);
                let stuck = page.stuck_to_top(section, stage, 0.0, bounds);
                page.group(stuck, 0.5)
            }
        };
        page.fill(bounds, Color::from_rgba(200, 30, 60, 128), context);
        if matches!(content, Content::FrostedPillInStuckGroup) {
            add_stripes(&mut page, bounds, 7280, context);
            // The filter of the pill reads what the clip comes to cut.
            page.frosted_pill(context, IntRect::new(60, 170, 80, 30), 5.0);
        }
        let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
        for frame in 0..14 {
            presented.change_tree(|tree| {
                let rect = bounds.inflated_edges(-inset_step * frame, 0, 0, -inset_step * frame);
                let radius = radius_step * frame;
                match path {
                    Some(corners) => set_clip_path(tree, section, rect.to_float(), radius as f32, corners),
                    None => set_clip_rect(tree, section, rect, radius),
                }
                // The group has layers of its own for a while after the script last faded it.
                if matches!(content, Content::FadedGroup) {
                    set_opacity(tree, context, 0.5 + 0.05 * frame.min(6) as f32);
                }
            });
            presented.present();
            presented.assert_latest_frame_shows_page(&format!(
                "{frame} of a {content:?} in a clip that is inset by {inset_step} and rounded by {radius_step} a frame, a \
                 path: {path:?}"
            ));
        }
    };
    for content in [
        Content::Fill,
        Content::FadedGroup,
        Content::FrostedGroup,
        Content::FrostedPillInStuckGroup,
    ] {
        for path in [None, Some(CornersOfPath::Rounded), Some(CornersOfPath::CutOff)] {
            for steps in [(3, 0), (0, 4)] {
                show_clip_changed(path, steps, content);
            }
        }
    }
}

#[test]
fn only_the_frosted_pills_in_view_filter_what_is_below_them() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 3000);
    let document = page.document;
    add_stripes(&mut page, IntRect::new(0, 0, 300, 3000), 7300, document);
    let pills = [100, 900, 1700].map(|y| page.frosted_pill(document, IntRect::new(40, y, 120, 44), 5.0));
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    let mut present_at = |scroll_offset: i32, opacity: f32| {
        presented.scroll_to(document.spatial, scroll_offset);
        presented.change_tree(|tree| {
            for pill in pills {
                set_opacity(tree, pill, opacity);
            }
        });
        presented.present();
        take_work();
        // The second frame at the place finds all of its tiles.
        presented.scroll_to(document.spatial, scroll_offset + 1);
        presented.present();
        let work = take_work();
        presented.assert_latest_frame_shows_page(&format!("at {scroll_offset} with pills of opacity {opacity}"));
        work
    };
    for opacity in [1.0, 0.5] {
        for (scroll_offset, pills_in_view) in [(0, 1), (200, 0), (700, 1), (1000, 0)] {
            let work = present_at(scroll_offset, opacity);
            assert_eq!(work.backdrops_filtered, pills_in_view, "at {scroll_offset}");
            // Each layer holds little more than the pill.
            let largest_layer = if opacity == 1.0 { 0 } else { 130 * 54 };
            assert!(
                work.pixels_of_layers <= pills_in_view * largest_layer,
                "{work:?} at {scroll_offset} with pills of opacity {opacity}"
            );
        }
    }
}

// Each picture has layers of its own by the time it comes into view, however many the script moves farther down.
#[test]
fn pictures_that_a_script_moves_all_down_a_page_are_not_rastered_for_moving() {
    let mut scenario = pictures_moved_by_script_all_down_the_page(SMALL_VIEWPORT, 30);
    let mut presented = PresentedPage::new(&scenario.page, LayersOverlay::On);
    for frame in 0..FRAMES_UNTIL_CHANGES_ARE_KNOWN {
        (scenario.change_before_frame)(&mut presented, frame);
        presented.present();
    }
    presented.reset_counts();
    for frame in FRAMES_UNTIL_CHANGES_ARE_KNOWN..scenario.frame_count {
        (scenario.change_before_frame)(&mut presented, frame);
        presented.present();
    }
    let counts = presented.raster_counts();
    assert_eq!(counts.of(RasterCause::ContentHashChanged), 0, "{}", counts.text());
    assert_eq!(counts.of(RasterCause::HeldLessThanNeeded), 0, "{}", counts.text());
}

// The layers overlay names what changed the key of each tile that is rastered anew. Where it could not, it would leave
// whoever looks into why a page stutters with a count and no cause.
#[test]
fn the_layers_overlay_can_tell_what_changed_the_key_of_every_tile() {
    only_count_work();
    let mut scenarios_that_changed_keys = 0;
    for mut scenario in scenarios(SMALL_VIEWPORT, 20) {
        let mut presented = PresentedPage::new(&scenario.page, LayersOverlay::On);
        for frame in 0..scenario.frame_count {
            (scenario.change_before_frame)(&mut presented, frame);
            presented.present();
            let overlay = presented.presenting.layer_overlay.overlay_mut();
            assert!(overlay.is_some_and(|overlay| overlay.notes_only_keys_of_layers_in_stack()));
        }
        let tiles_whose_key_changed = presented.raster_counts().of(RasterCause::ContentHashChanged);
        let key_changes = presented.key_changes();
        let changes_counted: u64 = key_changes.iter().map(|(_, tile_count)| tile_count).sum();
        assert!(
            changes_counted >= tiles_whose_key_changed
                && key_changes
                    .iter()
                    .all(|(change, _)| *change != TileKeyChange::NotToldApart),
            "{}: {tiles_whose_key_changed} tiles, {key_changes:?}",
            scenario.name
        );
        scenarios_that_changed_keys += u32::from(tiles_whose_key_changed != 0);
    }
    assert!(scenarios_that_changed_keys >= 6, "{scenarios_that_changed_keys}");
}

#[test]
fn the_layers_overlay_names_the_nodes_that_changed_the_keys_of_tiles() {
    only_count_work();
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 600);
    let document = page.document;
    page.fill(IntRect::new(0, 0, 300, 600), color_of_part(7400), document);
    let cards = [IntRect::new(20, 60, 200, 100), IntRect::new(20, 180, 200, 100)].map(|bounds| {
        let card = page.box_to_move_without_a_word(document, bounds);
        page.fill(bounds, color_of_part(7401), card);
        card
    });
    let faded = page.group(document, 0.5);
    page.fill(IntRect::new(20, 300, 200, 100), color_of_part(7402), faded);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::On);
    presented.present();
    presented.reset_counts();

    // Both cards are in one tile, whose key changed in one way as a whole.
    for card in cards {
        presented.move_box(card, down_by(20));
    }
    presented.present();
    let change_of_cards = format!("s{} moved x1; s{} moved x1", cards[0].spatial.0, cards[1].spatial.0);
    assert_eq!(presented.key_changes(), [(TileKeyChange::Moved(None), 1)]);
    let lines = presented.lines_of_layers_rastered();
    assert!(
        lines.len() == 1 && lines[0].ends_with(&format!("; {change_of_cards}")),
        "{lines:?}"
    );

    // Long enough after, for the page not to be taken to keep changing it.
    for _ in 0..70 {
        presented.present();
    }
    presented.fade_group(faded, 0.6);
    presented.present();
    let lines = presented.lines_of_layers_rastered();
    let change_of_group = format!("effect e{} x1", faded.effect.0);
    assert!(
        lines.len() == 1 && lines[0].contains(&change_of_cards) && lines[0].contains(&change_of_group),
        "{lines:?}"
    );
    assert_eq!(
        presented.key_changes(),
        [(TileKeyChange::Moved(None), 1), (TileKeyChange::Effect(None), 1)]
    );
}

// A card that a script grows and shrinks by small steps, as pages do that zoom a picture in as it scrolls into view: its
// pixels are drawn anew as the compositor notices that the script keeps changing it, and once it is at rest.
#[test]
fn a_card_that_a_script_grows_step_by_step_is_not_rastered_at_every_step() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1800);
    let document = page.document;
    let bounds = IntRect::new(20, 30, 180, 240);
    let card = page.box_to_move_without_a_word(document, bounds);
    add_stripes(&mut page, bounds, 7000, card);
    let mut presented = PresentedPage::new(&page.finish(), LayersOverlay::Off);
    presented.present();
    let mut steps_that_filled_pixels = Vec::new();
    for step in 0..60 {
        let scale = 1.0 + (step.min(60 - step) + 1) as f32 / 100.0;
        presented.transform_box(card, scale_matrix(scale, scale, 1.0));
        take_work();
        presented.present();
        if take_work().pixels_filled != 0 {
            steps_that_filled_pixels.push(step);
        }
    }
    assert_eq!(steps_that_filled_pixels, [0, 1]);

    take_work();
    for _ in 0..70 {
        presented.present();
    }
    assert_ne!(take_work().pixels_filled, 0);
    presented.assert_latest_frame_shows_page("with the card at rest");
}

fn measure(mut scenario: Scenario) -> String {
    let mut report = String::new();
    let mut presented = PresentedPage::new(&scenario.page, LayersOverlay::On);
    presented.present();
    if std::env::var_os("SHOW_LAYERS").is_some()
        && let Some(frame) = presented.presenting.layer_overlay.latest_frame()
    {
        for layer in &frame.model.layers {
            let _ = writeln!(report, "        {}", layer.name);
        }
        for note in frame.model.notes_of_layer_stack.iter() {
            let _ = writeln!(report, "        {}", note.line);
        }
    }
    presented.reset_counts();
    let mut tiles_by_frame = Vec::new();
    for frame in 0..scenario.frame_count {
        let counts_before = presented.raster_counts().total();
        (scenario.change_before_frame)(&mut presented, frame);
        presented.present();
        tiles_by_frame.push(presented.raster_counts().total() - counts_before);
    }
    if std::env::var_os("SHOW_LAYERS_AT_END").is_some()
        && let Some(frame) = presented.presenting.layer_overlay.latest_frame()
    {
        for layer in &frame.model.layers {
            let _ = writeln!(report, "        {}", layer.name);
        }
        for note in frame.model.notes_of_layer_stack.iter() {
            let _ = writeln!(report, "        {}", note.line);
        }
    }
    let counts = presented.raster_counts();
    let _ = writeln!(
        report,
        "{}: {} frames, {} waits, {} plans, {} tiles ({}), {:.2} a frame, at most {}, over 6 in {} frames",
        scenario.name,
        presented.frames,
        presented.waits_for_next_stack,
        presented.plans_taken,
        counts.total(),
        counts.text(),
        counts.total() as f64 / presented.frames as f64,
        tiles_by_frame.iter().max().copied().unwrap_or_default(),
        tiles_by_frame.iter().filter(|&&tiles| tiles > 6).count(),
    );
    for line in presented.lines_of_layers_rastered() {
        let _ = writeln!(report, "    {line}");
    }
    for (change, tile_count) in presented.key_changes() {
        let _ = writeln!(report, "    {tile_count} keys changed: {}", change.text());
    }

    if std::env::var_os("SHOW_FRAMES_OF_MANY_TILES").is_some() {
        let mut presented = PresentedPage::new(&scenario.page, LayersOverlay::On);
        presented.present();
        for frame in 0..scenario.frame_count {
            presented.reset_counts();
            let plans_taken = presented.plans_taken;
            (scenario.change_before_frame)(&mut presented, frame);
            presented.present();
            if presented.raster_counts().total() > 6 {
                let plan = if presented.plans_taken == plans_taken {
                    "held"
                } else {
                    "new"
                };
                let _ = writeln!(
                    report,
                    "    frame {frame}, {plan} plan, {} tiles:",
                    presented.raster_counts().total()
                );
                for line in presented.lines_of_layers_rastered() {
                    let _ = writeln!(report, "        {line}");
                }
            }
        }
    }

    // The overlay has every frame composited whole, so the work of compositing is measured without it.
    let mut presented = PresentedPage::new(&scenario.page, LayersOverlay::Off);
    presented.present();
    take_work();
    for frame in 0..scenario.frame_count {
        (scenario.change_before_frame)(&mut presented, frame);
        presented.present();
    }
    let work: RasterWork = take_work();
    let per_frame = |pixels: u64| pixels as f64 / presented.frames as f64 / 1e6;
    let milliseconds_per_frame = |time: std::time::Duration| time.as_secs_f64() * 1e3 / presented.frames as f64;
    let _ = writeln!(
        report,
        "    per frame: {:.2} Mpx filled, {:.2} Mpx cleared, {:.2} Mpx from tiles, {:.2} layers of {:.2} Mpx, \
         {:.2} backdrops of {:.2} Mpx; {} surfaces of {:.0} Mpx made; {:.2} ms on the event loop, {:.2} ms on workers",
        per_frame(work.pixels_filled),
        per_frame(work.pixels_cleared),
        per_frame(work.pixels_drawn_from_surfaces),
        work.layers_opened as f64 / presented.frames as f64,
        per_frame(work.pixels_of_layers),
        work.backdrops_filtered as f64 / presented.frames as f64,
        per_frame(work.pixels_of_filtered_backdrops),
        work.surfaces_made,
        work.pixels_of_surfaces_made as f64 / 1e6,
        milliseconds_per_frame(presented.time_of_event_loop),
        milliseconds_per_frame(presented.time_of_worker),
    );
    report
}

#[test]
#[ignore = "measures rather than tests: run it with --ignored --nocapture"]
fn measure_scrolling() {
    only_count_work();
    let viewport_size = IntSize {
        width: 1344,
        height: 2992,
    };
    let wanted = std::env::var("SCENARIO").unwrap_or_default();
    for scenario in scenarios(viewport_size, 40) {
        if scenario.name.contains(&wanted) {
            println!("{}", measure(scenario));
        }
    }
}
