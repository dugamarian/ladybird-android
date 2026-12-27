/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a frame repaints of the frame painted before it, and of what each backing store holds.

use super::layers::{LayerUpdate, PaintedLayers};
use super::tile_keying::TileKeyingAttempt;
use super::{ContextPresenting, FrameToPaint, PresentingEnvironment, rect_of_size};
use crate::frame_inputs::FrameInputs;
use crate::host::PendingFrame;
use crate::raster_host::LiveContent;
use libcompositing_rust::scrolling::DisplayList;
use libgfx_rust::{AffineTransform, IntPoint, IntRect, IntSize};
use std::rc::Rc;

/// The frame painted last: its display list and inputs, and what it did with its layers.
pub struct PaintedFrame {
    pub display_list: Rc<DisplayList>,
    pub frame_inputs: FrameInputs,
    pub layers: PaintedLayers,
    pub viewport_size: IntSize,
    pub raster_size: IntSize,
    allows_lcd_text: bool,
    pub tiles_were_dropped_while_hidden: bool,
}

impl PaintedFrame {
    pub(super) fn allows_lcd_text(&self) -> bool {
        self.allows_lcd_text
    }

    /// Whether scroll anchoring moved the viewport along with the content since the layout that the frame shows, where it
    /// moved it by `viewport_anchoring_total` in all.
    pub(super) fn is_of_layout_before_anchoring_to(&self, viewport_anchoring_total: f64) -> bool {
        let scroll_state = &self.frame_inputs.presented_scroll_state_snapshot;
        scroll_state.viewport_anchoring_total() != viewport_anchoring_total
    }

    pub fn draws_canvas(&self, canvas_id: u64) -> bool {
        self.display_list
            .storage()
            .summary()
            .canvas_ids
            .binary_search(&canvas_id)
            .is_ok()
    }
}

/// What each backing store misses of the frames painted since it was last painted into, by its id, which new stores
/// never repeat. The stores painted into least recently are forgotten first, as retired stores are never painted into
/// again, and a store that is forgotten is painted in full.
#[derive(Default)]
pub struct StoreDamage {
    missed_damage_by_store_least_recently_painted_first: Vec<(i32, IntRect)>,
}

// Twice as many as a context ever has at once.
const MAXIMUM_REMEMBERED_STORE_COUNT: usize = 16;

impl StoreDamage {
    pub fn forget_every_store(&mut self) {
        self.missed_damage_by_store_least_recently_painted_first.clear();
    }

    /// What painting a frame into the store repaints: the frame's damage, and what the store missed since it was last
    /// painted, all of it for a store never painted into.
    pub fn take(&mut self, bitmap_id: i32, frame_damage: IntRect, store_rect: IntRect) -> IntRect {
        let mut repaint_rect = store_rect;
        for (store_bitmap_id, missed_damage) in &mut self.missed_damage_by_store_least_recently_painted_first {
            if *store_bitmap_id == bitmap_id {
                repaint_rect = missed_damage.united(frame_damage);
            }
            *missed_damage = missed_damage.united(frame_damage);
        }
        self.missed_damage_by_store_least_recently_painted_first
            .retain(|(store_bitmap_id, _)| *store_bitmap_id != bitmap_id);
        self.missed_damage_by_store_least_recently_painted_first
            .push((bitmap_id, IntRect::default()));
        if self.missed_damage_by_store_least_recently_painted_first.len() > MAXIMUM_REMEMBERED_STORE_COUNT {
            self.missed_damage_by_store_least_recently_painted_first.remove(0);
        }
        repaint_rect
    }

    /// Damage discovered while painting the current store is still owed to the other stores.
    pub fn add_damage_to_other_stores(&mut self, bitmap_id: i32, damage: IntRect) {
        for (store_bitmap_id, missed_damage) in &mut self.missed_damage_by_store_least_recently_painted_first {
            if *store_bitmap_id != bitmap_id {
                *missed_damage = missed_damage.united(damage);
            }
        }
    }
}

