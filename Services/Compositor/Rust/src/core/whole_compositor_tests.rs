/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Runs the whole compositor as a phone does: with a display that refreshes 120 times a second, a finger that scrolls,
//! flicks and pinches, workers that plan layers meanwhile, and a GPU that takes its time over each frame. The clock is
//! the test's own, so that a run goes the same way however busy the machine is.

use super::CompositorCore;
use super::presenting::PresentationCapabilities;
use crate::client_work_queues::ClientWorkQueues;
use crate::context_scene::PreparedVisualContextTree;
use crate::context_state::PreparedDisplayListInstallation;
use crate::cpp_object::FfiCppObject;
use crate::frame_inputs::FrameInputs;
use crate::host::{
    ClientWorkQueueHost, FfiClientWorkQueueHost, FfiCompositorCoreHost, FfiOverlayLabel, Host, PresentationId,
    WebContentClientId,
};
use crate::overlays::{CompositorLayersOverlayState, UIOverlays};
use crate::page_for_testing::{
    CornersOfPath, Page, PageBuilder, color_of_part, set_clip_path, set_matrix, set_matrix_around_middle, set_opacity,
};
use crate::presenting::frame_statistics::FrameWorkCounts;
use crate::presenting::{FrameToPaint, replay_into};
use crate::raster_host::software_raster_for_testing::{
    bounds_of_differing_pixels, latest_submitted_surface, pixels_of, software_raster_host, take_first_store_published,
    take_request_for_display_tick, take_work,
};
use crate::surfaces::painting_surface::PixelRange;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::display_list::replay::{NoCompositedContexts, ReplaySelection};
use libcompositing_rust::ipc_types::{
    Compositing_CompositorLayersDescription as CompositorLayersDescription,
    Compositing_ContextVisibility as ContextVisibility, Web_ScrollFlick as ScrollFlick, compositor_presentation_client,
    compositor_web_content_client,
};
use libcompositing_rust::scrolling::{
    DevicePixelPoint, DisplayList, KeyModifier, KeyboardScrollState, MouseButton, MouseEvent, MouseEventType,
    PinchEvent, PointerInputData, ScrollGesturePhase, ScrollStateSnapshot, WheelDeltaPrecision,
};
use libcompositing_rust::visual_context::{ContextRef, SpatialData, VisualContextTree};
use libgfx_rust::{IntPoint, IntRect, IntSize, scale_matrix, translation_matrix};
use libipc_rust::cpp_connection::RawAttachment;
use libipc_rust::wire::{Decoder, EndpointMessage, decode_message_header};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const CONTEXT: CompositorContextId = CompositorContextId(1);
const CLIENT: WebContentClientId = WebContentClientId(1);
const PRESENTATION: PresentationId = PresentationId(1);
const DISPLAY: Option<u64> = Some(1);
const REFRESH_RATE: f64 = 120.0;

/// When the step of the finger that Android samples for a refresh is with the compositor, after the refresh.
const TIME_OF_INPUT: Duration = Duration::from_microseconds(1500);
/// When the compositor turns to the frame of a refresh, after the refresh.
const TIME_OF_TICK: Duration = Duration::from_microseconds(1600);
/// When what the page draws for a refresh is with the compositor, after the refresh.
const TIME_OF_PAGE: Duration = Duration::from_microseconds(5000);

type DidPresentFrame = compositor_presentation_client::messages::DidPresentFrame;
type DidUpdateCompositorLayers = compositor_presentation_client::messages::DidUpdateCompositorLayers;
type RenderingOpportunity = compositor_web_content_client::messages::RenderingOpportunity;

/// What the compositor tells the UI and the page, and asks of its host.
#[derive(Default)]
struct World {
    now: Cell<MonotonicTime>,
    /// When each timer is due that is set, by its number.
    timers: RefCell<BTreeMap<u64, MonotonicTime>>,
    frames_delivered: RefCell<Vec<DidPresentFrame>>,
    latest_layers: RefCell<Option<CompositorLayersDescription>>,
    /// Whether the page was told to draw since it last did.
    page_is_to_draw: Cell<bool>,
}

/// # Safety
///
/// `world` must be the live world of a phone.
unsafe fn world_of<'a>(world: *mut c_void) -> &'a World {
    // SAFETY: The phone keeps its world until after its compositor is gone.
    unsafe { &*world.cast::<World>() }
}

unsafe extern "C" fn post_to_page(world: *mut c_void, _: u64, bytes: ak::Span<'_, u8>, _: ak::Span<'_, RawAttachment>) {
    let header = decode_message_header(&mut Decoder::new(bytes.as_slice(), [])).unwrap();
    if header == (RenderingOpportunity::ENDPOINT_MAGIC, RenderingOpportunity::MESSAGE_ID) {
        // SAFETY: The host is the world of the phone.
        unsafe { world_of(world) }.page_is_to_draw.set(true);
    }
}

unsafe extern "C" fn post_to_ui(
    world: *mut c_void,
    _: u64,
    bytes: ak::Span<'_, u8>,
    attachments: ak::Span<'_, RawAttachment>,
) {
    assert!(attachments.as_slice().is_empty());
    // SAFETY: The host is the world of the phone.
    let world = unsafe { world_of(world) };
    let mut decoder = Decoder::new(bytes.as_slice(), []);
    let header = decode_message_header(&mut decoder).unwrap();
    if header == (DidPresentFrame::ENDPOINT_MAGIC, DidPresentFrame::MESSAGE_ID) {
        world.frames_delivered.borrow_mut().push(decoder.decode().unwrap());
    } else if header
        == (
            DidUpdateCompositorLayers::ENDPOINT_MAGIC,
            DidUpdateCompositorLayers::MESSAGE_ID,
        )
    {
        let update: DidUpdateCompositorLayers = decoder.decode().unwrap();
        *world.latest_layers.borrow_mut() = Some(update.layers);
    }
}

unsafe extern "C" fn set_timer(world: *mut c_void, number: u64, delay_in_nanoseconds: i64) {
    // SAFETY: The host is the world of the phone.
    let world = unsafe { world_of(world) };
    let due_at = world.now.get() + Duration::from_nanoseconds(delay_in_nanoseconds);
    world.timers.borrow_mut().insert(number, due_at);
}

unsafe extern "C" fn drop_timer(world: *mut c_void, number: u64) {
    // SAFETY: The host is the world of the phone.
    unsafe { world_of(world) }.timers.borrow_mut().remove(&number);
}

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

fn keyboard_that_scrolls_nothing() -> KeyboardScrollState {
    KeyboardScrollState {
        generation: 0,
        target: None,
        page_scroll_distance: 0.0,
        arrow_scroll_distance: 0.0,
    }
}

