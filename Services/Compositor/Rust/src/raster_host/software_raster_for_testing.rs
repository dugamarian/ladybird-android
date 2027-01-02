/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A raster host that paints into memory, so that tests can present whole frames of a context and look at their pixels
//! without Skia or a GPU. It paints what those tests record, without antialiasing: rects and rounded rects of one
//! color, clips to rects, rounded rects and paths, groups that have an opacity, multiply or blur, and backdrop filters.
//! It aborts at anything else. It also counts what a frame asked of it, such as the pixels of the layers it opened,
//! which on a GPU cost memory and fill.
//!
//! Each pixel is painted from what its center lies in. Content at whole device pixels so comes out the same whether it
//! is painted straight into a frame or into a tile that the frame then shows.

use super::{
    FfiConvertedPixels, FfiCppObject, FfiDrawnResources, FfiImageConversion, FfiImageConversionOutcome,
    FfiImageFrameContent, FfiImageSource, FfiRasterHost, FfiSharedMemoryMapper, FfiWindowServerGpuDevice, NativeHandle,
    PaintingResources, RasterHost, SurfaceBlend, SurfaceSampling,
};
use crate::backing_stores::{FfiNewStore, StoreKind};
use crate::core::video_sinks::VideoSinks;
use crate::surfaces::painting_surface::{
    PaintingSurface, PixelRange, TargetState, compositor_painting_surface_create,
    compositor_painting_surface_skia_surface,
};
use crate::surfaces::presentable_surface::PresentableSurface;
use crate::webgl::host::{ContextLoss, ContextOptions, DefaultBuffers, ImageCopy, PresentOutcome};
use libcompositing_rust::display_list::commands::{CanvasId, ClipMode, ImageFrameResourceId, ReplayClip, ReplayLayer};
use libcompositing_rust::host::{
    CanvasAtStart, FfiImageSource as FfiPaintedImageSource, FfiPaint, FfiRasterPainter, FfiShape, GlyphRunDraw,
    ImageDraw, ImageSourceKind, PaintSourceKind, RasterDraw, RoundedRect, ShapeKind, Stroke, SurfaceDraw,
};
use libcompositing_rust::ipc_types::Web_Bindings_PredefinedColorSpace;
use libgfx_rust::filter::Filter;
use libgfx_rust::path::ffi::PathGeometryData;
use libgfx_rust::path::{Path, PathVerb};
use libgfx_rust::{
    AffineTransform, Color, CompositingAndBlendingOperator, CornerRadii, FloatMatrix4x4, FloatPoint, FloatRect,
    FloatSize, FloatVector3, IntPoint, IntRect, IntSize, WindingRule, affine_to_matrix, enclosing_int_rect,
    multiply_affine,
};
use libmedia_rust::video_frame::VideoFrame;
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::rc::Rc;

/// Red, green, blue and alpha, the colors multiplied by the alpha.
type Pixel = [f32; 4];

const TRANSPARENT_PIXEL: Pixel = [0.0; 4];
/// What a backdrop filter reads where it must read nothing, so that a test sees that it did.
const PIXEL_NO_FILTER_MAY_READ: Pixel = [1.0, 0.0, 1.0, 1.0];

/// What the raster host was asked to do since a test last took the counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RasterWork {
    pub(crate) surfaces_made: u64,
    pub(crate) pixels_of_surfaces_made: u64,
    pub(crate) pixels_cleared: u64,
    pub(crate) pixels_filled: u64,
    pub(crate) pixels_drawn_from_surfaces: u64,
    pub(crate) layers_opened: u64,
    /// The pixels of the surfaces a painter opens for layers.
    pub(crate) pixels_of_layers: u64,
    pub(crate) backdrops_filtered: u64,
    /// The pixels of the filtered backdrops that show.
    pub(crate) pixels_of_filtered_backdrops: u64,
}

thread_local! {
    static PAINTS_PIXELS: Cell<bool> = const { Cell::new(true) };
    static DISPLAY_TICK_IS_REQUESTED: Cell<bool> = const { Cell::new(false) };
    static WORK: Cell<RasterWork> = const { Cell::new(RasterWork {
        surfaces_made: 0,
        pixels_of_surfaces_made: 0,
        pixels_cleared: 0,
        pixels_filled: 0,
        pixels_drawn_from_surfaces: 0,
        layers_opened: 0,
        pixels_of_layers: 0,
        backdrops_filtered: 0,
        pixels_of_filtered_backdrops: 0,
    }) };
}

pub(crate) fn take_work() -> RasterWork {
    WORK.take()
}

/// Whether a tick of the display was asked for since a test last took the request.
pub(crate) fn take_request_for_display_tick() -> bool {
    DISPLAY_TICK_IS_REQUESTED.take()
}

/// Has the raster hosts of the thread only count what they are asked to do from now on, for a test that measures the
/// frames of a large viewport and looks at none of their pixels.
pub(crate) fn only_count_work() {
    PAINTS_PIXELS.set(false);
}

fn count_work(count: impl FnOnce(&mut RasterWork)) {
    let mut work = WORK.get();
    count(&mut work);
    WORK.set(work);
}

fn area_of(rect: IntRect) -> u64 {
    rect.width.max(0) as u64 * rect.height.max(0) as u64
}

fn premultiplied(color: Color, opacity: f32) -> Pixel {
    let alpha = f32::from(color.alpha()) / 255.0 * opacity;
    let channel = |channel: u8| f32::from(channel) / 255.0 * alpha;
    [
        channel(color.red()),
        channel(color.green()),
        channel(color.blue()),
        alpha,
    ]
}

fn source_over(source: Pixel, below: Pixel) -> Pixel {
    std::array::from_fn(|channel| source[channel] + below[channel] * (1.0 - source[3]))
}

fn multiplied_with(source: Pixel, below: Pixel) -> Pixel {
    std::array::from_fn(|channel| {
        source[channel] * below[channel] + source[channel] * (1.0 - below[3]) + below[channel] * (1.0 - source[3])
    })
}

/// The pixels of a surface, or of a layer a painter opened, at the rect of the surface they are of.
pub(crate) struct Bitmap {
    rect: IntRect,
    pixels: Vec<Pixel>,
}

impl Bitmap {
    fn transparent(rect: IntRect) -> Self {
        let pixel_count = if PAINTS_PIXELS.get() { area_of(rect) as usize } else { 0 };
        Self {
            rect,
            pixels: vec![TRANSPARENT_PIXEL; pixel_count],
        }
    }

    pub(crate) fn rect(&self) -> IntRect {
        self.rect
    }

    fn index_of(&self, x: i32, y: i32) -> usize {
        (y - self.rect.y) as usize * self.rect.width as usize + (x - self.rect.x) as usize
    }

    pub(crate) fn pixel_at(&self, x: i32, y: i32) -> Pixel {
        self.pixels[self.index_of(x, y)]
    }

    fn row_within(&mut self, y: i32, left: i32, right: i32) -> &mut [Pixel] {
        let start = self.index_of(left, y);
        &mut self.pixels[start..start + (right - left) as usize]
    }
}

/// A rect or rounded rect, in device pixels or in the coordinates that a matrix maps to these.
#[derive(Clone, Copy, Debug)]
struct DeviceShape {
    rect: FloatRect,
    /// Clockwise from the top left corner.
    corner_radii: [FloatSize; 4],
}

impl DeviceShape {
    fn of(rect: FloatRect, corner_radii: [FloatSize; 4], matrix: AffineTransform) -> Self {
        let (scale_x, scale_y) = (matrix.a().abs(), matrix.d().abs());
        Self {
            rect: matrix.map_rect(rect),
            corner_radii: corner_radii.map(|radius| FloatSize {
                width: radius.width * scale_x,
                height: radius.height * scale_y,
            }),
        }
    }

    fn is_rect(&self) -> bool {
        self.corner_radii
            .iter()
            .all(|radius| radius.width <= 0.0 || radius.height <= 0.0)
    }

    /// The device pixels whose centers the rect of the shape holds.
    fn pixels(&self) -> IntRect {
        let first_center_from = |edge: f32| (edge - 0.5).ceil() as i32;
        let (left, top) = (first_center_from(self.rect.x), first_center_from(self.rect.y));
        let (right, bottom) = (
            first_center_from(self.rect.right()),
            first_center_from(self.rect.bottom()),
        );
        IntRect::new(left, top, (right - left).max(0), (bottom - top).max(0))
    }

    /// Whether the shape holds a point that its rect holds.
    fn holds_point_within_rect(&self, x: f64, y: f64) -> bool {
        let [top_left, top_right, bottom_right, bottom_left] = self.corner_radii;
        let rounds_off = |radius: FloatSize, from_side: f64, from_end: f64| {
            let (width, height) = (f64::from(radius.width), f64::from(radius.height));
            if from_side >= width || from_end >= height {
                return false;
            }
            let (across, along) = ((width - from_side) / width, (height - from_end) / height);
            across * across + along * along > 1.0
        };
        let (from_left, from_right) = (x - f64::from(self.rect.x), f64::from(self.rect.right()) - x);
        let (from_top, from_bottom) = (y - f64::from(self.rect.y), f64::from(self.rect.bottom()) - y);
        !(rounds_off(top_left, from_left, from_top)
            || rounds_off(top_right, from_right, from_top)
            || rounds_off(bottom_right, from_right, from_bottom)
            || rounds_off(bottom_left, from_left, from_bottom))
    }