/// How a frame shows the pixels of the raster of the page in its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum RasterInFrame {
    /// Each pixel of the raster is a pixel of the frame, this many pixels away, as in the frame of a page that is zoomed
    /// by a power of two and at rest, or that the client shows the frame of under bars of its own.
    Moved(IntPoint),
    /// The frame scales the raster, or moves it by a part of a pixel.
    Transformed,
}

impl RasterInFrame {
    pub(super) fn through(raster_to_frame: Option<AffineTransform>) -> Self {
        match raster_to_frame {
            None => Self::Moved(IntPoint::default()),
            Some(raster_to_frame) if raster_to_frame.is_whole_pixel_translation() => Self::Moved(IntPoint {
                x: raster_to_frame.e() as i32,
                y: raster_to_frame.f() as i32,
            }),
            Some(_) => Self::Transformed,
        }
    }

    /// `damage` of the frame in the pixels of the raster, grown by `grow` there: as it is where the frame shows the
    /// raster through a transform, which repaints all of it anyway.
    pub(super) fn grow_in_raster(self, damage: IntRect, grow: impl FnOnce(IntRect) -> IntRect) -> IntRect {
        match self {
            Self::Moved(offset) => grow(damage.translated(-offset.x, -offset.y)).translated(offset.x, offset.y),
            Self::Transformed => damage,
        }
    }
}