/// How many plans the worker is done with that the compositor has not heard of yet.
type PlansDone = Mutex<usize>;

fn work_queue_host(plans_done: Arc<PlansDone>) -> ClientWorkQueueHost {
    unsafe extern "C" fn destroy_plans_done(plans_done: *mut c_void) {
        // SAFETY: This is the reference handed over with the function.
        drop(unsafe { Arc::from_raw(plans_done.cast::<PlansDone>()) });
    }
    unsafe extern "C" fn plan_is_done(plans_done: *mut c_void, _: u64, _: u64) {
        // SAFETY: The work queue host holds a reference.
        *unsafe { &*plans_done.cast::<PlansDone>() }.lock().unwrap() += 1;
    }
    unsafe extern "C" fn wake_client(_: *mut c_void, _: u64) {}
    extern "C" fn worker_started() {}
    // SAFETY: The reference is handed over with the function that drops it, and the counter is safe to use on any thread.
    unsafe {
        ClientWorkQueueHost::new(FfiClientWorkQueueHost {
            wake: FfiCppObject {
                object: Arc::into_raw(plans_done).cast_mut().cast(),
                destroy: Some(destroy_plans_done),
            },
            wake_client,
            stack_preparation_completed: plan_is_done,
            worker_started,
        })
    }
}

/// What is to happen at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    WorkerIsDoneWithJob,
    GpuIsDoneWithFrame(u64),
    TimerFires(u64),
}

/// A frame that the compositor presented.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PresentedFrame {
    /// The number of the refresh that the frame came with or after.
    refresh: i32,
    /// How far the document was scrolled down.
    offset: f32,
}

/// A page on a phone that shows it.
struct Phone {
    core: CompositorCore,
    page: Page,
    viewport_size: IntSize,
    /// How far scroll anchoring moved the viewport down the page in all, so that what it shows stayed in place.
    viewport_anchoring_total: f64,
    /// How long the worker takes over each job, which plans layers or keys their tiles.
    time_of_a_plan: Duration,
    worker_is_busy_until: MonotonicTime,
    /// How long the GPU works on a frame for.
    time_of_the_gpu: Duration,
    plans_done: Arc<PlansDone>,
    start: MonotonicTime,
    latest_refresh: i32,
    refresh_of_latest_step: i32,
    first_refresh_to_look_at: i32,
    events: Vec<(MonotonicTime, Event)>,
    latest_token: u64,
    next_input_id: u64,
    presented_frames: Vec<PresentedFrame>,
    store_shown: Option<i32>,
    // NB: The compositor goes before the world that it tells of its frames.
    world: Rc<World>,
}

impl Phone {
    /// A phone that shows the page, once the page has come to rest.
    fn showing(page: Page) -> Self {
        let world = Rc::new(World::default());
        // What the compositor measures itself, on the clock of the machine, is over before the clock of the test starts.
        let start = MonotonicTime::now() + Duration::from_milliseconds(60_000);
        world.now.set(start);
        // SAFETY: The world outlives the host, and the functions never call back into the core.
        let host = unsafe {
            Host::new(FfiCompositorCoreHost {
                host: Rc::as_ptr(&world).cast_mut().cast(),
                post_message_to_web_content: post_to_page,
                post_message_to_render_clock_of_web_content: post_to_page,
                post_message_to_presentation: post_to_ui,
                set_timer,
                cancel_timer: drop_timer,
                destroy_timer: drop_timer,
                shape_overlay_label,
                video_sinks_may_have_caught_up,
                web_content_misbehaved,
            })
        };
        let plans_done = Arc::new(PlansDone::default());
        take_request_for_display_tick();
        let mut core = CompositorCore::new(
            work_queue_host(plans_done.clone()),
            Rc::new(host),
            software_raster_host(),
            Rc::default(),
            false,
            true,
        );
        core.client_work_queues = ClientWorkQueues::without_workers();
        core.paces_ambient_frames = true;
        core.create_context(CONTEXT, Some(CONTEXT.0), CLIENT, start);
        core.register_presentation(
            PRESENTATION,
            PresentationCapabilities {
                synthesizes_scroll_momentum: true,
                ..PresentationCapabilities::default()
            },
        );
        core.bind_presentation(CONTEXT, PRESENTATION, start);
        core.set_display_metadata(CONTEXT, DISPLAY, REFRESH_RATE, None, start);
        let mut phone = Self {
            core,
            viewport_size: page.viewport_size,
            viewport_anchoring_total: 0.0,
            page,
            time_of_a_plan: Duration::from_microseconds(2000),
            worker_is_busy_until: start,
            time_of_the_gpu: Duration::from_microseconds(3000),
            plans_done,
            start,
            latest_refresh: 0,
            refresh_of_latest_step: 0,
            first_refresh_to_look_at: 1,
            events: Vec::new(),
            latest_token: 0,
            next_input_id: 1,
            presented_frames: Vec::new(),
            store_shown: None,
            world,
        };
        phone
            .core
            .viewport_size_updated(CONTEXT, phone.viewport_size, 1.0, false, start);
        phone.page_draws();
        phone.rest_for(REFRESH_RATE as i32);
        phone.take_refreshes_without_frame();
        phone
    }

    fn now(&self) -> MonotonicTime {
        self.world.now.get()
    }

    fn time_of_refresh(&self, refresh: i32) -> MonotonicTime {
        self.start + Duration::from_seconds_f64(f64::from(refresh) / REFRESH_RATE)
    }

    /// The scroll state that the page sends with what it draws.
    fn scroll_state_of_page(&self) -> ScrollStateSnapshot {
        // NB: The compositor scrolls the page by itself, and reads no offsets from the page that it knows of.
        ScrollStateSnapshot::default().with_viewport_anchoring_total(self.viewport_anchoring_total)
    }

    /// Has the page send its list, as after it laid out its content.
    fn page_draws(&mut self) {
        let update = PreparedDisplayListInstallation::new(
            self.page.list_for_scrolling(),
            PreparedVisualContextTree::new(self.page.tree.clone()),
            self.scroll_state_of_page(),
            keyboard_that_scrolls_nothing(),
        );
        assert!(self.core.install_display_list_update(CONTEXT, update, self.now()));
        self.page_presents();
    }

