/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use core::ffi::{CStr, c_void};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use libcompositing_rust::display_list::commands::{CanvasId, ImageFrameResourceId, VideoSinkHandle};
use libcompositing_rust::webgl::ImageSource;
use libgfx_rust::{IntRect, IntSize};

use super::host::{
    ContextLoss, ContextOptions, DefaultBuffers, GlFunctionForObject, ImageConversion, ImageConversionOutcome,
    ImageCopy, MappedMemory, PresentOutcome, WebGLHost,
};
use crate::host::WebContentClientId;

thread_local! {
    static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static NEXT_NAME: Cell<u32> = const { Cell::new(1) };
}

pub fn record(call: String) {
    CALLS.with_borrow_mut(|calls| calls.push(call));
}

pub fn take_calls() -> Vec<String> {
    CALLS.take()
}

pub fn next_name() -> u32 {
    NEXT_NAME.replace(NEXT_NAME.get() + 1)
}

pub fn reset() {
    take_calls();
    NEXT_NAME.set(1);
}

pub struct TestMemory {
    data: *mut u8,
    len: usize,
    _storage: Box<[u64]>,
}

impl TestMemory {
    pub fn new(bytes: &[u8]) -> Self {
        let mut storage = vec![0_u64; bytes.len().div_ceil(8)].into_boxed_slice();
        let data = storage.as_mut_ptr().cast::<u8>();
        // SAFETY: The storage has room for the bytes.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()) };
        Self {
            data,
            len: bytes.len(),
            _storage: storage,
        }
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: The storage holds `len` bytes, and nothing else writes them during a test.
        unsafe { ak::slice_from_raw_parts(self.data, self.len) }
    }
}

impl MappedMemory for TestMemory {
    fn as_mut_ptr(&self) -> *mut u8 {
        self.data
    }

    fn len(&self) -> usize {
        self.len
    }
}

/// For memory that a test looks at after the replay was given it.
impl MappedMemory for Rc<TestMemory> {
    fn as_mut_ptr(&self) -> *mut u8 {
        TestMemory::as_mut_ptr(self)
    }

    fn len(&self) -> usize {
        TestMemory::len(self)
    }
}

pub struct FakeHost {
    pub next_canvas_id: Cell<u64>,
    pub defaults: Cell<DefaultBuffers>,
    pub can_copy_images_into_textures: Cell<bool>,
    pub held_video_frame_size: Cell<Option<IntSize>>,
    pub copy_succeeds: Cell<bool>,
    pub conversion: RefCell<Option<ImageConversionOutcome>>,
    pub has_presented_frame: Cell<bool>,
    pub gpu_still_draws_presented_frame: Cell<bool>,
    /// What another thread sends the image to that it converts, where the test has one.
    pub conversion_in_background: RefCell<Option<Receiver<ImageConversionOutcome>>>,
    pub now: Cell<Instant>,
    /// Whether another thread takes the calls that it is given.
    pub has_other_thread: Cell<bool>,
    pub other_thread_calls_gl: Cell<bool>,
    /// How much time goes by each time that something looks at the clock.
    pub time_between_looks_at_clock: Cell<Duration>,
    pub lost_contexts: RefCell<Vec<CanvasId>>,
    pub gpu_was_reset: Cell<bool>,
    pub can_antialias: Cell<bool>,
    pub needs_lost_contexts_gone: Cell<bool>,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self {
            next_canvas_id: Cell::new(1),
            defaults: Cell::new(DefaultBuffers {
                framebuffer: 100,
                renderbuffer: 200,
                resolve_framebuffer: 0,
            }),
            can_copy_images_into_textures: Cell::new(false),
            held_video_frame_size: Cell::new(None),
            copy_succeeds: Cell::new(true),
            conversion: RefCell::new(None),
            has_presented_frame: Cell::new(false),
            gpu_still_draws_presented_frame: Cell::new(false),
            conversion_in_background: RefCell::new(None),
            now: Cell::new(Instant::now()),
            has_other_thread: Cell::new(false),
            other_thread_calls_gl: Cell::new(false),
            time_between_looks_at_clock: Cell::new(Duration::ZERO),
            lost_contexts: RefCell::new(Vec::new()),
            gpu_was_reset: Cell::new(false),
            can_antialias: Cell::new(true),
            needs_lost_contexts_gone: Cell::new(false),
        }
    }
}

impl WebGLHost for FakeHost {
    type VideoFrame = u64;
    type Image = u64;

    fn gl_proc_address(&self, _: &CStr) -> *const c_void {
        core::ptr::null()
    }

    fn allocate_canvas_id(&self) -> CanvasId {
        CanvasId(self.next_canvas_id.replace(self.next_canvas_id.get() + 1))
    }

    fn create_webgl_context(&self, client: WebContentClientId, canvas_id: CanvasId, options: ContextOptions) -> bool {
        record(format!(
            "host.create({}, {}, {}x{})",
            client.0, canvas_id.0, options.size.width, options.size.height
        ));
        (self.can_antialias.get() || !options.antialias)
            && (!self.needs_lost_contexts_gone.get() || self.lost_contexts.borrow().is_empty())
    }