    fn holds_point(&self, x: f64, y: f64) -> bool {
        (f64::from(self.rect.x)..f64::from(self.rect.right())).contains(&x)
            && (f64::from(self.rect.y)..f64::from(self.rect.bottom())).contains(&y)
            && self.holds_point_within_rect(x, y)
    }

    /// Whether the shape holds the center of a pixel that its rect holds the center of.
    fn holds_pixel_within_rect(&self, x: i32, y: i32) -> bool {
        self.holds_point_within_rect(f64::from(x) + 0.5, f64::from(y) + 0.5)
    }

    fn holds_pixel(&self, x: i32, y: i32) -> bool {
        self.pixels().contains_point(IntPoint { x, y }) && self.holds_pixel_within_rect(x, y)
    }
}

fn part_of_pixel_within(rect: FloatRect, x: i32, y: i32) -> f32 {
    let part_of_side = |start: i32, from: f32, to: f32| (to.min(start as f32 + 1.0) - from.max(start as f32)).max(0.0);
    part_of_side(x, rect.x, rect.right()) * part_of_side(y, rect.y, rect.bottom())
}

fn sizes_of_corner_radii(radii: CornerRadii) -> [FloatSize; 4] {
    [radii.top_left, radii.top_right, radii.bottom_right, radii.bottom_left].map(|radius| FloatSize {
        width: radius.horizontal_radius as f32,
        height: radius.vertical_radius as f32,
    })
}

/// The lines around what a path fills, in the coordinates of the path, its curves in lines too short to tell apart.
fn lines_around(path: &PathGeometryData) -> Vec<[(f64, f64); 2]> {
    const LINES_ALONG_A_CURVE: i32 = 64;
    // SAFETY: The replay lends the path for the call that clips to it.
    let (verbs, points, conic_weights) = unsafe {
        (
            ak::slice_from_raw_parts(path.verbs, path.verb_count),
            ak::slice_from_raw_parts(path.points, path.point_count),
            ak::slice_from_raw_parts(path.conic_weights, path.conic_weight_count),
        )
    };
    let mut points = points.iter().map(|point| (f64::from(point.x), f64::from(point.y)));
    let mut next_point = || points.next().expect("a path has the points of its verbs");
    let mut conic_weights = conic_weights.iter().copied().map(f64::from);
    let mut lines = Vec::new();
    let mut start_of_contour = (0.0, 0.0);
    let mut current = start_of_contour;
    for &verb in verbs {
        match PathVerb::from_u8(verb).expect("a path has verbs that are known") {
            PathVerb::Move => {
                lines.push([current, start_of_contour]);
                start_of_contour = next_point();
                current = start_of_contour;
            }
            PathVerb::Line => {
                let end = next_point();
                lines.push([current, end]);
                current = end;
            }
            PathVerb::Conic => {
                let (start, control, end) = (current, next_point(), next_point());
                let weight = conic_weights.next().expect("a conic has a weight");
                for line in 1..=LINES_ALONG_A_CURVE {
                    let to = f64::from(line) / f64::from(LINES_ALONG_A_CURVE);
                    let parts = [(1.0 - to) * (1.0 - to), 2.0 * weight * to * (1.0 - to), to * to];
                    let mixed = |of_start: f64, of_control: f64, of_end: f64| {
                        (parts[0] * of_start + parts[1] * of_control + parts[2] * of_end) / parts.iter().sum::<f64>()
                    };
                    let point = (mixed(start.0, control.0, end.0), mixed(start.1, control.1, end.1));
                    lines.push([current, point]);
                    current = point;
                }
            }
            PathVerb::Close => {
                lines.push([current, start_of_contour]);
                current = start_of_contour;
            }
            verb => panic!("tests clip to no path with a {verb:?}"),
        }
    }
    lines.push([current, start_of_contour]);
    lines
}

/// The device pixels of a rect whose centers a path or a rounded rect holds. The centers are mapped to the coordinates
/// of the shape and not the shape to the pixels, whose rounding would depend on where the surface is that is drawn into.
struct PixelsWithinShape {
    rect: IntRect,
    are_within: Vec<bool>,
}

impl PixelsWithinShape {
    /// What a scale and a translation along one axis map to the center of a pixel.
    fn mapped_to_center_of(pixel: i32, scale: f32, translation: f32) -> f64 {
        (f64::from(pixel) + 0.5 - f64::from(translation)) / f64::from(scale)
    }

    fn of_rounded_rect(rect: IntRect, rounded_rect: &DeviceShape, matrix: AffineTransform) -> Self {
        let are_within = (rect.y..rect.bottom())
            .flat_map(|y| (rect.x..rect.right()).map(move |x| (x, y)))
            .map(|(x, y)| {
                rounded_rect.holds_point(
                    Self::mapped_to_center_of(x, matrix.a(), matrix.e()),
                    Self::mapped_to_center_of(y, matrix.d(), matrix.f()),
                )
            })
            .collect();
        Self { rect, are_within }
    }

    fn of_path(rect: IntRect, path: &PathGeometryData, winding_rule: WindingRule, matrix: AffineTransform) -> Self {
        let lines = lines_around(path);
        let mut are_within = Vec::new();
        for y in rect.y..rect.bottom() {
            let y = Self::mapped_to_center_of(y, matrix.d(), matrix.f());
            let crossings: Vec<(f64, i32)> = lines
                .iter()
                .filter_map(|&[from, to]| {
                    let (upper, lower, turn) = if from.1 < to.1 { (from, to, 1) } else { (to, from, -1) };
                    let part = (y - upper.1) / (lower.1 - upper.1);
                    (upper.1 <= y && y < lower.1).then_some((upper.0 + part * (lower.0 - upper.0), turn))
                })
                .collect();
            are_within.extend((rect.x..rect.right()).map(|x| {
                let x = Self::mapped_to_center_of(x, matrix.a(), matrix.e());
                let turns: i32 = crossings
                    .iter()
                    .filter(|(crossing, _)| *crossing <= x)
                    .map(|(_, turn)| turn)
                    .sum();
                match winding_rule {
                    WindingRule::Nonzero => turns != 0,
                    WindingRule::EvenOdd => turns % 2 != 0,
                }
            }));
        }
        Self { rect, are_within }
    }

    fn holds_pixel(&self, x: i32, y: i32) -> bool {
        self.rect.contains_point(IntPoint { x, y })
            && self.are_within[(y - self.rect.y) as usize * self.rect.width as usize + (x - self.rect.x) as usize]
    }
}

/// The device pixels that can be painted: those of a rect, less those that some shape rounds off or cuts out and those
/// past some path or some rounded rect that need not be at whole pixels.
#[derive(Clone)]
struct DeviceClip {
    bounds: IntRect,
    shapes_and_modes: Vec<(DeviceShape, ClipMode)>,
    pixels_within_shapes: Vec<Rc<PixelsWithinShape>>,
}

impl DeviceClip {
    fn within(bounds: IntRect) -> Self {
        Self {
            bounds,
            shapes_and_modes: Vec::new(),
            pixels_within_shapes: Vec::new(),
        }
    }

    fn cut(&mut self, shape: DeviceShape, mode: ClipMode) {
        if mode == ClipMode::Intersect {
            self.bounds = self.bounds.intersected(shape.pixels());
            if shape.is_rect() {
                return;
            }
        }
        self.shapes_and_modes.push((shape, mode));
    }

    fn cut_to_rounded_rect(&mut self, rounded_rect: &RoundedRect, matrix: AffineTransform) {
        let &RoundedRect { rect, corner_radii } = rounded_rect;
        self.bounds = self.bounds.intersected(enclosing_int_rect(matrix.map_rect(rect)));
        if PAINTS_PIXELS.get() {
            let shape = DeviceShape { rect, corner_radii };
            let pixels = PixelsWithinShape::of_rounded_rect(self.bounds, &shape, matrix);
            self.pixels_within_shapes.push(Rc::new(pixels));
        }
    }

    fn cut_to_path(&mut self, path: &PathGeometryData, winding_rule: WindingRule, matrix: AffineTransform) {
        // SAFETY: The replay lends the path for the call that clips to it.
        let points = unsafe { ak::slice_from_raw_parts(path.points, path.point_count) };
        // A curve stays between its points.
        let edge = |of: fn(&FloatPoint) -> f32, outermost: fn(f32, f32) -> f32| {
            points.iter().map(of).reduce(outermost).unwrap_or_default()
        };
        let (left, top) = (edge(|point| point.x, f32::min), edge(|point| point.y, f32::min));
        let (right, bottom) = (edge(|point| point.x, f32::max), edge(|point| point.y, f32::max));
        let bounds_of_path = matrix.map_rect(FloatRect::new(left, top, right - left, bottom - top));
        self.bounds = self.bounds.intersected(enclosing_int_rect(bounds_of_path));
        if PAINTS_PIXELS.get() {
            let pixels = PixelsWithinShape::of_path(self.bounds, path, winding_rule, matrix);
            self.pixels_within_shapes.push(Rc::new(pixels));
        }
    }