    /// Has the page send its tree with some nodes changed, as after a script moved or faded a box.
    fn page_changes_tree(&mut self, change: impl FnOnce(&mut VisualContextTree)) {
        let mut tree = (*self.page.tree).clone();
        change(&mut tree);
        self.page.tree = Arc::new(tree);
        assert!(self.core.update_visual_context_tree(
            CONTEXT,
            PreparedVisualContextTree::new(self.page.tree.clone()),
            self.scroll_state_of_page(),
            keyboard_that_scrolls_nothing(),
            self.now()
        ));
        self.page_presents();
    }

    fn page_presents(&mut self) {
        self.take_in_what_was_started();
        let viewport = IntRect::new(0, 0, self.viewport_size.width, self.viewport_size.height);
        self.core.present_frame_of_page(CONTEXT, viewport, self.now());
        self.take_in_what_was_started();
    }

    /// Turns the phone, whose page lays itself out anew a little later.
    fn turn(&mut self, page: Page) {
        self.viewport_size = page.viewport_size;
        self.core
            .viewport_size_updated(CONTEXT, self.viewport_size, 1.0, false, self.now());
        self.take_in_what_was_started();
        self.rest_for(3);
        self.page = page;
        self.page_draws();
    }

    fn offset(&self) -> f32 {
        let context = self.core.context_if_present(CONTEXT).unwrap().borrow();
        context.scroll_offsets()[0].offset.y.to_float()
    }

    /// Notes when the work will be done that the compositor gave to its worker and the GPU, and has the UI show the frames
    /// it was handed.
    fn take_in_what_was_started(&mut self) {
        let is_job = |(_, event): &&(MonotonicTime, Event)| *event == Event::WorkerIsDoneWithJob;
        let jobs_noted = self.events.iter().filter(is_job).count();
        for _ in jobs_noted..self.core.client_work_queues.count_of_waiting_jobs(CLIENT) {
            self.worker_is_busy_until = self.worker_is_busy_until.max(self.now()) + self.time_of_a_plan;
            self.events
                .push((self.worker_is_busy_until, Event::WorkerIsDoneWithJob));
        }

        let tokens: Vec<u64> = self
            .core
            .async_presents
            .borrow()
            .iter()
            .map(|present| present.token)
            .filter(|token| *token > self.latest_token)
            .collect();
        for token in tokens {
            self.latest_token = token;
            self.events
                .push((self.now() + self.time_of_the_gpu, Event::GpuIsDoneWithFrame(token)));
            self.presented_frames.push(PresentedFrame {
                refresh: self.latest_refresh,
                offset: self.offset(),
            });
        }

        if let Some(first_store) = take_first_store_published() {
            self.store_shown = Some(first_store);
        }
        let frames_delivered = std::mem::take(&mut *self.world.frames_delivered.borrow_mut());
        for frame in frames_delivered {
            let previous_store = self.store_shown.replace(frame.bitmap_id);
            if let Some(previous_store) = previous_store
                && previous_store != frame.bitmap_id
            {
                self.core.presented_store_released(CONTEXT, previous_store, self.now());
            }
        }
    }

    /// Has happen what is due until the time, in turn.
    fn live_until(&mut self, time: MonotonicTime) {
        loop {
            let next_timer = {
                let timers = self.world.timers.borrow();
                let next_timer = timers.iter().min_by_key(|(_, due_at)| **due_at);
                next_timer.map(|(&number, &due_at)| (due_at, Event::TimerFires(number)))
            };
            let next_event = self.events.iter().copied().chain(next_timer).min();
            let Some((due_at, event)) = next_event.filter(|(due_at, _)| *due_at <= time) else {
                break;
            };
            self.world.now.set(due_at.max(self.now()));
            self.events.retain(|other| *other != (due_at, event));
            match event {
                Event::WorkerIsDoneWithJob => {
                    self.core.client_work_queues.do_next_job(CLIENT);
                    if std::mem::take(&mut *self.plans_done.lock().unwrap()) != 0 {
                        self.core.stack_preparation_completed(CLIENT, CONTEXT, self.now());
                    }
                }
                Event::GpuIsDoneWithFrame(token) => self.core.gpu_work_finished(token, self.now()),
                Event::TimerFires(number) => {
                    self.world.timers.borrow_mut().remove(&number);
                    self.core.timer_fired(number, self.now());
                }
            }
            self.take_in_what_was_started();
        }
        self.world.now.set(time);
    }

    /// Lives through a refresh of the display, with the input that is of it.
    fn refresh_with(&mut self, input: impl FnOnce(&mut Self)) {
        let refresh = self.time_of_refresh(self.latest_refresh + 1);
        self.live_until(refresh);
        self.latest_refresh += 1;
        self.live_until(refresh + TIME_OF_INPUT);
        input(self);
        self.core.finish_message(self.now());
        self.take_in_what_was_started();
        self.live_until(refresh + TIME_OF_TICK);
        if take_request_for_display_tick() {
            self.core.vsync(DISPLAY, refresh, self.now());
            self.take_in_what_was_started();
        }
    }

    fn rest_for(&mut self, refresh_count: i32) {
        for _ in 0..refresh_count {
            self.refresh_with(|_| {});
        }
    }

    fn send_wheel_event(&mut self, delta_y: f64, phase: ScrollGesturePhase, flick: Option<ScrollFlick>) {
        let position = DevicePixelPoint {
            x: self.viewport_size.width / 2,
            y: self.viewport_size.height / 2,
        };
        let event = MouseEvent {
            r#type: MouseEventType::MouseWheel,
            position,
            screen_position: position,
            button: MouseButton::None,
            buttons: MouseButton::None,
            modifiers: KeyModifier::Mod_None,
            wheel_delta_x: 0.0,
            wheel_delta_y: delta_y,
            wheel_tick_120ths_x: 0.0,
            wheel_tick_120ths_y: 0.0,
            wheel_delta_precision: WheelDeltaPrecision::Precise,
            scroll_gesture_phase: phase,
            click_count: 0,
            async_scroll_performed_default_action: false,
            id: self.next_input_id,
            scrollbar_dragged_by_compositor: None,
            pointer_data: PointerInputData { properties: None },
            wheel_gesture_mark: None,
            locked_pointer_movement: None,
            scroll_flick: flick,
            ends_middle_button_scroll: false,
            is_touch_scroll: true,
        };
        self.next_input_id += 1;
        self.core.handle_and_dispatch_mouse_event(CONTEXT, event, self.now());
    }

    /// Lives through a refresh in which the page changes its tree, in time for the next refresh.
    fn refresh_in_which_page_changes(
        &mut self,
        input: impl FnOnce(&mut Self),
        change: impl FnOnce(&mut VisualContextTree),
    ) {
        self.refresh_with(input);
        self.live_until_page_draws();
        self.page_changes_tree(change);
    }