    fn destroy_webgl_context(&self, client: WebContentClientId, canvas_id: CanvasId) {
        record(format!("host.destroy({}, {})", client.0, canvas_id.0));
        self.lost_contexts.borrow_mut().retain(|&lost| lost != canvas_id);
    }

    fn make_webgl_context_current(&self, _: WebContentClientId, _: CanvasId) -> DefaultBuffers {
        assert!(!self.other_thread_calls_gl.get(), "nothing waits for the other thread");
        record("host.make_current".into());
        self.defaults.get()
    }

    fn call_gl_on_other_thread(
        &self,
        _: WebContentClientId,
        _: CanvasId,
        function: GlFunctionForObject,
        name: u32,
    ) -> bool {
        if !self.has_other_thread.get() {
            return false;
        }
        record("host.call_on_other_thread".into());
        // SAFETY: The functions of the tests only record that they are called.
        unsafe { function(name) };
        self.other_thread_calls_gl.set(true);
        true
    }

    fn other_thread_calls_gl(&self) -> bool {
        self.other_thread_calls_gl.get()
    }

    fn webgl_context_loss(&self, _: WebContentClientId, canvas_id: CanvasId) -> ContextLoss {
        assert!(!self.other_thread_calls_gl.get(), "no context is current");
        let is_lost = self.lost_contexts.borrow().contains(&canvas_id);
        ContextLoss {
            is_lost,
            is_gpu_reset: is_lost && self.gpu_was_reset.get(),
        }
    }

    fn idle_webgl_context_loss(&self, client: WebContentClientId, canvas_id: CanvasId) -> ContextLoss {
        record(format!("host.check_idle({})", canvas_id.0));
        self.webgl_context_loss(client, canvas_id)
    }

    fn resolve_webgl_drawing_buffer(&self, _: WebContentClientId, _: CanvasId) {
        record("host.resolve".into());
    }

    fn set_webgl_drawing_buffer_size(&self, _: WebContentClientId, _: CanvasId, size: IntSize) {
        record(format!("host.set_size({}x{})", size.width, size.height));
    }

    fn present_webgl_context(
        &self,
        _: WebContentClientId,
        _: CanvasId,
        preserve_drawing_buffer: bool,
        show_presented_frame: bool,
    ) -> PresentOutcome {
        record(format!(
            "host.present({preserve_drawing_buffer}, {show_presented_frame})"
        ));
        if show_presented_frame && self.has_presented_frame.get() {
            return PresentOutcome::ShowedPresentedFrame;
        }
        self.has_presented_frame.set(true);
        if self.gpu_still_draws_presented_frame.get() {
            return PresentOutcome::PresentedOnceDrawn;
        }
        PresentOutcome::Presented
    }

    unsafe fn read_back_webgl_drawing_buffer(
        &self,
        _: WebContentClientId,
        _: CanvasId,
        from_presented_frame: bool,
        rect: IntRect,
        _: *mut u8,
        _: usize,
    ) -> Option<IntSize> {
        record(format!("host.read_back({from_presented_frame})"));
        Some(IntSize {
            width: rect.width,
            height: rect.height,
        })
    }

    fn webgl_can_copy_images_into_textures(&self, _: WebContentClientId, _: CanvasId) -> bool {
        record("host.can_copy".into());
        self.can_copy_images_into_textures.get()
    }

    fn held_video_frame(
        &self,
        _: WebContentClientId,
        sink_handle: VideoSinkHandle,
        generation: u64,
    ) -> Option<(u64, IntSize)> {
        record(format!("host.held_video_frame({}, {generation})", sink_handle.0));
        self.held_video_frame_size.get().map(|size| (sink_handle.0, size))
    }

    fn canvas_2d_image(&self, _: WebContentClientId, canvas_id: CanvasId) -> Option<(u64, IntSize)> {
        record(format!("host.canvas_2d_image({})", canvas_id.0));
        Some((canvas_id.0, IntSize { width: 2, height: 2 }))
    }

    fn video_frame_image(&self, frame: &u64) -> Option<u64> {
        record(format!("host.video_frame_image({frame})"));
        Some(*frame)
    }

    fn copy_image_into_bound_texture(&self, _: WebContentClientId, _: CanvasId, image: &u64, copy: ImageCopy) -> bool {
        record(format!("host.copy({image}, {}x{})", copy.size.width, copy.size.height));
        self.copy_succeeds.get()
    }

    fn convert_image_source(
        &self,
        _: WebContentClientId,
        source: ImageSource,
        conversion: ImageConversion,
    ) -> ImageConversionOutcome {
        record(format!("host.convert({source:?}, {:?})", conversion.export_format));
        self.conversion
            .take()
            .expect("the test sets up what the conversion answers")
    }

    fn convert_image_frame_in_background(
        &self,
        _: WebContentClientId,
        image_frame_id: ImageFrameResourceId,
        conversion: ImageConversion,
    ) -> Option<Receiver<ImageConversionOutcome>> {
        let receiver = self.conversion_in_background.take()?;
        record(format!(
            "host.convert_in_background({}, {:?})",
            image_frame_id.0, conversion.export_format
        ));
        Some(receiver)
    }

    fn now(&self) -> Instant {
        self.now
            .replace(self.now.get() + self.time_between_looks_at_clock.get())
    }
}