    fn holds_pixel_within_bounds(&self, x: i32, y: i32) -> bool {
        self.shapes_and_modes
            .iter()
            .all(|(shape, mode)| shape.holds_pixel(x, y) == (*mode == ClipMode::Intersect))
            && self.pixels_within_shapes.iter().all(|pixels| pixels.holds_pixel(x, y))
    }
}

struct SavedState {
    matrix: AffineTransform,
    clip: DeviceClip,
    opacity_of_single_draw: f32,
    opened_layer: bool,
}

/// A layer that is composited into what is below it once it is popped.
struct OpenLayer {
    bitmap: Bitmap,
    opacity: f32,
    blend_mode: CompositingAndBlendingOperator,
    /// How far the blur of the layer reads around each pixel, where it has one.
    reach_of_blur: Option<IntSize>,
}

/// What one painting draws through, which `begin_painting` makes.
struct Canvas {
    surface: *mut Bitmap,
    layers: Vec<OpenLayer>,
    matrix: AffineTransform,
    clip: DeviceClip,
    /// The opacity of the layer that was not opened, as it only fades one draw.
    opacity_of_single_draw: f32,
    saved: Vec<SavedState>,
}

impl Canvas {
    fn of_surface(surface: *mut Bitmap, state: &TargetState) -> Self {
        // SAFETY: The surface outlives the painting, during which nothing else reads or writes its pixels.
        let rect_of_surface = unsafe { (*surface).rect };
        Self {
            surface,
            layers: Vec::new(),
            matrix: matrix_of(state),
            clip: DeviceClip::within(state.device_clip.intersected(rect_of_surface)),
            opacity_of_single_draw: 1.0,
            saved: Vec::new(),
        }
    }

    fn target(&mut self) -> &mut Bitmap {
        match self.layers.last_mut() {
            Some(layer) => &mut layer.bitmap,
            // SAFETY: See `of_surface`.
            None => unsafe { &mut *self.surface },
        }
    }

    fn save(&mut self, opened_layer: bool) {
        self.saved.push(SavedState {
            matrix: self.matrix,
            clip: self.clip.clone(),
            opacity_of_single_draw: self.opacity_of_single_draw,
            opened_layer,
        });
    }

    fn cut_clip(&mut self, rect: FloatRect, corner_radii: [FloatSize; 4], mode: ClipMode) {
        self.clip.cut(DeviceShape::of(rect, corner_radii, self.matrix), mode);
    }

    /// Paints each pixel the clip and `within` hold with what `paint` makes of it, given what is below it.
    fn paint_pixels(&mut self, within: IntRect, mut paint: impl FnMut(i32, i32, Pixel) -> Option<Pixel>) -> u64 {
        let clip = self.clip.clone();
        let bounds = clip.bounds.intersected(within).intersected(self.target().rect);
        if !PAINTS_PIXELS.get() {
            return area_of(bounds);
        }
        let target = self.target();
        let mut painted_count = 0;
        for y in bounds.y..bounds.bottom() {
            let row = target.row_within(y, bounds.x, bounds.right());
            for (x, pixel) in (bounds.x..bounds.right()).zip(row) {
                if clip.holds_pixel_within_bounds(x, y)
                    && let Some(painted) = paint(x, y, *pixel)
                {
                    *pixel = painted;
                    painted_count += 1;
                }
            }
        }
        painted_count
    }

    fn fill(&mut self, shape: &FfiShape<'_>, paint: &FfiPaint<'_>) {
        assert!(
            paint.source_kind == PaintSourceKind::Color
                && matches!(
                    paint.compositing_and_blending_operator,
                    CompositingAndBlendingOperator::Normal | CompositingAndBlendingOperator::SourceOver
                )
                && paint.blur_sigma == 0.0
                && paint.filter_bytes.as_slice().is_empty(),
            "tests paint shapes of one color"
        );
        if shape.kind == ShapeKind::Path {
            let path = Path::from_serialized_bytes(shape.path_bytes.as_slice());
            self.save(false);
            self.clip
                .cut_to_path(&path.geometry_data(), shape.winding_rule, self.matrix);
            self.fill(&FfiShape::default(), paint);
            self.pop();
            return;
        }
        let color = premultiplied(paint.color, paint.opacity * self.opacity_of_single_draw);
        let shape = match shape.kind {
            ShapeKind::EverythingInsideClip => None,
            ShapeKind::Rect => Some(DeviceShape::of(shape.rect, Default::default(), self.matrix)),
            ShapeKind::RoundedRect => Some(DeviceShape::of(
                shape.rounded_rect.rect,
                shape.rounded_rect.corner_radii,
                self.matrix,
            )),
            kind => panic!("tests fill no {kind:?}"),
        };
        let is_rect = shape.is_none_or(|shape| shape.is_rect());
        // Of the edges that a painter antialiases, those of rects are the ones that tests look at.
        if let Some(rect) = shape.filter(|_| is_rect && paint.anti_aliased).map(|shape| shape.rect) {
            let filled = self.paint_pixels(enclosing_int_rect(rect), |x, y, below| {
                let filled = source_over(color, below);
                let coverage = part_of_pixel_within(rect, x, y);
                Some(std::array::from_fn(|channel| {
                    below[channel] * (1.0 - coverage) + filled[channel] * coverage
                }))
            });
            count_work(|work| work.pixels_filled += filled);
            return;
        }
        let within = shape.map_or(self.clip.bounds, |shape| shape.pixels());
        let filled = self.paint_pixels(within, |x, y, below| {
            (is_rect || shape.is_some_and(|shape| shape.holds_pixel_within_rect(x, y)))
                .then(|| source_over(color, below))
        });
        count_work(|work| work.pixels_filled += filled);
    }

    fn draw_bitmap(
        &mut self,
        source: &Bitmap,
        source_rect: IntRect,
        target_rect: IntRect,
        blend: SurfaceBlend,
        sampling: SurfaceSampling,
        opacity: f32,
    ) {
        let opacity = opacity * self.opacity_of_single_draw;
        let target_shape = DeviceShape::of(target_rect.to_float(), Default::default(), self.matrix);
        let (target, source_rect) = (target_shape.rect, source_rect.to_float());
        let scale_x = source_rect.width / target.width;
        let scale_y = source_rect.height / target.height;
        let (left, right) = (source_rect.x as i32, source_rect.right() as i32 - 1);
        let (top, bottom) = (source_rect.y as i32, source_rect.bottom() as i32 - 1);
        let read = |x: i32, y: i32| source.pixel_at(x.clamp(left, right), y.clamp(top, bottom));
        let drawn = self.paint_pixels(target_shape.pixels(), |x, y, below| {
            let source_x = source_rect.x + (x as f32 + 0.5 - target.x) * scale_x;
            let source_y = source_rect.y + (y as f32 + 0.5 - target.y) * scale_y;
            let sample = match sampling {
                SurfaceSampling::Nearest => read(source_x.floor() as i32, source_y.floor() as i32),
                SurfaceSampling::Linear => {
                    let (x, y) = (source_x - 0.5, source_y - 0.5);
                    let (x_whole, y_whole) = (x.floor(), y.floor());
                    let (x_part, y_part) = (x - x_whole, y - y_whole);
                    let (x, y) = (x_whole as i32, y_whole as i32);
                    let between = |from: Pixel, to: Pixel, part: f32| -> Pixel {
                        std::array::from_fn(|channel| from[channel] * (1.0 - part) + to[channel] * part)
                    };
                    between(
                        between(read(x, y), read(x + 1, y), x_part),
                        between(read(x, y + 1), read(x + 1, y + 1), x_part),
                        y_part,
                    )
                }
            };
            Some(match blend {
                SurfaceBlend::Source => sample,
                SurfaceBlend::SourceOver => source_over(sample.map(|channel| channel * opacity), below),
            })
        });
        count_work(|work| work.pixels_drawn_from_surfaces += drawn);
    }