    /// Lives on until what the page draws for the latest refresh gets to the compositor.
    fn live_until_page_draws(&mut self) {
        self.live_until(self.time_of_refresh(self.latest_refresh) + TIME_OF_PAGE);
    }

    /// Has the page ask for its turn to draw, as it does while a script or an animation of it goes on.
    fn page_asks_for_its_turn(&mut self) {
        self.core
            .request_rendering_opportunity(CONTEXT, REFRESH_RATE, self.now());
        self.take_in_what_was_started();
    }

    /// Has the page draw if it got its turn since it last did, and ask for the next.
    fn page_takes_its_turn(&mut self, draw: impl FnOnce(&mut Self)) {
        if self.world.page_is_to_draw.take() {
            draw(self);
            self.page_asks_for_its_turn();
        }
    }

    /// Has the finger scroll the page down by `distance` in its step for the latest refresh.
    fn finger_moves_by(&mut self, distance: f64) {
        self.send_wheel_event(distance, ScrollGesturePhase::Ongoing, None);
        self.refresh_of_latest_step = self.latest_refresh;
    }

    /// Lives through a refresh whose step of the finger scrolls the page down by `distance`.
    fn drag(&mut self, distance: f64) {
        self.refresh_with(|phone| phone.finger_moves_by(distance));
    }

    /// Lives through a refresh by whose frame the finger has lifted, going at `velocity` pixels a second.
    fn lift_at(&mut self, velocity: f64) {
        self.refresh_with(|phone| {
            let flick = ScrollFlick {
                velocity_x: 0.0,
                velocity_y: velocity,
                deceleration: 2000.0,
                lift_frame_time: Some(phone.time_of_refresh(phone.refresh_of_latest_step)),
            };
            phone.send_wheel_event(0.0, ScrollGesturePhase::Ended, Some(flick));
        });
    }

    fn pinch_by(&mut self, scale_delta: f64, continues_gesture: bool) {
        self.refresh_with(|phone| {
            let event = PinchEvent {
                position: DevicePixelPoint {
                    x: phone.viewport_size.width / 2,
                    y: phone.viewport_size.height / 2,
                },
                modifiers: KeyModifier::Mod_None,
                scale_delta,
                async_zoom_performed_default_action: false,
                wheel_event_was_dispatched: false,
                continues_gesture,
                id: phone.next_input_id,
            };
            phone.next_input_id += 1;
            phone.core.handle_and_dispatch_pinch_event(CONTEXT, event);
        });
    }

    /// Turns the compositor layers overlay on, with its counts zeroed `raster_count_reset_generation` times.
    fn show_layers_overlay(&mut self, raster_count_reset_generation: u64) {
        let overlays = UIOverlays {
            compositor_layers: Some(CompositorLayersOverlayState {
                raster_count_reset_generation,
                ..CompositorLayersOverlayState::default()
            }),
            ..UIOverlays::default()
        };
        self.core.set_ui_overlays(CONTEXT, overlays, self.now());
        self.take_in_what_was_started();
    }

    /// Of the frame that the UI heard of last.
    fn layer_count(&self) -> usize {
        let layers = self.world.latest_layers.borrow();
        layers.as_ref().expect("the overlay is on").layers.len()
    }

    /// Of those that the UI heard of last.
    fn tiles_rastered_since_reset(&self) -> u64 {
        let layers = self.world.latest_layers.borrow();
        let layers = layers.as_ref().expect("the overlay is on");
        layers.layers.iter().map(|layer| layer.tiles_rastered_since_reset).sum()
    }

    /// The table of statistics that the UI heard of last, line by line.
    fn lines_of_statistics(&self) -> Vec<String> {
        let layers = self.world.latest_layers.borrow();
        let layers = layers.as_ref().expect("the overlay is on");
        layers
            .frame_statistics
            .iter()
            .map(|line| line.as_str().unwrap().to_owned())
            .collect()
    }

    /// What the table tells in the row, for each of its spans.
    fn statistics(&self, row: &str) -> Vec<String> {
        let lines = self.lines_of_statistics();
        let line = lines
            .iter()
            .find(|line| line.trim_start().starts_with(row))
            .unwrap_or_else(|| panic!("no row {row} in {lines:?}"));
        line.trim_start()[row.len()..]
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    }

    /// The refreshes since the latest call that no frame came with, though the finger or the page moved something.
    fn take_refreshes_without_frame(&mut self) -> Vec<i32> {
        let frames = std::mem::take(&mut self.presented_frames);
        let refreshes =
            std::mem::replace(&mut self.first_refresh_to_look_at, self.latest_refresh + 1)..=self.latest_refresh;
        refreshes
            .filter(|refresh| !frames.iter().any(|frame| frame.refresh == *refresh))
            .collect()
    }

    /// The bounds of the pixels that the latest frame shows otherwise than a frame painted from nothing does, with
    /// the same layers. Whether these show what the list draws is for the tests of presenting.
    fn difference_from_frame_painted_anew(&mut self) -> IntRect {
        let shown = latest_submitted_surface().expect("a frame was presented");
        let painted_anew = self
            .core
            .raster()
            .create_surface(self.viewport_size, None, false, PixelRange::Standard)
            .expect("a surface in memory");
        let origin = IntPoint { x: 0, y: 0 };
        assert!(self.core.paint_screenshot(CONTEXT, &painted_anew, origin, self.now()));
        bounds_of_differing_pixels(pixels_of(&shown), pixels_of(&painted_anew))
    }

    fn list_painted_last(&self) -> (Rc<DisplayList>, FrameInputs) {
        let presenting = self.core.presenting_of(CONTEXT).unwrap().borrow();
        presenting.list_painted_last().expect("a frame was painted")
    }

    /// How far scroll anchoring moved the viewport in all for the layout that the latest frame shows.
    fn viewport_anchoring_total_shown(&self) -> f64 {
        let (_, inputs) = self.list_painted_last();
        inputs.presented_scroll_state_snapshot.viewport_anchoring_total()
    }

    /// How far down the finger scrolled the content that the latest frame shows, wherever its layout has it.
    fn distance_shown(&self) -> f64 {
        let (_, inputs) = self.list_painted_last();
        let offset = inputs
            .presented_scroll_state_snapshot
            .device_offset_for_index(self.page.document);
        -f64::from(offset.y) - self.viewport_anchoring_total_shown()
    }

    fn work_of_latest_frame(&self) -> FrameWorkCounts {
        let presenting = self.core.presenting_of(CONTEXT).unwrap().borrow();
        presenting.work_of_frame_painted_last().expect("the overlay is on")
    }