/// What a frame repaints whose layers and overlays changed over `damage` since the frame painted before it, in the
/// pixels of the raster. A frame that maps the raster to its own pixels through `raster_to_frame` shows those pixels
/// elsewhere: the same pixels a whole number of pixels away, or through a scale, which repaints all of them, or none
/// where nothing changed and the frame before showed the raster the same way. A page that is zoomed and at rest is not
/// painted over and over as its script asks for frames.
fn damage_shown_through(
    raster_to_frame: Option<AffineTransform>,
    raster_to_frame_before: Option<AffineTransform>,
    damage: IntRect,
    raster_rect: IntRect,
) -> IntRect {
    if raster_to_frame != raster_to_frame_before {
        return raster_rect;
    }
    match RasterInFrame::through(raster_to_frame) {
        RasterInFrame::Moved(offset) if offset == IntPoint::default() => damage,
        RasterInFrame::Moved(offset) => damage.translated(offset.x, offset.y).intersected(raster_rect),
        RasterInFrame::Transformed if damage.is_empty() => damage,
        RasterInFrame::Transformed => raster_rect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zoomed_frame_repaints_everything_or_nothing() {
        let raster_rect = IntRect::new(0, 0, 100, 100);
        let changed = IntRect::new(10, 10, 20, 20);
        let unchanged = IntRect::default();
        let zoomed = Some(AffineTransform::new(1.5, 0.0, 0.0, 1.5, -20.0, -30.0));
        let zoomed_and_moved = Some(AffineTransform::new(1.5, 0.0, 0.0, 1.5, -20.0, -31.0));

        assert_eq!(damage_shown_through(zoomed, zoomed, unchanged, raster_rect), unchanged);
        assert_eq!(damage_shown_through(zoomed, zoomed, changed, raster_rect), raster_rect);
        assert_eq!(
            damage_shown_through(zoomed_and_moved, zoomed, unchanged, raster_rect),
            raster_rect
        );
        assert_eq!(damage_shown_through(zoomed, None, unchanged, raster_rect), raster_rect);
        assert_eq!(damage_shown_through(None, zoomed, unchanged, raster_rect), raster_rect);

        assert_eq!(damage_shown_through(None, None, unchanged, raster_rect), unchanged);
        assert_eq!(damage_shown_through(None, None, changed, raster_rect), changed);
    }

    #[test]
    fn a_frame_that_moves_the_raster_by_whole_pixels_repaints_what_changed_where_it_shows_it() {
        let frame_rect = IntRect::new(0, 0, 100, 120);
        let changed = IntRect::new(10, -15, 20, 20);
        let unchanged = IntRect::default();
        let under_the_status_bar = Some(AffineTransform::new(1.0, 0.0, 0.0, 1.0, 0.0, 20.0));
        let under_a_taller_bar = Some(AffineTransform::new(1.0, 0.0, 0.0, 1.0, 0.0, 30.0));

        assert_eq!(
            damage_shown_through(under_the_status_bar, under_the_status_bar, changed, frame_rect),
            IntRect::new(10, 5, 20, 20)
        );
        assert!(damage_shown_through(under_the_status_bar, under_the_status_bar, unchanged, frame_rect).is_empty());
        // What changed above what the frame shows is not repainted.
        assert_eq!(
            damage_shown_through(
                under_the_status_bar,
                under_the_status_bar,
                IntRect::new(0, -40, 10, 30),
                frame_rect
            ),
            IntRect::new(0, 0, 10, 10)
        );
        assert_eq!(
            damage_shown_through(under_a_taller_bar, under_the_status_bar, unchanged, frame_rect),
            frame_rect
        );
        assert_eq!(
            damage_shown_through(under_the_status_bar, None, unchanged, frame_rect),
            frame_rect
        );
    }

    #[test]
    fn damage_grows_in_the_pixels_of_the_raster() {
        let read_reach = IntRect::new(0, -20, 50, 50);
        let grow = |damage: IntRect| {
            if damage.intersected(read_reach).is_empty() {
                damage
            } else {
                damage.united(read_reach)
            }
        };
        let moved = RasterInFrame::through(Some(AffineTransform::new(1.0, 0.0, 0.0, 1.0, 0.0, 20.0)));
        assert_eq!(moved, RasterInFrame::Moved(IntPoint { x: 0, y: 20 }));
        // The damage of the frame is where the effect reads in the raster, 20 pixels higher.
        assert_eq!(
            moved.grow_in_raster(IntRect::new(40, 0, 10, 10), grow),
            IntRect::new(0, 0, 50, 50)
        );
        assert_eq!(
            moved.grow_in_raster(IntRect::new(60, 0, 10, 10), grow),
            IntRect::new(60, 0, 10, 10)
        );
        assert_eq!(RasterInFrame::through(None), RasterInFrame::Moved(IntPoint::default()));
        let scaled = RasterInFrame::through(Some(AffineTransform::new(1.5, 0.0, 0.0, 1.5, 0.0, 20.0)));
        assert_eq!(scaled, RasterInFrame::Transformed);
        assert_eq!(
            scaled.grow_in_raster(IntRect::new(40, 0, 10, 10), grow),
            IntRect::new(40, 0, 10, 10)
        );
        let moved_by_part_of_a_pixel = Some(AffineTransform::new(1.0, 0.0, 0.0, 1.0, 0.0, 20.5));
        assert_eq!(
            RasterInFrame::through(moved_by_part_of_a_pixel),
            RasterInFrame::Transformed
        );
    }

    #[test]
    fn a_late_full_repaint_is_owed_to_the_other_stores() {
        let mut damage = StoreDamage::default();
        let full_rect = IntRect::new(0, 0, 100, 100);
        let partial_rect = IntRect::new(10, 10, 20, 20);
        damage.take(1, full_rect, full_rect);
        damage.take(2, full_rect, full_rect);
        assert_eq!(damage.take(1, partial_rect, full_rect), full_rect);
        assert_eq!(damage.take(2, partial_rect, full_rect), partial_rect);

        damage.add_damage_to_other_stores(2, full_rect);
        assert_eq!(damage.take(2, partial_rect, full_rect), partial_rect);
        assert_eq!(damage.take(1, partial_rect, full_rect), full_rect);
    }
}

pub struct FrameDamage {
    pub rect_in_raster_device_pixels: IntRect,
    pub layers: LayerUpdate,
}

impl ContextPresenting {
    /// The live content of the context as it is now, with the canvases and the videos that the list draws.
    pub(super) fn live_content(&self, env: &PresentingEnvironment<'_>, frame: &FrameToPaint<'_>) -> LiveContent {
        let summary = frame.display_list.storage().summary();
        env.raster.live_content(
            env.web_content_client_id,
            env.context_id,
            &summary.canvas_ids,
            &summary.video_sink_handles,
        )
    }

    /// Remembers a frame that is painted, or that shows nothing new: what it draws, and what it did with its layers.
    pub(super) fn remember_painted_frame(
        &mut self,
        env: &PresentingEnvironment<'_>,
        viewport_rect: IntRect,
        display_list: &Rc<DisplayList>,
        frame_inputs: FrameInputs,
        layer_update: LayerUpdate,
    ) {
        let allows_lcd_text = layer_update.frame_allows_lcd_text;
        let layers = self.commit_layer_update(env, layer_update);
        self.painted_frame = Some(PaintedFrame {
            display_list: display_list.clone(),
            frame_inputs,
            layers,
            viewport_size: super::size_of(viewport_rect),
            raster_size: self.raster_size(),
            allows_lcd_text,
            tiles_were_dropped_while_hidden: false,
        });
    }

    /// Whether the frame repaints the store in full, as it is to be presented in full, no frame was painted since the
    /// stores were made, or the size of the viewport, the clear color or whether text may be drawn with LCD
    /// antialiasing differs from the frame painted last.
    fn repaints_store_in_full(
        &self,
        viewport_size: IntSize,
        display_list: &DisplayList,
        allows_lcd_text: bool,
    ) -> bool {
        if self.presents_next_frame_in_full {
            return true;
        }
        let Some(painted_frame) = &self.painted_frame else {
            return true;
        };
        painted_frame.viewport_size != viewport_size
            || painted_frame.display_list.surface_clear_color() != display_list.surface_clear_color()
            || painted_frame.allows_lcd_text != allows_lcd_text
    }

    pub(super) fn frame_damage_for(
        &mut self,
        env: &PresentingEnvironment<'_>,
        pending_frame: &PendingFrame,
        frame: &FrameToPaint<'_>,
        live_content: &LiveContent,
        tile_keying_attempt: &mut TileKeyingAttempt<'_>,
    ) -> Option<FrameDamage> {
        self.keep_system_from_purging_tiles();
        let viewport_size = IntSize {
            width: pending_frame.viewport_rect.width,
            height: pending_frame.viewport_rect.height,
        };
        let viewport_rect = rect_of_size(viewport_size);
        let raster_rect = self.raster_rect();
        let allows_lcd_text = self.allows_lcd_text(frame.frame_inputs);
        let repaints_store_in_full = self.repaints_store_in_full(viewport_size, frame.display_list, allows_lcd_text);
        let (layer_update, stale_rect) = self.layer_update_for(
            env,
            frame,
            raster_rect,
            live_content,
            allows_lcd_text,
            tile_keying_attempt,
        )?;

        let overlay_damage_rect = self
            .painted_frame
            .as_ref()
            .map_or_else(IntRect::default, |painted_frame| {
                frame
                    .frame_inputs
                    .overlays
                    .damage_since(&painted_frame.frame_inputs.overlays)
            });
        // The overlays are in the pixels of the frame, and the layers in those of the raster. A frame that shows the
        // raster through a transform repaints all of it or none, so only whether the overlays changed counts there.
        let overlay_damage_rect = self.raster_rect_of(overlay_damage_rect.intersected(viewport_rect));
        let overlay_damage_rect = match RasterInFrame::through(frame.frame_inputs.raster_to_frame) {
            RasterInFrame::Moved(offset) => overlay_damage_rect.translated(-offset.x, -offset.y),
            RasterInFrame::Transformed => overlay_damage_rect,
        };
        // A frame that scales its raster down shows more of the raster than its own pixels.
        let damage_of_layers_moved_by_animated_transforms = self
            .damage_of_layers_moved_by_animated_transforms(&layer_update, frame.rect_of_raster_shown_in(raster_rect));
        let repaints_everything = repaints_store_in_full
            || damage_of_layers_moved_by_animated_transforms.is_none()
            || self.layer_overlay.repaints_everything();
        let stale_rect = stale_rect.united(damage_of_layers_moved_by_animated_transforms.unwrap_or_default());
        Some(FrameDamage {
            rect_in_raster_device_pixels: if repaints_everything {
                raster_rect
            } else {
                damage_shown_through(
                    frame.frame_inputs.raster_to_frame,
                    self.painted_frame
                        .as_ref()
                        .and_then(|painted_frame| painted_frame.frame_inputs.raster_to_frame),
                    layer_update.damage_grown_over_what_composited_effects_read(overlay_damage_rect.united(stale_rect)),
                    raster_rect,
                )
            },
            layers: layer_update,
        })
    }
}