    fn push_layer(&mut self, layer: &ReplayLayer) {
        assert!(
            matches!(
                layer.blend_mode,
                CompositingAndBlendingOperator::Normal | CompositingAndBlendingOperator::Multiply
            ) && !layer.shadow_color.has_value
                && !layer.is_masked,
            "tests open layers that have an opacity, multiply, blur and filter their backdrop"
        );
        if layer.fades_single_draw {
            self.save(false);
            self.opacity_of_single_draw = layer.opacity;
            return;
        }
        let reach_of_blur = (layer.filter_bytes_size != 0).then(|| {
            // SAFETY: The replay lends the bytes for the call.
            let bytes = unsafe { ak::slice_from_raw_parts(layer.filter_bytes, layer.filter_bytes_size) };
            match Filter::deserialize(bytes) {
                Some(Filter::Blur {
                    radius_x,
                    radius_y,
                    input: None,
                    ..
                }) => reach_of_blur(radius_x, radius_y, self.matrix.a().abs()),
                _ => panic!("tests filter layers with blurs alone"),
            }
        });
        let backdrop = (layer.backdrop_filter_bytes_size != 0).then(|| self.filtered_backdrop_of(layer));
        if layer.draws_content_onto_canvas_below {
            if let Some((region, filtered)) = &backdrop {
                self.paint_pixels(filtered.rect, |x, y, below| {
                    region
                        .holds_pixel_within_rect(x, y)
                        .then(|| source_over(filtered.pixel_at(x, y), below))
                });
            }
            self.save(false);
            return;
        }

        let mut bounds = self.clip.bounds;
        if let Some(reach) = reach_of_blur {
            bounds = bounds.inflated_edges(reach.height, reach.width, reach.height, reach.width);
        }
        // SkiaPainter gives a layer that filters its backdrop no bounds.
        if backdrop.is_none()
            && let Some(content_bounds) = layer.content_bounds.get()
        {
            bounds = bounds.intersected(enclosing_int_rect(self.matrix.map_rect(content_bounds)));
        }
        let mut bitmap = Bitmap::transparent(bounds);
        if let Some((region, filtered)) = &backdrop
            && PAINTS_PIXELS.get()
        {
            let shown = filtered.rect.intersected(bounds);
            for y in shown.y..shown.bottom() {
                let row = bitmap.row_within(y, shown.x, shown.right());
                for (x, pixel) in (shown.x..shown.right()).zip(row) {
                    if region.holds_pixel_within_rect(x, y) {
                        *pixel = filtered.pixel_at(x, y);
                    }
                }
            }
        }
        count_work(|work| {
            work.layers_opened += 1;
            work.pixels_of_layers += area_of(bounds);
        });
        self.save(true);
        self.clip = DeviceClip::within(bounds);
        self.layers.push(OpenLayer {
            bitmap,
            opacity: layer.opacity,
            blend_mode: layer.blend_mode,
            reach_of_blur,
        });
    }

    /// The region a layer filters the backdrop in, and the filtered backdrop where the region and the clip hold it.
    fn filtered_backdrop_of(&mut self, layer: &ReplayLayer) -> (DeviceShape, Bitmap) {
        // SAFETY: The replay lends the bytes for the call.
        let bytes = unsafe { ak::slice_from_raw_parts(layer.backdrop_filter_bytes, layer.backdrop_filter_bytes_size) };
        let filter = Filter::deserialize(bytes).expect("a layer holds a filter that was serialized");
        let region = DeviceShape::of(
            layer.backdrop_region.to_float(),
            sizes_of_corner_radii(layer.backdrop_corner_radii),
            self.matrix,
        );
        let scale = self.matrix.a();
        let shown = region.pixels().intersected(self.clip.bounds);
        let edge = layer
            .backdrop_blur_edge
            .get()
            .map(|edge| enclosing_int_rect(self.matrix.map_rect(edge)).intersected(self.target().rect));
        let base_color = premultiplied(layer.backdrop_base_color, 1.0);
        let target = &*self.target();
        let read = |x: i32, y: i32| {
            if target.rect.contains_point(IntPoint { x, y }) {
                source_over(target.pixel_at(x, y), base_color)
            } else {
                base_color
            }
        };
        let filtered = if PAINTS_PIXELS.get() {
            filtered_within(&filter, scale, shown, edge, &read)
        } else {
            Bitmap::transparent(shown)
        };
        count_work(|work| {
            work.backdrops_filtered += 1;
            work.pixels_of_filtered_backdrops += area_of(shown);
        });
        (region, filtered)
    }

    fn pop(&mut self) {
        let saved = self.saved.pop().expect("each pop undoes a push");
        let layer = saved
            .opened_layer
            .then(|| self.layers.pop().expect("the layer that the push opened"));
        self.matrix = saved.matrix;
        self.clip = saved.clip;
        self.opacity_of_single_draw = saved.opacity_of_single_draw;
        let Some(OpenLayer {
            mut bitmap,
            opacity,
            blend_mode,
            reach_of_blur,
        }) = layer
        else {
            return;
        };
        if let Some(reach) = reach_of_blur.filter(|_| PAINTS_PIXELS.get()) {
            let shown = bitmap
                .rect
                .inflated_edges(reach.height, reach.width, reach.height, reach.width)
                .intersected(self.clip.bounds);
            bitmap = blurred_within(shown, reach, None, &|x, y| {
                if bitmap.rect.contains_point(IntPoint { x, y }) {
                    bitmap.pixel_at(x, y)
                } else {
                    TRANSPARENT_PIXEL
                }
            });
        }
        let blend = match blend_mode {
            CompositingAndBlendingOperator::Multiply => multiplied_with,
            _ => source_over,
        };
        self.paint_pixels(bitmap.rect, |x, y, below| {
            Some(blend(bitmap.pixel_at(x, y).map(|channel| channel * opacity), below))
        });
    }
}

/// How far a blur reads around each pixel, which it averages the pixels within here: three of its deviations.
fn reach_of_blur(radius_x: f32, radius_y: f32, scale: f32) -> IntSize {
    IntSize {
        width: (3.0 * radius_x * scale).ceil() as i32,
        height: (3.0 * radius_y * scale).ceil() as i32,
    }
}

/// The filter's output over the pixels of `shown`, whose blurs mirror at the edges of `edge` where it has one.
fn filtered_within(
    filter: &Filter,
    scale: f32,
    shown: IntRect,
    edge: Option<IntRect>,
    read: &dyn Fn(i32, i32) -> Pixel,
) -> Bitmap {
    let mut filtered = Bitmap::transparent(shown);
    let mut set_each = |output: &dyn Fn(i32, i32) -> Pixel| {
        for y in shown.y..shown.bottom() {
            let row = filtered.row_within(y, shown.x, shown.right());
            for (x, pixel) in (shown.x..shown.right()).zip(row) {
                *pixel = output(x, y);
            }
        }
    };
    match filter {
        Filter::Blur {
            radius_x,
            radius_y,
            mirrors_at_backdrop_edge,
            input: None,
        } => {
            let edge = mirrors_at_backdrop_edge.then(|| edge.expect("a blur() mirrors at an edge"));
            return blurred_within(shown, reach_of_blur(*radius_x, *radius_y, scale), edge, read);
        }
        Filter::Saturate { value, input: None } => set_each(&|x, y| {
            let [red, green, blue, alpha] = read(x, y);
            let gray = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
            [red, green, blue]
                .map(|channel| (gray + (channel - gray) * value).clamp(0.0, alpha))
                .into_iter()
                .chain([alpha])
                .collect::<Vec<_>>()
                .try_into()
                .expect("a pixel has four channels")
        }),
        Filter::Compose { outer, inner } => {
            // The outer filter reads past what shows of the inner one's output.
            let read_by_outer = edge.unwrap_or_else(|| shown.inflated_edges(256, 256, 256, 256));
            let output_of_inner = filtered_within(inner, scale, read_by_outer, edge, read);
            return filtered_within(outer, scale, shown, edge, &|x, y| {
                if output_of_inner.rect.contains_point(IntPoint { x, y }) {
                    output_of_inner.pixel_at(x, y)
                } else {
                    TRANSPARENT_PIXEL
                }
            });
        }
        filter => panic!("tests filter backdrops with no {:?}", filter.operation_type()),
    }
    filtered
}

/// Where a coordinate past an edge is read instead, as the pixels mirror there.
fn mirrored(coordinate: i32, start: i32, length: i32) -> i32 {
    let within_two_lengths = (coordinate - start).rem_euclid(2 * length);
    start + within_two_lengths.min(2 * length - 1 - within_two_lengths)
}