    /// The bounds of the pixels that the latest frame shows otherwise than the list that it drew does when it is replayed
    /// whole, without layers or tiles.
    fn difference_from_list_painted(&self) -> IntRect {
        let shown = latest_submitted_surface().expect("a frame was presented");
        let replayed = self
            .core
            .raster()
            .create_surface(self.viewport_size, None, false, PixelRange::Standard)
            .expect("a surface in memory");
        let (display_list, frame_inputs) = self.list_painted_last();
        let frame = FrameToPaint {
            display_list: &display_list,
            frame_inputs: &frame_inputs,
            updates_layer_overlay: false,
        };
        self.core.raster().clear(&replayed, frame.surface_clear_color());
        let environment = self.core.environment(CONTEXT, self.now(), &NoCompositedContexts);
        replay_into(&environment, &replayed, &frame, ReplaySelection::default());
        bounds_of_differing_pixels(pixels_of(&shown), pixels_of(&replayed))
    }

    fn assert_latest_frame_is_as_painted_anew(&mut self, when: &str) {
        let differing = self.difference_from_frame_painted_anew();
        assert!(
            differing.is_empty(),
            "the frame {when} differs from one painted anew within {differing:?}"
        );
    }
}

const VIEWPORT: IntSize = IntSize {
    width: 300,
    height: 600,
};

const PAGE_HEIGHT: i32 = 12_000;

fn page_with_a_frosted_bar(viewport_size: IntSize) -> Page {
    let mut page = PageBuilder::new(viewport_size, PAGE_HEIGHT);
    let viewport = page.viewport;
    page.frosted_pill(viewport, IntRect::new(20, 40, viewport_size.width - 40, 48), 4.0);
    page.finish()
}

#[test]
fn a_page_that_the_finger_scrolls_gets_a_frame_with_each_refresh() {
    let mut phone = Phone::showing(page_with_a_frosted_bar(VIEWPORT));
    let first_refresh = phone.latest_refresh + 1;
    for step in 0..60 {
        phone.drag(12.0);
        if step % 10 == 0 {
            phone.assert_latest_frame_is_as_painted_anew(&format!("after step {step}"));
        }
    }
    let expected: Vec<PresentedFrame> = (0..60)
        .map(|step| PresentedFrame {
            refresh: first_refresh + step,
            offset: 12.0 * (step + 1) as f32,
        })
        .collect();
    assert_eq!(phone.presented_frames, expected);
}

#[test]
fn a_flick_takes_over_from_the_finger_without_a_leap_and_slows_down_to_rest() {
    let mut phone = Phone::showing(page_with_a_frosted_bar(VIEWPORT));
    // The finger goes at the velocity that it lifts with.
    let distance_a_refresh = 20.0;
    for _ in 0..10 {
        phone.drag(distance_a_refresh);
    }
    phone.lift_at(distance_a_refresh * REFRESH_RATE);
    phone.rest_for(3 * REFRESH_RATE as i32);

    let frames = std::mem::take(&mut phone.presented_frames);
    // How far each frame moves the page in how many refreshes. A step that moves nothing on the screen needs no frame.
    let steps: Vec<(f32, i32)> = frames
        .windows(2)
        .map(|pair| (pair[1].offset - pair[0].offset, pair[1].refresh - pair[0].refresh))
        .collect();
    assert!(
        steps.iter().all(|&(step, refreshes)| refreshes == 1 || step < 1.0),
        "a refresh goes without a frame: {steps:?}"
    );
    let velocities: Vec<f32> = steps.iter().map(|&(step, refreshes)| step / refreshes as f32).collect();
    let velocity_after_lift = velocities[9];
    assert!(velocity_after_lift > 0.95 * distance_a_refresh as f32, "{steps:?}");
    assert!(
        velocities.windows(2).all(|pair| pair[1] <= pair[0]),
        "the page speeds up: {steps:?}"
    );
    assert!(steps.len() > 60, "{steps:?}");
    assert!(frames.last().unwrap().refresh < phone.latest_refresh - 100);
    assert!((phone.offset() - frames.last().unwrap().offset).abs() < 1.0);
    phone.assert_latest_frame_is_as_painted_anew("after the page came to rest");
}

#[test]
fn a_finger_that_turns_back_and_forth_finds_the_tiles_that_it_left() {
    let mut phone = Phone::showing(page_with_a_frosted_bar(VIEWPORT));
    for _ in 0..40 {
        phone.drag(30.0);
    }
    phone.take_refreshes_without_frame();
    take_work();
    for turn in 0..6 {
        for step in 0..12 {
            phone.drag(if turn % 2 == 0 { -30.0 } else { 30.0 });
            if step == 5 {
                phone.assert_latest_frame_is_as_painted_anew(&format!("in turn {turn}"));
                take_work();
            }
        }
        // What lies ahead in the direction of the first turn was let go of on the way down.
        let work = take_work();
        assert!(turn == 0 || work.surfaces_made == 0, "in turn {turn}: {work:?}");
    }
    assert_eq!(phone.take_refreshes_without_frame(), []);
}

#[test]
fn a_page_that_two_fingers_zoom_gets_a_frame_with_each_refresh_and_is_sharp_once_they_rest() {
    let mut phone = Phone::showing(page_with_a_frosted_bar(VIEWPORT));
    for _ in 0..20 {
        phone.drag(12.0);
    }
    phone.take_refreshes_without_frame();
    for step in 0..30 {
        phone.pinch_by(0.03, step != 0);
    }
    assert_eq!(phone.take_refreshes_without_frame(), []);
    phone.rest_for(REFRESH_RATE as i32);
    phone.assert_latest_frame_is_as_painted_anew("after the zoom");
    phone.take_refreshes_without_frame();
    for step in 0..30 {
        phone.drag(12.0);
        if step % 10 == 0 {
            phone.assert_latest_frame_is_as_painted_anew(&format!("after step {step} over the zoomed page"));
        }
    }
    assert_eq!(phone.take_refreshes_without_frame(), []);
}