fn blurred_within(shown: IntRect, reach: IntSize, edge: Option<IntRect>, read: &dyn Fn(i32, i32) -> Pixel) -> Bitmap {
    let mut blurred = Bitmap::transparent(shown);
    if shown.is_empty() {
        return blurred;
    }
    let read = |x: i32, y: i32| match edge {
        Some(edge) if edge.is_empty() => PIXEL_NO_FILTER_MAY_READ,
        Some(edge) => read(mirrored(x, edge.x, edge.width), mirrored(y, edge.y, edge.height)),
        None => read(x, y),
    };
    // Sums in double precision over whole rows and columns come out the same wherever they start, but for rounding far
    // below what a test tells apart.
    let sums = |length: i32, value_at: &dyn Fn(i32) -> [f64; 4]| -> Vec<[f64; 4]> {
        let mut sums = vec![[0.0; 4]];
        for index in 0..length {
            let value = value_at(index);
            let last = sums[index as usize];
            sums.push(std::array::from_fn(|channel| last[channel] + value[channel]));
        }
        sums
    };
    let average = |sums: &[[f64; 4]], first: i32, reach: i32| -> [f64; 4] {
        let (from, to) = (sums[first as usize], sums[(first + 2 * reach + 1) as usize]);
        std::array::from_fn(|channel| (to[channel] - from[channel]) / f64::from(2 * reach + 1))
    };
    let rows_read = shown.height + 2 * reach.height;
    let averages_along_rows: Vec<Vec<[f64; 4]>> = (0..rows_read)
        .map(|row| {
            let y = shown.y - reach.height + row;
            let sums = sums(shown.width + 2 * reach.width, &|column| {
                read(shown.x - reach.width + column, y).map(f64::from)
            });
            (0..shown.width)
                .map(|column| average(&sums, column, reach.width))
                .collect()
        })
        .collect();
    for column in 0..shown.width {
        let sums = sums(rows_read, &|row| averages_along_rows[row as usize][column as usize]);
        for row in 0..shown.height {
            let (x, y) = (shown.x + column, shown.y + row);
            let index = blurred.index_of(x, y);
            blurred.pixels[index] = average(&sums, row, reach.height).map(|channel| channel as f32);
        }
    }
    blurred
}

fn matrix_of(state: &TargetState) -> AffineTransform {
    AffineTransform::new(
        state.scale_x,
        0.0,
        0.0,
        state.scale_y,
        state.translate_x,
        state.translate_y,
    )
}

fn bitmap_of(surface: *const PaintingSurface) -> *mut Bitmap {
    // SAFETY: The core passes surfaces that live through the call.
    compositor_painting_surface_skia_surface(unsafe { &*surface }).cast()
}

/// The pixels of a surface of a raster host for testing, which nothing paints into meanwhile.
pub(crate) fn pixels_of(surface: &Rc<PaintingSurface>) -> &Bitmap {
    // SAFETY: The surface holds the pixels for as long as it lives, and the tests paint on one thread.
    unsafe { &*bitmap_of(Rc::as_ptr(surface)) }
}

unsafe extern "C" fn destroy_bitmap(bitmap: *mut c_void) {
    // SAFETY: `new_surface` made the bitmap for the one surface that owns it.
    drop(unsafe { Box::from_raw(bitmap.cast::<Bitmap>()) });
}

fn new_surface(size: IntSize) -> *const PaintingSurface {
    let bitmap = Box::new(Bitmap::transparent(IntRect::new(0, 0, size.width, size.height)));
    count_work(|work| {
        work.surfaces_made += 1;
        work.pixels_of_surfaces_made += area_of(bitmap.rect);
    });
    // SAFETY: The surface takes the bitmap over, and `destroy_bitmap` destroys it.
    unsafe {
        compositor_painting_surface_create(
            size,
            std::ptr::null(),
            PixelRange::Standard,
            Box::into_raw(bitmap).cast(),
            destroy_bitmap,
        )
    }
}

unsafe extern "C" fn create_surface(
    _: *mut c_void,
    size: IntSize,
    _: *const PaintingSurface,
    _: bool,
    _: PixelRange,
) -> *const PaintingSurface {
    new_surface(size)
}

unsafe extern "C" fn surface_clear(surface: *const PaintingSurface, state: *const TargetState, color: Color) {
    let color = premultiplied(color, 1.0);
    // SAFETY: Both live through the call.
    let mut canvas = Canvas::of_surface(bitmap_of(surface), unsafe { &*state });
    let cleared = canvas.paint_pixels(canvas.clip.bounds, |_, _, _| Some(color));
    count_work(|work| work.pixels_cleared += cleared);
}

unsafe extern "C" fn surface_draw_surface(
    target: *const PaintingSurface,
    state: *const TargetState,
    source: *const PaintingSurface,
    source_rect: IntRect,
    target_rect: IntRect,
    blend: SurfaceBlend,
    sampling: SurfaceSampling,
) -> bool {
    assert!(!std::ptr::eq(target, source), "a surface is not drawn into itself");
    // SAFETY: All three live through the call, and the surfaces differ.
    let (mut canvas, source) = unsafe { (Canvas::of_surface(bitmap_of(target), &*state), &*bitmap_of(source)) };
    canvas.draw_bitmap(source, source_rect, target_rect, blend, sampling, 1.0);
    true
}

fn canvas_of<'a>(context: *mut c_void) -> &'a mut Canvas {
    // SAFETY: The replay hands a painter's functions the context of the painter, which `begin_painting` made and which
    // lives until `end_painting`, and calls one function at a time.
    unsafe { &mut *context.cast::<Canvas>() }
}

unsafe extern "C" fn begin_painting(
    _: *mut c_void,
    _: u64,
    surface: *const PaintingSurface,
    state: *const TargetState,
    _: PaintingResources,
    _: bool,
    _: f32,
    painter: *mut FfiRasterPainter,
) {
    // SAFETY: The core passes a state that lives through the call, and where to write the painter.
    unsafe {
        let canvas = Canvas::of_surface(bitmap_of(surface), &*state);
        let start = CanvasAtStart {
            matrix: affine_to_matrix(canvas.matrix),
            clip_bounds: canvas.clip.bounds,
            allows_lcd_text: false,
        };
        painter.write(FfiRasterPainter {
            context: Box::into_raw(Box::new(canvas)).cast(),
            start,
            paints_on_gpu: true,
            target_has_dynamic_msaa: false,
            set_matrix,
            push_clip,
            push_clip_rounded_rect,
            push_clip_path,
            push_layer,
            pop,
            push_device_space_plane_clip,
            push_transform,
            push,
            clip_path_bytes,
            draw_glyph_run,
            bounds_of_glyph_run,
            with_image,
            draw_image,
            make_raster,
            draw_raster,
            fill,
            stroke,
            release_raster,
            draw_surface,
        });
    }
}

unsafe extern "C" fn end_painting(context: *mut c_void) {
    // SAFETY: `begin_painting` made the canvas, whose painting ends once.
    let canvas = unsafe { Box::from_raw(context.cast::<Canvas>()) };
    assert!(canvas.saved.is_empty(), "a painting pops all it pushed");
}

unsafe extern "C" fn set_matrix(context: *mut c_void, matrix: *const FloatMatrix4x4) {
    // SAFETY: The replay lends the matrix for the call.
    let matrix = unsafe { *matrix };
    assert!(matrix.is_2d_affine(), "tests paint through no perspective");
    let matrix = matrix.extract_2d_affine();
    assert!(
        matrix.b() == 0.0 && matrix.c() == 0.0,
        "tests paint through scales and translations alone"
    );
    canvas_of(context).matrix = matrix;
}

unsafe extern "C" fn push_clip(context: *mut c_void, clip: *const ReplayClip) {
    // SAFETY: The replay lends the clip for the call.
    let clip = unsafe { &*clip };
    let canvas = canvas_of(context);
    canvas.save(false);
    canvas.cut_clip(clip.rect, sizes_of_corner_radii(clip.corner_radii), clip.mode);
}

unsafe extern "C" fn push_clip_rounded_rect(context: *mut c_void, rounded_rect: *const RoundedRect) {
    let canvas = canvas_of(context);
    canvas.save(false);
    // SAFETY: The replay lends the rounded rect for the call.
    canvas
        .clip
        .cut_to_rounded_rect(unsafe { &*rounded_rect }, canvas.matrix);
}

unsafe extern "C" fn push_clip_path(
    context: *mut c_void,
    path: *const PathGeometryData,
    _: u64,
    winding_rule: WindingRule,
) {
    let canvas = canvas_of(context);
    canvas.save(false);
    // SAFETY: The replay lends the path for the call.
    canvas.clip.cut_to_path(unsafe { &*path }, winding_rule, canvas.matrix);
}

unsafe extern "C" fn push_layer(context: *mut c_void, layer: *const ReplayLayer) {
    // SAFETY: The replay lends the layer for the call.
    canvas_of(context).push_layer(unsafe { &*layer });
}

unsafe extern "C" fn pop(context: *mut c_void) {
    canvas_of(context).pop();
}

unsafe extern "C" fn push_device_space_plane_clip(_: *mut c_void, _: *const FloatVector3, _: usize) {
    panic!("tests sort nothing by depth");
}

unsafe extern "C" fn push_transform(context: *mut c_void, transform: *const AffineTransform) {
    let canvas = canvas_of(context);
    canvas.save(false);
    // SAFETY: The replay lends the transform for the call.
    canvas.matrix = multiply_affine(canvas.matrix, unsafe { *transform });
}

unsafe extern "C" fn push(context: *mut c_void) {
    canvas_of(context).save(false);
}

unsafe extern "C" fn clip_path_bytes(_: *mut c_void, _: *const u8, _: usize, _: WindingRule, _: ClipMode) {
    panic!("tests clip to no path that is recorded as bytes");
}