#[test]
fn a_page_shows_right_after_the_phone_is_turned_and_after_it_was_hidden() {
    let mut phone = Phone::showing(page_with_a_frosted_bar(VIEWPORT));
    for _ in 0..20 {
        phone.drag(12.0);
    }
    phone.turn(page_with_a_frosted_bar(IntSize {
        width: VIEWPORT.height,
        height: VIEWPORT.width,
    }));
    phone.rest_for(10);
    phone.assert_latest_frame_is_as_painted_anew("after the turn");
    phone.take_refreshes_without_frame();
    for step in 0..30 {
        phone.drag(12.0);
        if step % 10 == 0 {
            phone.assert_latest_frame_is_as_painted_anew(&format!("after step {step} on the turned phone"));
        }
    }
    assert_eq!(phone.take_refreshes_without_frame(), []);

    let now = phone.now();
    phone.core.set_visibility(CONTEXT, ContextVisibility::Hidden, now);
    phone.rest_for(20);
    assert_eq!(phone.presented_frames, []);
    let now = phone.now();
    phone.core.set_visibility(CONTEXT, ContextVisibility::Visible, now);
    phone.rest_for(10);
    phone.assert_latest_frame_is_as_painted_anew("after the page was hidden");
    phone.take_refreshes_without_frame();
    for _ in 0..10 {
        phone.drag(-12.0);
    }
    phone.assert_latest_frame_is_as_painted_anew("after the page was scrolled back");
    assert_eq!(phone.take_refreshes_without_frame(), []);
}

/// A page whose script moves a panel of frosted pills and fades a section as the page scrolls.
struct PageWithScript {
    page: Page,
    panel: ContextRef,
    section: ContextRef,
}

fn page_with_script() -> PageWithScript {
    let mut page = PageBuilder::new(VIEWPORT, PAGE_HEIGHT);
    let document = page.document;
    let panel = page.box_to_move_without_a_word(document, IntRect::new(60, 0, 180, PAGE_HEIGHT));
    for part in 0..PAGE_HEIGHT / 400 {
        page.fill(
            IntRect::new(60, part * 400 + 40, 180, 160),
            color_of_part(part + 3),
            panel,
        );
        page.frosted_pill(panel, IntRect::new(80, part * 400 + 80, 140, 40), 4.0);
    }
    let section = page.group(document, 0.0);
    page.fill(IntRect::new(20, 700, 260, 300), color_of_part(1), section);
    PageWithScript {
        page: page.finish(),
        panel,
        section,
    }
}

impl PageWithScript {
    /// How the script leaves the tree in its so-manieth step.
    fn step_of_script(panel: ContextRef, section: ContextRef, step: i32) -> impl FnOnce(&mut VisualContextTree) {
        move |tree| {
            set_matrix(tree, panel, translation_matrix(0.0, step as f32 * 3.0, 0.0));
            set_opacity(tree, section, (step as f32 / 40.0).min(1.0));
        }
    }
}

#[test]
fn a_page_whose_script_moves_and_fades_boxes_gets_a_frame_with_each_refresh_that_the_finger_scrolls() {
    // The section comes to show in full in step 40.
    let steps_without_a_frame = |time_of_a_plan| {
        let PageWithScript { page, panel, section } = page_with_script();
        let mut phone = Phone::showing(page);
        phone.time_of_a_plan = time_of_a_plan;
        let refresh_of_first_step = phone.latest_refresh + 1;
        for step in 0..60 {
            phone.refresh_in_which_page_changes(
                |phone| phone.finger_moves_by(12.0),
                PageWithScript::step_of_script(panel, section, step),
            );
        }
        let refreshes = phone.take_refreshes_without_frame();
        phone.rest_for(3);
        phone.assert_latest_frame_is_as_painted_anew("after the page and the finger came to rest");
        refreshes
            .into_iter()
            .map(|refresh| refresh - refresh_of_first_step)
            .collect::<Vec<_>>()
    };
    assert_eq!(steps_without_a_frame(Duration::from_microseconds(3000)), []);
    // Where a plan is done only after the refresh that comes next, the page waits for the plans it needs as the script
    // sets in and as the section shows in full. It needs none in between.
    let steps = steps_without_a_frame(Duration::from_microseconds(8000));
    assert!(
        steps.iter().all(|step| [2, 3, 41].contains(step)),
        "steps {steps:?} went without a frame"
    );
}

#[test]
fn a_page_whose_script_widens_a_section_gets_a_frame_with_each_refresh_that_the_finger_scrolls() {
    let bounds = IntRect::new(0, 300, VIEWPORT.width, 1000);
    // The section is as wide as the page from step 40 on.
    let inset_in_step = |step: i32| (40 - step).max(0) as f32;
    let rect_in_step = |step: i32| bounds.to_float().inflated(-2.0 * inset_in_step(step), 0.0);
    let phone_showing_page = || {
        let mut page = PageBuilder::new(VIEWPORT, PAGE_HEIGHT);
        let section = page.clipped_to_path(page.document, rect_in_step(0), inset_in_step(0), CornersOfPath::Rounded);
        for part in 0..bounds.height / 100 {
            let stripe = IntRect::new(bounds.x, bounds.y + 100 * part, bounds.width, 100);
            page.fill(stripe, color_of_part(part + 3), section);
            page.frosted_pill(section, IntRect::new(60, stripe.y + 30, 180, 40), 4.0);
        }
        let mut phone = Phone::showing(page.finish());
        // A plan is done only after the refresh that comes next.
        phone.time_of_a_plan = Duration::from_microseconds(8000);
        (phone, section)
    };
    let scroll = |phone: &mut Phone, section: ContextRef, after_step: fn(&mut Phone, i32)| {
        for step in 0..60 {
            phone.refresh_in_which_page_changes(
                |phone| phone.finger_moves_by(12.0),
                |tree| {
                    set_clip_path(
                        tree,
                        section,
                        rect_in_step(step),
                        inset_in_step(step),
                        CornersOfPath::Rounded,
                    );
                },
            );
            after_step(phone, step);
        }
    };

    let (mut phone, section) = phone_showing_page();
    let refresh_of_first_step = phone.latest_refresh + 1;
    scroll(&mut phone, section, |phone, step| {
        if step % 10 == 9 {
            // What the script changed in the step is in the frame of the next refresh.
            phone.rest_for(1);
            phone.assert_latest_frame_is_as_painted_anew(&format!("after step {step}"));
        }
    });
    let refreshes: Vec<i32> = phone
        .take_refreshes_without_frame()
        .into_iter()
        .map(|refresh| refresh - refresh_of_first_step)
        .collect();
    // The page waits for the plan that it needs as the script sets in, and for no other.
    assert!(
        refreshes.iter().all(|refresh| [2, 3].contains(refresh)),
        "refreshes {refreshes:?} went without a frame"
    );
    phone.rest_for(3);
    phone.assert_latest_frame_is_as_painted_anew("after the page and the finger came to rest");

    let (mut phone, section) = phone_showing_page();
    phone.show_layers_overlay(1);
    scroll(&mut phone, section, |_, _| {});
    // Those that come into view, and those in the section once more as the script sets in.
    let tiles_rastered = phone.tiles_rastered_since_reset();
    assert!(tiles_rastered < 30, "{tiles_rastered} tiles were rastered");
}

#[test]
fn the_statistics_tell_which_refreshes_went_without_a_frame_and_why() {
    let PageWithScript { page, panel, section } = page_with_script();
    let mut phone = Phone::showing(page);
    let mut generation = 0;
    let mut start_counting = |phone: &mut Phone| {
        phone.rest_for(20);
        phone.show_layers_overlay(generation);
        generation += 1;
        phone.take_refreshes_without_frame();
    };

    start_counting(&mut phone);
    for _ in 0..30 {
        phone.drag(12.0);
    }
    assert_eq!(phone.take_refreshes_without_frame(), []);
    // While the page rests, the highlights of the overlay fade in frames of their own.
    phone.rest_for(30);
    assert_ne!(phone.presented_frames, []);
    assert!(phone.lines_of_statistics()[0].starts_with("120 Hz"));
    assert_eq!(phone.statistics("fps"), ["120.0"; 3]);
    assert_eq!(phone.statistics("missed"), ["0"; 3]);
    assert_eq!(phone.statistics("janky"), ["0.0%"; 3]);
    assert_eq!(phone.statistics("interval ms"), ["8.3/8.3/8.3"; 3]);

    // The GPU takes longer over a frame than the display takes to refresh.
    start_counting(&mut phone);
    phone.time_of_the_gpu = Duration::from_microseconds(12_000);
    for _ in 0..30 {
        phone.drag(12.0);
    }
    assert_eq!(phone.take_refreshes_without_frame().len(), 15);
    phone.rest_for(20);
    assert_eq!(phone.statistics("fps"), ["60.0"; 3]);
    assert_eq!(
        phone
            .lines_of_statistics()
            .iter()
            .rfind(|line| line.starts_with("missed")),
        Some(&"missed since reset: 15 as a store is being rendered into".to_owned())
    );

    // The worker takes so long over a plan that the held one no longer shows what the script reveals.
    start_counting(&mut phone);
    phone.time_of_the_gpu = Duration::from_microseconds(3000);
    phone.time_of_a_plan = Duration::from_microseconds(30_000);
    for step in 0..30 {
        phone.refresh_in_which_page_changes(
            |phone| phone.finger_moves_by(12.0),
            PageWithScript::step_of_script(panel, section, step),
        );
    }
    let missed = phone.take_refreshes_without_frame().len();
    assert_ne!(missed, 0);
    phone.rest_for(20);
    assert_eq!(phone.statistics("missed"), vec![missed.to_string(); 3]);
    assert_eq!(
        phone
            .lines_of_statistics()
            .iter()
            .rfind(|line| line.starts_with("missed")),
        Some(&format!(
            "missed since reset: {missed} as the stack of layers is being prepared"
        ))
    );
}

/// A page under a header that folds while the finger scrolls down and unfolds while it scrolls up, as those of many
/// sites do. Each layout that folds the header further moves all below it up. A script goes on meanwhile, which moves a
/// panel of frosted pills and widens a section.
struct PageUnderFoldingHeader {
    height_of_header: i32,
    step_of_script: i32,
    /// The layouts have trees of the same nodes.
    structural_epoch: Option<u64>,
}

impl PageUnderFoldingHeader {
    /// So tall that the layers have more tiles for a new layout than there is the time to raster in a refresh.
    const VIEWPORT: IntSize = IntSize {
        width: 120,
        height: 1500,
    };
    const HEIGHT_OF_OPEN_HEADER: i32 = 72;
    const HEIGHT_OF_FOLDED_HEADER: i32 = 60;
    const HEIGHT_A_LAYOUT_FOLDS: i32 = 3;
    /// How far down the page is scrolled where the header starts to fold.
    const DISTANCE_WITH_OPEN_HEADER: f64 = 240.0;

    fn new() -> Self {
        Self {
            height_of_header: Self::HEIGHT_OF_OPEN_HEADER,
            step_of_script: 0,
            structural_epoch: None,
        }
    }

    fn laid_out(&mut self) -> Page {
        let (width, top) = (Self::VIEWPORT.width, self.height_of_header);
        let mut page = PageBuilder::with_content_from(Self::VIEWPORT, PAGE_HEIGHT, top);
        page.tree.structural_epoch = *self.structural_epoch.get_or_insert(page.tree.structural_epoch);
        let document = page.document;

        let section = IntRect::new(0, top + 900, width, 3000);
        let inset = (30 - self.step_of_script).max(0) as f32;
        let rect_shown = section.to_float().inflated(-2.0 * inset, 0.0);
        let clip = page.clipped_to_path(document, rect_shown, inset, CornersOfPath::Rounded);
        for part in 0..section.height / 100 {
            let stripe = IntRect::new(0, section.y + 100 * part, width, 100);
            page.fill(stripe, color_of_part(part + 3), clip);
        }

        let panel = page.box_to_move_without_a_word(document, IntRect::new(30, top, 60, PAGE_HEIGHT - top));
        for part in 0..(PAGE_HEIGHT - top) / 400 {
            let card = IntRect::new(30, top + part * 400 + 40, 60, 160);
            page.fill(card, color_of_part(part + 5), panel);
            page.frosted_pill(panel, IntRect::new(40, card.y + 40, 40, 40), 4.0);
        }
        let moved_by = translation_matrix(0.0, self.step_of_script as f32 * 3.0, 0.0);
        set_matrix(&mut page.tree, panel, moved_by);

        let header = IntRect::new(0, 0, width, top);
        let stuck = page.stuck_to_top(document, header, 0.0, IntRect::new(0, 0, width, PAGE_HEIGHT));
        page.fill(header, color_of_part(7), stuck);
        page.finish()
    }

    /// How far scroll anchoring moved the viewport in all for the layout that `tree` is of.
    fn viewport_anchoring_total_of(tree: &VisualContextTree) -> f64 {
        let height_of_header = tree.spatial_nodes.iter().find_map(|node| match &node.data {
            SpatialData::Sticky(header) => Some(header.border_box_size.height),
            _ => None,
        });
        f64::from(height_of_header.expect("the header sticks")) - f64::from(Self::HEIGHT_OF_OPEN_HEADER)
    }