unsafe extern "C" fn draw_glyph_run(_: *mut c_void, _: *const GlyphRunDraw<'_>, _: *const FfiPaint<'_>) {
    panic!("tests draw no text");
}

unsafe extern "C" fn bounds_of_glyph_run(_: *mut c_void, _: *const GlyphRunDraw<'_>, _: *mut FloatRect) {
    panic!("tests draw no text");
}

/// The image of the surface of a canvas is the surface itself.
unsafe extern "C" fn with_image(
    _: *mut c_void,
    source: *const FfiPaintedImageSource,
    draw: unsafe extern "C" fn(*mut c_void, *const c_void),
    context: *mut c_void,
) {
    // SAFETY: The replay lends the source and the surface it names for the call, and `draw` takes `context`.
    unsafe {
        let source = &*source;
        assert!(
            matches!(source.kind, ImageSourceKind::Canvas),
            "tests draw no images but those of canvases"
        );
        let surface = source.surface.expect("a surface to draw has an address");
        draw(context, surface.as_ptr());
    }
}

unsafe extern "C" fn draw_image(context: *mut c_void, image: *const c_void, draw: *const ImageDraw<'_>) {
    // SAFETY: The replay lends both for the call, and `with_image` made the image of a surface.
    let (source, draw) = unsafe { (&*bitmap_of(image.cast()), &*draw) };
    let target_rect = enclosing_int_rect(draw.dst_rect);
    canvas_of(context).draw_bitmap(
        source,
        source.rect,
        target_rect,
        SurfaceBlend::SourceOver,
        SurfaceSampling::Linear,
        draw.opacity,
    );
}

unsafe extern "C" fn make_raster(
    _: *mut c_void,
    _: IntSize,
    _: *const CanvasAtStart,
    _: unsafe extern "C" fn(*mut c_void, *mut FfiRasterPainter),
    _: *mut c_void,
) -> *mut c_void {
    panic!("tests draw nothing that is painted into a raster of its own");
}

unsafe extern "C" fn draw_raster(_: *mut c_void, _: *mut c_void, _: *const RasterDraw) {
    panic!("tests draw nothing that is painted into a raster of its own");
}

unsafe extern "C" fn release_raster(_: *mut c_void) {}

unsafe extern "C" fn fill(context: *mut c_void, shape: *const FfiShape<'_>, paint: *const FfiPaint<'_>) {
    // SAFETY: The replay lends both for the call.
    let (shape, paint) = unsafe { (&*shape, &*paint) };
    canvas_of(context).fill(shape, paint);
}

unsafe extern "C" fn stroke(_: *mut c_void, _: *const FfiShape<'_>, _: *const Stroke<'_>, _: *const FfiPaint<'_>) {
    panic!("tests stroke nothing");
}

unsafe extern "C" fn draw_surface(context: *mut c_void, draw: *const SurfaceDraw) {
    // SAFETY: The replay lends the draw, and the surface it names, for the call. A frame draws surfaces of tiles.
    let (draw, source) = unsafe {
        let draw = *draw;
        (draw, &*bitmap_of(draw.surface.cast_const().cast()))
    };
    let sampling = if draw.filtered {
        SurfaceSampling::Linear
    } else {
        SurfaceSampling::Nearest
    };
    canvas_of(context).draw_bitmap(
        source,
        draw.source_rect,
        draw.target_rect,
        SurfaceBlend::SourceOver,
        sampling,
        draw.opacity,
    );
}

unsafe extern "C" fn copy_surface(target: *const PaintingSurface, source: *const PaintingSurface) {
    // SAFETY: The core passes two surfaces that live through the call.
    unsafe {
        let source = &*bitmap_of(source);
        let target = &mut *bitmap_of(target);
        assert_eq!(target.rect, source.rect);
        target.pixels.clone_from(&source.pixels);
    }
}

unsafe extern "C" fn create_store(
    _: *mut c_void,
    _: u64,
    kind: StoreKind,
    size: IntSize,
    store: *mut FfiNewStore,
) -> bool {
    unsafe extern "C" fn destroy_nothing(_: *mut c_void) {}
    // NB: The images of a store go to publish_stores(), which looks at none of them.
    let shared_image = match kind {
        StoreKind::Offscreen => std::ptr::null_mut(),
        StoreKind::SharedBitmap | StoreKind::SharedGpuImage => std::ptr::dangling_mut::<c_void>(),
        StoreKind::ShownByWindowServer => panic!("tests have no window server"),
    };
    // SAFETY: The core passes where to write the store.
    unsafe {
        store.write(FfiNewStore {
            surface: new_surface(size),
            shared_image,
            destroy_shared_image: Some(destroy_nothing),
            ..FfiNewStore::default()
        });
    }
    true
}

thread_local! {
    static NEXT_SUBMISSION: Cell<u64> = const { Cell::new(1) };
    static LATEST_SUBMITTED_SURFACE: RefCell<Option<Rc<PaintingSurface>>> = const { RefCell::new(None) };
}

/// The surface that the latest frame was painted into which the thread submitted.
pub(crate) fn latest_submitted_surface() -> Option<Rc<PaintingSurface>> {
    LATEST_SUBMITTED_SURFACE.with_borrow(Clone::clone)
}

unsafe extern "C" fn submit_frame(_: *mut c_void, _: u64, surface: *const PaintingSurface) -> u64 {
    // A frame that paints nothing new comes without a surface.
    if !surface.is_null() {
        // SAFETY: The core lends a surface that it holds a reference to.
        let surface = unsafe {
            Rc::increment_strong_count(surface);
            Rc::from_raw(surface)
        };
        LATEST_SUBMITTED_SURFACE.set(Some(surface));
    }
    NEXT_SUBMISSION.replace(NEXT_SUBMISSION.get() + 1)
}

unsafe extern "C" fn read_back_surface(
    _: *const PaintingSurface,
    _: IntRect,
    _: u8,
    _: Web_Bindings_PredefinedColorSpace,
    _: *mut u8,
    _: usize,
    _: *mut IntSize,
) -> bool {
    false
}

unsafe extern "C" fn flush_surface(_: *const PaintingSurface) {}

thread_local! {
    static FIRST_STORE_PUBLISHED: Cell<Option<i32>> = const { Cell::new(None) };
}

/// The first of the stores that replaced those the UI had, if any did since a test last asked. The UI shows it until it is
/// handed a frame.
pub(crate) fn take_first_store_published() -> Option<i32> {
    FIRST_STORE_PUBLISHED.take()
}