    /// Has the page of `phone` draw the next step of its script, and of its header where that is on its way.
    fn draw_next_step(&mut self, phone: &mut Phone, finger_scrolls_down: bool) {
        self.step_of_script += 1;
        let height_before = self.height_of_header;
        self.height_of_header = if finger_scrolls_down && phone.distance_shown() > Self::DISTANCE_WITH_OPEN_HEADER {
            (height_before - Self::HEIGHT_A_LAYOUT_FOLDS).max(Self::HEIGHT_OF_FOLDED_HEADER)
        } else if finger_scrolls_down {
            height_before
        } else {
            (height_before + Self::HEIGHT_A_LAYOUT_FOLDS).min(Self::HEIGHT_OF_OPEN_HEADER)
        };
        phone.page = self.laid_out();
        if self.height_of_header == height_before {
            phone.page_changes_tree(|_| {});
        } else {
            phone.viewport_anchoring_total += f64::from(self.height_of_header - height_before);
            phone.page_draws();
        }
    }

    /// Lives through refreshes with a step of the finger by `distance` each, in which the page draws its next step
    /// whenever it gets its turn. Calls `look` in each, once its frame is there and before the page draws.
    fn scroll(&mut self, phone: &mut Phone, refresh_count: i32, distance: f64, mut look: impl FnMut(&mut Phone)) {
        for _ in 0..refresh_count {
            phone.drag(distance);
            phone.live_until_page_draws();
            look(phone);
            phone.page_takes_its_turn(|phone| self.draw_next_step(phone, distance > 0.0));
        }
    }

    /// Scrolls down like that until a frame shows the layout for which scroll anchoring moved the viewport by `total` in
    /// all.
    fn scroll_down_until_shown(&mut self, phone: &mut Phone, total: f64, mut look: impl FnMut(&mut Phone)) {
        for _ in 0..40 {
            if phone.viewport_anchoring_total_shown() == total {
                return;
            }
            self.scroll(phone, 1, 12.0, &mut look);
        }
        panic!("no frame shows the layout that is anchored by {total}");
    }
}

#[test]
fn a_page_whose_header_folds_while_its_script_goes_on_scrolls_with_each_refresh() {
    let mut page = PageUnderFoldingHeader::new();
    let mut phone = Phone::showing(page.laid_out());
    phone.page_asks_for_its_turn();
    let mut layouts_shown = Vec::new();
    for (refresh_count, distance_a_refresh) in [(50, 12.0), (18, -12.0)] {
        let distance_before = phone.distance_shown();
        let mut refresh = 0;
        page.scroll(&mut phone, refresh_count, distance_a_refresh, |phone| {
            refresh += 1;
            let distance = phone.distance_shown() - distance_before;
            assert_eq!(distance, distance_a_refresh * f64::from(refresh), "refresh {refresh}");
            let differing = phone.difference_from_list_painted();
            assert!(
                differing.is_empty(),
                "the frame of refresh {refresh} differs from its list within {differing:?}"
            );
            // The frame draws all of the one layout.
            let (_, inputs) = phone.list_painted_last();
            let layout_shown = inputs.presented_scroll_state_snapshot.viewport_anchoring_total();
            for tree in [&inputs.visual_context_tree, &inputs.tree_as_layers_are_planned] {
                assert_eq!(
                    PageUnderFoldingHeader::viewport_anchoring_total_of(tree),
                    layout_shown,
                    "refresh {refresh}"
                );
            }
            layouts_shown.push(layout_shown);
        });
    }
    assert_eq!(phone.take_refreshes_without_frame(), []);
    // Each layout comes to show, though frames go on with the one before until its tiles are rastered.
    layouts_shown.dedup();
    assert_eq!(layouts_shown, [0.0, -3.0, -6.0, -9.0, -12.0, -9.0, -6.0, -3.0]);
    assert_eq!(phone.viewport_anchoring_total, 0.0);
    phone.rest_for(3);
    assert_eq!(phone.viewport_anchoring_total_shown(), 0.0);
    phone.assert_latest_frame_is_as_painted_anew("after the finger came to rest");
}

#[test]
fn the_statistics_count_what_the_stacks_of_layouts_take_that_frames_put_off() {
    let mut page = PageUnderFoldingHeader::new();
    let mut phone = Phone::showing(page.laid_out());
    phone.page_asks_for_its_turn();
    page.scroll_down_until_shown(&mut phone, -3.0, |_| {});
    // The page drew the next layout with the frame that showed this one.
    phone.show_layers_overlay(1);
    let mut layout_before = -3.0;
    let (mut tiles_keyed, mut tiles_rastered) = (0, 0);
    page.scroll_down_until_shown(&mut phone, -12.0, |phone| {
        let work = phone.work_of_latest_frame();
        // The frames that put the stack of a layout off do not take its plan into use.
        let layout = phone.viewport_anchoring_total_shown();
        assert_eq!(work.took_plan_into_use, layout != layout_before);
        layout_before = layout;
        // There is the time for four tiles in a refresh, next to the frame as well as in it.
        let rastered_ahead = work.since_frame_before.tiles_rastered_ahead;
        assert!(work.tiles_rastered <= 4 && rastered_ahead <= 4, "{work:?}");
        tiles_keyed += work.cells_binned;
        tiles_rastered += work.tiles_rastered + rastered_ahead;
    });
    assert_eq!(tiles_rastered, tiles_keyed);
    phone.rest_for(20);
    assert_eq!(phone.statistics("missed"), ["0"; 3]);
    // The page gets its turn with the tick whose frame shows its layout.
    assert_eq!(phone.statistics("page ms"), ["3.4/3.4/3.4"; 3]);
}

#[test]
fn boxes_that_a_folding_header_moves_get_no_layers_of_their_own() {
    let laid_out_below_header = |height_of_header: i32| {
        let mut page = PageBuilder::with_content_from(VIEWPORT, PAGE_HEIGHT, height_of_header);
        for part in 0..20 {
            let bounds = IntRect::new(20, height_of_header + 100 + part * 200, 260, 160);
            let card = page.box_to_move_without_a_word(page.document, bounds);
            page.fill(bounds, color_of_part(part + 3), card);
            set_matrix_around_middle(&mut page.tree, card, scale_matrix(0.5, 0.5, 1.0));
        }
        page.finish()
    };
    let mut phone = Phone::showing(laid_out_below_header(60));
    phone.show_layers_overlay(1);
    phone.rest_for(20);
    let layer_count = phone.layer_count();
    for height_of_header in [54, 48, 42, 36] {
        let mut page = laid_out_below_header(height_of_header);
        // The page has the boxes it had.
        Arc::make_mut(&mut page.tree).structural_epoch = phone.page.tree.structural_epoch;
        phone.page = page;
        phone.viewport_anchoring_total = f64::from(height_of_header - 60);
        phone.page_draws();
        phone.rest_for(6);
    }
    phone.rest_for(20);
    assert_eq!(phone.layer_count(), layer_count);
}