unsafe extern "C" fn publish_stores(
    _: *mut c_void,
    _: u64,
    _: u64,
    added: bool,
    bitmap_ids: ak::Span<'_, i32>,
    _: ak::Span<'_, *mut c_void>,
) {
    if !added {
        FIRST_STORE_PUBLISHED.set(bitmap_ids.as_slice().first().copied());
    }
}
unsafe extern "C" fn retire_published_stores(_: *mut c_void, _: u64, _: u64, _: ak::Span<'_, i32>) {}
unsafe extern "C" fn create_presentable_surface(
    _: *mut c_void,
    _: IntSize,
    _: *const PaintingSurface,
    _: PixelRange,
) -> *const PresentableSurface {
    std::ptr::null()
}
unsafe extern "C" fn set_iosurface_content_headroom(_: *mut c_void, _: f32) {}
unsafe extern "C" fn image_frame_contents(
    _: *mut c_void,
    _: u64,
    _: *mut c_void,
    _: unsafe extern "C" fn(*mut c_void, ak::Span<'_, FfiImageFrameContent>),
) {
}
unsafe extern "C" fn hand_off_once_gpu_work_is_scheduled(_: *mut c_void, _: u64) -> bool {
    true
}
unsafe extern "C" fn take_acquire_fence(_: *mut c_void, _: u64, _: *mut i64) -> i32 {
    -1
}
unsafe extern "C" fn window_server_gpu_device(_: *mut c_void, _: *mut FfiWindowServerGpuDevice) -> bool {
    false
}
unsafe extern "C" fn wrap_d3d12_resource_as_surface(
    _: *mut c_void,
    _: *mut c_void,
    _: IntSize,
) -> *const PaintingSurface {
    std::ptr::null()
}
unsafe extern "C" fn finish_gpu_work(_: *mut c_void) {}
unsafe extern "C" fn purge_unused_gpu_resources_once_idle(_: *mut c_void) {}
unsafe extern "C" fn forget_images_of_image_frames(_: *mut c_void, _: u64) {}
unsafe extern "C" fn log_presented_frame(_: *mut c_void, _: u64, _: IntRect) {}
unsafe extern "C" fn release_store_later(_: *mut c_void, _: u64, _: i32) {}
unsafe extern "C" fn request_vsync(_: *mut c_void, _: bool, _: u64, _: f64) {
    DISPLAY_TICK_IS_REQUESTED.set(true);
}
unsafe extern "C" fn most_recent_tick_time(_: *mut c_void, _: bool, _: u64, _: i64, _: f64, _: *mut i64) -> bool {
    false
}
unsafe extern "C" fn did_receive_input_that_next_frame_shows(_: *mut c_void, _: bool, _: u64) {}
unsafe extern "C" fn map_shared_memory(_: NativeHandle, _: u64, _: *mut *mut u8, _: *mut usize) -> *mut c_void {
    std::ptr::null_mut()
}
unsafe extern "C" fn unmap_shared_memory(_: *mut c_void) {}
unsafe extern "C" fn take_registered_image_frames(_: *mut c_void, _: u64, _: ak::Span<'_, u64>) -> bool {
    true
}
unsafe extern "C" fn set_drawn_resources(_: *mut c_void, _: u64, _: *const FfiDrawnResources<'_>) {}
unsafe extern "C" fn context_holds_fonts(_: *mut c_void, _: u64, _: ak::Span<'_, u64>) -> bool {
    true
}
unsafe extern "C" fn staged_rasterization_has_resources(
    _: *mut c_void,
    _: u64,
    _: u64,
    _: ak::Span<'_, u64>,
    _: ak::Span<'_, u64>,
) -> bool {
    false
}
unsafe extern "C" fn begin_staged_rasterization(
    _: *mut c_void,
    _: u64,
    _: u64,
    _: *const PaintingSurface,
    _: *mut FfiRasterPainter,
) -> bool {
    false
}
unsafe extern "C" fn finish_staged_rasterization(_: *mut c_void, _: u64, _: u64) {}
unsafe extern "C" fn create_canvas_2d_surface(
    _: *mut c_void,
    _: IntSize,
    _: bool,
    _: bool,
    _: Web_Bindings_PredefinedColorSpace,
) -> *const PaintingSurface {
    std::ptr::null()
}
unsafe extern "C" fn keep_canvas_2d_resources(
    _: *mut c_void,
    _: u64,
    _: ak::Span<'_, u64>,
    _: ak::Span<'_, u64>,
    _: *mut usize,
    _: *mut FfiCppObject,
) {
}
unsafe extern "C" fn set_canvas_2d_resources(_: *mut c_void, _: u64, _: *const c_void) {}
unsafe extern "C" fn submit_gpu_work_without_waiting(_: *mut c_void) {}
unsafe extern "C" fn begin_canvas_2d_painting(
    _: *mut c_void,
    _: u64,
    _: *const PaintingSurface,
    _: *mut FfiRasterPainter,
) {
    panic!("tests paint no 2D canvas");
}
unsafe extern "C" fn canvas_2d_took_up_video_frame_on_gpu(_: *mut c_void, _: u64) -> bool {
    false
}
unsafe extern "C" fn write_pixels(
    _: *const PaintingSurface,
    _: ak::Span<'_, u32>,
    _: IntPoint,
    _: IntSize,
    _: Web_Bindings_PredefinedColorSpace,
) {
}
unsafe extern "C" fn write_image_frame(
    _: *mut c_void,
    _: u64,
    _: *const PaintingSurface,
    _: ImageFrameResourceId,
    _: IntPoint,
) {
}
unsafe extern "C" fn gl_proc_address(_: *mut c_void, _: *const c_char) -> *const c_void {
    std::ptr::null()
}
unsafe extern "C" fn create_webgl_context(_: *mut c_void, _: u64, _: CanvasId, _: ContextOptions) -> bool {
    false
}
unsafe extern "C" fn destroy_webgl_context(_: *mut c_void, _: u64, _: CanvasId) {}
unsafe extern "C" fn make_webgl_context_current(_: *mut c_void, _: u64, _: CanvasId, _: *mut DefaultBuffers) {}
unsafe extern "C" fn call_gl_on_other_thread(_: *mut c_void, _: u64, _: CanvasId, _: *const c_void, _: u32) -> bool {
    false
}
unsafe extern "C" fn other_thread_calls_gl(_: *mut c_void) -> bool {
    false
}
unsafe extern "C" fn webgl_context_loss(_: *mut c_void, _: u64, _: CanvasId) -> ContextLoss {
    ContextLoss {
        is_lost: false,
        is_gpu_reset: false,
    }
}
unsafe extern "C" fn resolve_webgl_drawing_buffer(_: *mut c_void, _: u64, _: CanvasId) {}
unsafe extern "C" fn set_webgl_drawing_buffer_size(_: *mut c_void, _: u64, _: CanvasId, _: IntSize) {}
unsafe extern "C" fn webgl_drawing_buffer_size(_: *mut c_void, _: u64, _: CanvasId, _: *mut IntSize) -> bool {
    false
}
unsafe extern "C" fn present_webgl_context(
    _: *mut c_void,
    _: u64,
    _: CanvasId,
    _: bool,
    _: bool,
    _: *mut super::FfiCanvasSurface,
) -> PresentOutcome {
    panic!("tests present no WebGL context");
}
unsafe extern "C" fn read_back_webgl_drawing_buffer(
    _: *mut c_void,
    _: u64,
    _: CanvasId,
    _: bool,
    _: IntRect,
    _: *mut u8,
    _: usize,
    _: *mut IntSize,
) -> bool {
    false
}
unsafe extern "C" fn webgl_can_copy_images_into_textures(_: *mut c_void, _: u64, _: CanvasId) -> bool {
    false
}
unsafe extern "C" fn image_frame_size_for_capture(
    _: *mut c_void,
    _: u64,
    _: ImageFrameResourceId,
    _: *mut IntSize,
) -> bool {
    false
}
unsafe extern "C" fn read_image_frame_for_capture(
    _: *mut c_void,
    _: u64,
    _: ImageFrameResourceId,
    _: *mut u8,
    _: usize,
    _: *mut IntSize,
) -> bool {
    false
}
unsafe extern "C" fn forget_canvas_2d_image_of_video_sink(_: *mut c_void, _: u64, _: u64) {}
unsafe extern "C" fn surface_image(_: *const PaintingSurface, _: *mut FfiCppObject) {}
unsafe extern "C" fn video_frame_image(_: *mut c_void, _: *const VideoFrame, _: *mut FfiCppObject) {}
unsafe extern "C" fn copy_image_into_bound_texture(
    _: *mut c_void,
    _: u64,
    _: CanvasId,
    _: *mut c_void,
    _: ImageCopy,
) -> bool {
    false
}
unsafe extern "C" fn convert_image_source_for_webgl(
    _: *mut c_void,
    _: u64,
    _: FfiImageSource,
    _: FfiImageConversion,
    _: *mut FfiConvertedPixels,
) -> FfiImageConversionOutcome {
    FfiImageConversionOutcome::Failed
}
unsafe extern "C" fn image_frame_to_convert_for_webgl(
    _: *mut c_void,
    _: u64,
    _: ImageFrameResourceId,
    _: *mut FfiCppObject,
) {
}
unsafe extern "C" fn convert_image_frame_for_webgl(
    _: *const c_void,
    _: FfiImageConversion,
    _: *mut FfiConvertedPixels,
) -> FfiImageConversionOutcome {
    FfiImageConversionOutcome::Failed
}

/// A raster host whose surfaces are bitmaps in memory.
pub(crate) fn software_raster_host() -> RasterHost {
    let ffi = FfiRasterHost {
        host: std::ptr::null_mut(),
        gpu_backend_context: std::ptr::null(),
        create_surface,
        surface_clear,
        surface_draw_surface,
        copy_surface,
        read_back_surface,
        flush_surface,
        begin_painting,
        end_painting,
        create_store,
        publish_stores,
        retire_published_stores,
        create_presentable_surface,
        set_iosurface_content_headroom,
        image_frame_contents,
        submit_frame,
        hand_off_once_gpu_work_is_scheduled,
        take_acquire_fence,
        window_server_gpu_device,
        wrap_d3d12_resource_as_surface,
        flush_surface_for_presentation: flush_surface,
        finish_gpu_work,
        purge_unused_gpu_resources_once_idle,
        forget_images_of_image_frames,
        log_presented_frame,
        release_store_later,
        request_vsync,
        most_recent_tick_time,
        did_receive_input_that_next_frame_shows,
        shared_memory_mapper: FfiSharedMemoryMapper {
            map: map_shared_memory,
            unmap: unmap_shared_memory,
        },
        take_registered_image_frames,
        set_drawn_resources,
        context_holds_fonts,
        staged_rasterization_has_resources,
        begin_staged_rasterization,
        finish_staged_rasterization,
        create_canvas_2d_surface,
        keep_canvas_2d_resources,
        set_canvas_2d_resources,
        submit_gpu_work_without_waiting,
        begin_canvas_2d_painting,
        canvas_2d_took_up_video_frame_on_gpu,
        write_pixels,
        write_image_frame,
        gl_proc_address,
        create_webgl_context,
        destroy_webgl_context,
        make_webgl_context_current,
        call_gl_on_other_thread,
        other_thread_calls_gl,
        webgl_context_loss,
        idle_webgl_context_loss: webgl_context_loss,
        resolve_webgl_drawing_buffer,
        set_webgl_drawing_buffer_size,
        webgl_drawing_buffer_size,
        present_webgl_context,
        read_back_webgl_drawing_buffer,
        webgl_can_copy_images_into_textures,
        image_frame_size_for_capture,
        read_image_frame_for_capture,
        forget_canvas_2d_image_of_video_sink,
        surface_image,
        video_frame_image,
        copy_image_into_bound_texture,
        convert_image_source_for_webgl,
        image_frame_to_convert_for_webgl,
        convert_image_frame_for_webgl,
    };
    // SAFETY: The functions need no host, and none of them calls back into the core.
    unsafe { RasterHost::new(ffi, Rc::new(VideoSinks::default())) }
}

/// How far the channels of two pixels can lie apart where they show the same, as painting into a tile and then the tile
/// into the frame rounds otherwise than painting into the frame.
const LARGEST_ROUNDING_OF_A_CHANNEL: f32 = 1.0 / 512.0;

/// The bounds of the pixels that differ between two surfaces of one size.
pub(crate) fn bounds_of_differing_pixels(surface: &Bitmap, other: &Bitmap) -> IntRect {
    bounds_of_pixels_differing_within(surface.rect(), surface, other)
}

/// The bounds of the pixels of `rect` that differ between two surfaces of one size.
pub(crate) fn bounds_of_pixels_differing_within(rect: IntRect, surface: &Bitmap, other: &Bitmap) -> IntRect {
    assert_eq!(surface.rect(), other.rect());
    let mut bounds = IntRect::default();
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            let (pixel, other_pixel) = (surface.pixel_at(x, y), other.pixel_at(x, y));
            if pixel
                .iter()
                .zip(other_pixel)
                .any(|(channel, other_channel)| (channel - other_channel).abs() > LARGEST_ROUNDING_OF_A_CHANNEL)
            {
                bounds = bounds.united(IntRect::new(x, y, 1, 1));
            }
        }
    }
    bounds
}

#[cfg(test)]
mod tests {
    use super::*;
    use libgfx_rust::path::Path;

    const SIZE: IntSize = IntSize { width: 8, height: 4 };
    const RED: Color = Color::from_rgb(255, 0, 0);

    fn surface() -> Rc<PaintingSurface> {
        software_raster_host()
            .create_surface(SIZE, None, false, PixelRange::Standard)
            .unwrap()
    }

    #[test]
    fn a_clear_stays_within_the_clip_of_the_target() {
        let (host, surface) = (software_raster_host(), surface());
        let clip = surface.target_state().clipped(IntRect::new(2, 1, 3, 2));
        surface.with_target_state(clip, || host.clear(&surface, RED));
        let pixels = pixels_of(&surface);
        assert_eq!(pixels.pixel_at(1, 1), TRANSPARENT_PIXEL);
        assert_eq!(pixels.pixel_at(2, 1), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(pixels.pixel_at(4, 2), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(pixels.pixel_at(4, 3), TRANSPARENT_PIXEL);
    }

    #[test]
    fn a_rounded_shape_leaves_out_the_pixels_past_its_corners() {
        let shape = DeviceShape::of(
            FloatRect::new(0.0, 0.0, 8.0, 8.0),
            sizes_of_corner_radii(CornerRadii::uniform(4)),
            AffineTransform::identity(),
        );
        assert!(!shape.holds_pixel(0, 0));
        assert!(!shape.holds_pixel(7, 7));
        assert!(shape.holds_pixel(4, 0));
        assert!(shape.holds_pixel(2, 2));
        assert!(!shape.holds_pixel(8, 4));
    }

    #[test]
    fn a_clip_to_a_path_leaves_the_pixels_whose_centers_the_path_goes_around() {
        // The sides of a box whose corners are rounded but for the last, and in it the sides of a hole.
        let radii = FloatSize {
            width: 4.0,
            height: 4.0,
        };
        let point = |x: f32, y: f32| FloatPoint { x, y };
        let mut path = Path::new();
        path.move_to(point(1.0, 2.0));
        path.line_to(point(9.0, 2.0));
        path.elliptical_arc_to(point(13.0, 6.0), radii, 0.0, false, true);
        path.line_to(point(13.0, 8.0));
        path.elliptical_arc_to(point(9.0, 12.0), radii, 0.0, false, true);
        path.line_to(point(5.0, 12.0));
        path.elliptical_arc_to(point(1.0, 8.0), radii, 0.0, false, true);
        path.close();
        path.move_to(point(6.0, 6.0));
        path.line_to(point(8.0, 6.0));
        path.line_to(point(8.0, 8.0));
        path.line_to(point(6.0, 8.0));
        let mut box_without_hole = CornerRadii::uniform(4);
        box_without_hole.top_left = Default::default();
        let box_without_hole = DeviceShape::of(
            FloatRect::new(1.0, 2.0, 12.0, 10.0),
            sizes_of_corner_radii(box_without_hole),
            AffineTransform::identity(),
        );
        for winding_rule in [WindingRule::Nonzero, WindingRule::EvenOdd] {
            let mut clip = DeviceClip::within(IntRect::new(0, 0, 16, 16));
            clip.cut_to_path(&path.geometry_data(), winding_rule, AffineTransform::identity());
            assert_eq!(clip.bounds, IntRect::new(1, 2, 12, 10));
            for (x, y) in (0..16).flat_map(|y| (0..16).map(move |x| (x, y))) {
                let is_in_hole = (6..8).contains(&x) && (6..8).contains(&y) && winding_rule == WindingRule::EvenOdd;
                assert_eq!(
                    clip.holds_pixel_within_bounds(x, y),
                    box_without_hole.holds_pixel(x, y) && !is_in_hole,
                    "the pixel at ({x}, {y}) of the path filled by {winding_rule:?}"
                );
            }
        }
    }

    #[test]
    fn a_clip_to_a_rounded_rect_leaves_the_pixels_that_one_to_the_path_along_it_does() {
        let point = |x: f32, y: f32| FloatPoint { x, y };
        let size = |width: f32, height: f32| FloatSize { width, height };
        let corner_radii = [size(2.5, 3.5), size(4.0, 4.0), size(0.0, 0.0), size(6.5, 2.0)];
        let mut path = Path::new();
        path.move_to(point(3.0, 2.25));
        path.line_to(point(9.0, 2.25));
        path.elliptical_arc_to(point(13.0, 6.25), corner_radii[1], 0.0, false, true);
        path.line_to(point(13.0, 12.0));
        path.line_to(point(7.0, 12.0));
        path.elliptical_arc_to(point(0.5, 10.0), corner_radii[3], 0.0, false, true);
        path.line_to(point(0.5, 5.75));
        path.elliptical_arc_to(point(3.0, 2.25), corner_radii[0], 0.0, false, true);
        path.close();
        let rounded_rect = RoundedRect {
            rect: FloatRect::new(0.5, 2.25, 12.5, 9.75),
            corner_radii,
        };
        for (scale, translation) in [(1.0, 0.0), (1.0, 0.375), (2.625, -3.0), (0.5, 1.25)] {
            let matrix = AffineTransform::new(scale, 0.0, 0.0, scale, translation, 2.0 * translation);
            let clip_cut_by = |cut: &dyn Fn(&mut DeviceClip)| {
                let mut clip = DeviceClip::within(IntRect::new(0, 0, 40, 40));
                cut(&mut clip);
                let pixels = (0..40).flat_map(|y| (0..40).map(move |x| (x, y)));
                let pixels: Vec<_> = pixels.filter(|&(x, y)| clip.holds_pixel_within_bounds(x, y)).collect();
                (clip.bounds, pixels)
            };
            let of_rounded_rect = clip_cut_by(&|clip| clip.cut_to_rounded_rect(&rounded_rect, matrix));
            let of_path = clip_cut_by(&|clip| clip.cut_to_path(&path.geometry_data(), WindingRule::Nonzero, matrix));
            assert_eq!(of_rounded_rect, of_path, "scaled by {scale} and moved by {translation}");
            assert!(!of_path.1.is_empty());
        }
    }

    #[test]
    fn a_blur_reads_the_pixels_within_its_edge_mirrored_there() {
        assert_eq!([-1, 0, 3, 4, 5, 8].map(|x| mirrored(x, 0, 4)), [0, 0, 3, 3, 2, 0]);
        // One lit column in the middle of an edge five pixels wide, blurred by a pixel to either side.
        let read = |x: i32, _: i32| {
            assert!((10..15).contains(&x), "the blur reads past its edge");
            [if x == 12 { 1.0 } else { 0.0 }; 4]
        };
        let edge = IntRect::new(10, 0, 5, 3);
        let blurred = blurred_within(edge, IntSize { width: 1, height: 1 }, Some(edge), &read);
        let row: Vec<f32> = (10..15).map(|x| (blurred.pixel_at(x, 1)[0] * 3.0).round()).collect();
        assert_eq!(row, [0.0, 1.0, 1.0, 1.0, 0.0]);
    }
}
