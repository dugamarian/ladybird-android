/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Rasters the tiles that scrolling is about to bring into view ahead of the frames that show them.
//!
//! A frame rasters every tile that it is the first to show. A page that scrolls shows a new row of tiles every few
//! frames, so those frames took two to three times as long as the ones between them. On a phone whose display
//! refreshes 120 times a second, that was long enough for them to miss their refresh: the page stood still for it, and
//! moved twice as far with the next one, about ten times a second during a flick.
//!
//! So a frame that scrolls a layer looks for the nearest tile that the layer lacks on the side it scrolls toward, and
//! the compositor rasters that one tile once the frame is on its way, in what is left of the refresh. A tile per frame
//! keeps ahead of scrolling by tens of thousands of pixels a second, and each of those frames takes about as long as
//! the others. A page that does not scroll rasters nothing ahead.

use super::{LayerCompositingInFrame, clear_color_of_layer, replay_records_of_layer};
use crate::presenting::layer_overlay::RasterCause;
use crate::presenting::tile_keying::LayerTileKeyingInputs;
use crate::presenting::tiles::{LayerTiles, LayerToRaster, TileShownInFrame};
use crate::presenting::{ContextPresenting, FrameToPaint, PresentingEnvironment};
use libcompositing_rust::display_list::layers::{LayerIndex, LayerStack, RasterSpaceIndex, SpaceToFrame};
use libcompositing_rust::display_list::tile_keys::{LayerTileKeys, TileKeyingOfRasterSpace};
use libcompositing_rust::display_list::tiles::{CellRange, TileCoord};
use libcompositing_rust::scrolling::DisplayList;
use libgfx_rust::{IntPoint, IntRect};
use std::rc::Rc;
use std::sync::Arc;

/// Whether the compositor does this. Elsewhere, a frame has the time to raster the tiles that it is the first to show.
pub(super) const RASTERS_TILES_AHEAD_OF_SCROLL: bool = cfg!(target_os = "android");

/// A tile that a layer lacks past what a frame shows of the layer, on the side that the layer scrolls toward.
pub(super) struct TileAheadOfScroll {
    /// The stack that the tile was keyed with.
    stack: Arc<LayerStack>,
    layer_index: LayerIndex,
    /// Where the layer holds on to its tiles.
    kept_rect: IntRect,
    /// How many rows or columns of cells there are between what the frame shows and the tile.
    cells_away: usize,
    tile: TileShownInFrame,
}

impl TileAheadOfScroll {
    pub(super) fn tile_of_layer(&self, layer_index: LayerIndex) -> Option<&TileShownInFrame> {
        (self.layer_index == layer_index).then_some(&self.tile)
    }

    /// The nearest tile that the layer lacks where the frame scrolls it to, if that is nearer than `nearest_so_far` of
    /// the layers below it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn nearest_that_layer_lacks(
        tiles: &LayerTiles,
        stack: &Arc<LayerStack>,
        compositing_of_latest_frame: &[LayerCompositingInFrame],
        compositing: &LayerCompositingInFrame,
        inputs: LayerTileKeyingInputs,
        keying: &TileKeyingOfRasterSpace<'_>,
        keys: &mut LayerTileKeys,
        nearest_so_far: Option<&Self>,
    ) -> Option<Self> {
        let layer_index = compositing.layer_index;
        if stack.space_of_layer(layer_index) == RasterSpaceIndex::VIEWPORT || !compositing.is_held_by_frame() {
            return None;
        }
        let movement = movement_since_latest_frame(compositing_of_latest_frame, compositing)?;
        let cells_to_look_at = nearest_so_far.map_or(usize::MAX, |nearest| nearest.cells_away);
        cells_ahead_of_scroll(inputs.shown_rect, inputs.kept_rect, movement)
            .into_iter()
            .enumerate()
            .take(cells_to_look_at)
            .find_map(|(cells_away, cells)| {
                // The frames that show these cells find them keyed.
                let cells = cells.rect();
                LayerTileKeyingInputs {
                    shown_rect: inputs.shown_rect.united(cells),
                    ..inputs
                }
                .key_tiles(keying, keys, stack);
                let tile = keys.tiles_within(cells).find(|tile| {
                    // The pixels of a tile that a filter spreads into depend on the tiles around it, so it is left to
                    // the frame that shows it along with them.
                    tile.raster_margin_in_device_pixels == Some(0)
                        && !inputs.part_of_cell_needed(stack, tile).is_empty()
                        // NB: A tile held with other content is left to the frame that shows it as well. One that
                        //     changes with every frame, as an animated image does, would otherwise be rastered each time.
                        && !tiles.layer_holds_tile_at(&compositing.identity, tile.coord)
                })?;
                let part_of_cell_needed = inputs.part_of_cell_needed(stack, tile);
                Some(Self {
                    stack: stack.clone(),
                    layer_index,
                    kept_rect: inputs.kept_rect,
                    cells_away,
                    tile: TileShownInFrame {
                        coord: tile.coord,
                        content_hash: tile.content_hash,
                        extended_range_headroom: None,
                        headroom_gain_maps_of_context_reach: 1.0,
                        part_of_cell_needed,
                        raster_margin_in_device_pixels: tile.raster_margin_in_device_pixels,
                        coverage: keying.coverage_of_tile(keys, tile, part_of_cell_needed, inputs.clear_color),
                    },
                })
            })
    }
}

/// How far the frame moves the layer from where the latest frame composited it, where it moves the layer by whole
/// pixels, as scrolling does.
fn movement_since_latest_frame(
    compositing_of_latest_frame: &[LayerCompositingInFrame],
    compositing: &LayerCompositingInFrame,
) -> Option<IntPoint> {
    let latest = compositing_of_latest_frame
        .iter()
        .find(|latest| latest.identity == compositing.identity)?;
    let (SpaceToFrame::Offset(from), SpaceToFrame::Offset(to)) = (latest.space_to_frame, compositing.space_to_frame)
    else {
        return None;
    };
    let movement = IntPoint {
        x: to.x - from.x,
        y: to.y - from.y,
    };
    (movement != IntPoint::default()).then_some(movement)
}

/// The rows of cells past `shown_rect` that show next if a layer which moved by `movement` moves on, or the columns if
/// it moved sideways for the most part. They come nearest first, and go on as far as the layer keeps its tiles.
fn cells_ahead_of_scroll(shown_rect: IntRect, kept_rect: IntRect, movement: IntPoint) -> Vec<CellRange> {
    if shown_rect.is_empty() {
        return Vec::new();
    }
    let shown = CellRange::touched_by(shown_rect);
    let kept = CellRange::touched_by(kept_rect);
    let row_of_shown_columns = |row| CellRange {
        first_row: row,
        last_row: row,
        ..shown
    };
    let column_of_shown_rows = |column| CellRange {
        first_column: column,
        last_column: column,
        ..shown
    };
    // A layer that moves up shows more of what lies below.
    if movement.y.unsigned_abs() >= movement.x.unsigned_abs() {
        if movement.y < 0 {
            (shown.last_row + 1..=kept.last_row).map(row_of_shown_columns).collect()
        } else {
            (kept.first_row..shown.first_row)
                .rev()
                .map(row_of_shown_columns)
                .collect()
        }
    } else if movement.x < 0 {
        (shown.last_column + 1..=kept.last_column)
            .map(column_of_shown_rows)
            .collect()
    } else {
        (kept.first_column..shown.first_column)
            .rev()
            .map(column_of_shown_rows)
            .collect()
    }
}

impl ContextPresenting {
    /// Rasters the tile that the latest frame found its layers to lack where they scroll to, if it found one, or what the
    /// frame put off the next stack for. `list_of_scene` is the list of the scene now, whose resources are held. Answers
    /// whether that drew anything.
    pub fn raster_tile_ahead_of_scroll(
        &mut self,
        env: &PresentingEnvironment<'_>,
        list_of_scene: Option<&Rc<DisplayList>>,
    ) -> bool {
        if let Some(next) = self.layers.tiles_of_next_stack.take() {
            return list_of_scene.is_some_and(|list| next.are_of_list(list))
                && self.raster_tiles_of_next_stack(env, &next);
        }
        let Some(TileAheadOfScroll {
            stack,
            layer_index,
            kept_rect,
            tile,
            ..
        }) = self.layers.tile_ahead_of_scroll.take()
        else {
            return false;
        };
        let (Some(painted_frame), Some(live_stack), Some(like)) = (
            &self.painted_frame,
            &self.layers.live_stack,
            self.backing_stores.latest_rendered_surface(),
        ) else {
            return false;
        };
        // A frame that could not be painted yet can have taken another stack, or keyed the tiles anew, since.
        let tile_keys = &live_stack.tile_keys;
        let Some(tile_keys) = tile_keys
            .get(layer_index.0)
            .and_then(Option::as_ref)
            .map(|keys| &keys.tile_keys)
            .filter(|_| Arc::ptr_eq(&live_stack.stack, &stack) && Arc::ptr_eq(&painted_frame.layers.stack, &stack))
        else {
            return false;
        };
        let Some(keyed_tile) = tile_keys
            .tile(tile.coord)
            .filter(|keyed_tile| keyed_tile.content_hash == tile.content_hash)
        else {
            return false;
        };
        let record_spans = tile_keys.record_spans_of_tiles([keyed_tile]);
        let frame = FrameToPaint {
            display_list: &painted_frame.display_list,
            frame_inputs: &painted_frame.frame_inputs,
            updates_layer_overlay: false,
        };
        let allows_lcd_text = painted_frame.allows_lcd_text();
        let holder_count_by_content_hash = self.layers.tiles.holder_counts(&[]);
        let rastered = self.layers.tiles.raster_layer(
            env,
            &like,
            LayerToRaster {
                held_by: Some(stack.layer(layer_index).identity),
                // The layer holds on to all of its other tiles, as none of them lies in this cell.
                rect_shown_in_layer_space: tile.coord.cell_rect(),
                shown: std::slice::from_ref(&tile),
                kept_tile_rect: kept_rect,
                clear_color: clear_color_of_layer(&stack, layer_index, frame.surface_clear_color()),
                raster_independent_tiles_directly: true,
                rastered_within: stack.rect_rasters_of_space_stay_within(stack.space_of_layer(layer_index)),
                shown_by_window_server: false,
                window_server_shows_tiles: painted_frame.layers.window_server_compositing.is_ok(),
                is_painted_straight: &|_| false,
            },
            &holder_count_by_content_hash,
            |target, _, gain_map_headroom| {
                replay_records_of_layer(
                    env,
                    target,
                    &frame,
                    live_stack,
                    layer_index,
                    record_spans.as_deref(),
                    allows_lcd_text,
                    gain_map_headroom,
                    &Default::default(),
                    None,
                );
            },
            None::<fn(TileCoord, RasterCause, IntRect)>,
        );
        self.layers.tiles.did_raster_tiles_ahead(rastered.tile_count);
        rastered.tile_count != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::display_list::layers::{CompositingIdentity, LayerIdentity, LayerPresentation};

    // What a phone shows of a page, which shows the rows 2 to 8 and the columns 0 and 1.
    const SHOWN: IntRect = IntRect::new(0, 1300, 1344, 2992);
    // Half a viewport more on each side, as a layer keeps its tiles.
    const KEPT: IntRect = IntRect::new(-672, -196, 2688, 5984);

    fn layer_at(placement: u64, space_to_frame: SpaceToFrame) -> LayerCompositingInFrame {
        LayerCompositingInFrame {
            layer_index: LayerIndex(0),
            identity: LayerIdentity::Painted {
                placement: CompositingIdentity(placement),
                ordinal: 0,
            },
            space_to_frame,
            composite_clip: None,
            rounded_composite_clips: Vec::new(),
            paths_of_composite_clips: Vec::new(),
            presentation: LayerPresentation::HeldByFrame,
            reaches_into_frame: true,
        }
    }

    fn scrolled_by(x: i32, y: i32) -> SpaceToFrame {
        SpaceToFrame::Offset(IntPoint { x: -x, y: -y })
    }

    fn rows(cells: Vec<CellRange>) -> Vec<i32> {
        for row in &cells {
            assert_eq!((row.first_row, row.first_column, row.last_column), (row.last_row, 0, 1));
        }
        cells.iter().map(|row| row.first_row).collect()
    }

    fn columns(cells: Vec<CellRange>) -> Vec<i32> {
        for column in &cells {
            assert_eq!(
                (column.first_column, column.first_row, column.last_row),
                (column.last_column, 2, 8)
            );
        }
        cells.iter().map(|column| column.first_column).collect()
    }

    #[test]
    fn the_rows_that_a_scroll_shows_next_come_nearest_first() {
        assert_eq!(
            rows(cells_ahead_of_scroll(SHOWN, KEPT, IntPoint { x: 0, y: -40 })),
            [9, 10, 11]
        );
        assert_eq!(
            rows(cells_ahead_of_scroll(SHOWN, KEPT, IntPoint { x: 0, y: 40 })),
            [1, 0, -1]
        );
        // A finger never moves straight up.
        assert_eq!(
            rows(cells_ahead_of_scroll(SHOWN, KEPT, IntPoint { x: 3, y: -40 })),
            [9, 10, 11]
        );
    }

    #[test]
    fn a_layer_that_scrolls_sideways_shows_columns_next() {
        // Scrolled sideways by 1100 pixels, so that it shows the columns 1 and 2.
        let shown = SHOWN.translated(1100, 0);
        let kept = KEPT.translated(1100, 0);
        assert_eq!(
            columns(cells_ahead_of_scroll(shown, kept, IntPoint { x: -40, y: 3 })),
            [3]
        );
        assert_eq!(
            columns(cells_ahead_of_scroll(shown, kept, IntPoint { x: 40, y: 3 })),
            [0]
        );
        // The frame before kept no more than half a viewport, which ends in the last column it showed.
        assert!(cells_ahead_of_scroll(SHOWN, KEPT, IntPoint { x: -40, y: 3 }).is_empty());
    }

    #[test]
    fn a_layer_that_shows_nothing_has_no_cells_ahead() {
        let nothing = IntRect::default();
        for movement in [
            IntPoint { x: 0, y: -40 },
            IntPoint { x: 0, y: 40 },
            IntPoint { x: 40, y: 0 },
        ] {
            assert!(cells_ahead_of_scroll(nothing, nothing, movement).is_empty());
        }
    }

    #[test]
    fn only_a_layer_that_the_latest_frame_held_elsewhere_moves() {
        let latest = [layer_at(1, scrolled_by(0, 0)), layer_at(2, scrolled_by(0, 100))];
        let movement_of =
            |placement, space_to_frame| movement_since_latest_frame(&latest, &layer_at(placement, space_to_frame));
        assert_eq!(movement_of(2, scrolled_by(0, 140)), Some(IntPoint { x: 0, y: -40 }));
        assert_eq!(movement_of(2, scrolled_by(0, 100)), None);
        assert_eq!(movement_of(3, scrolled_by(0, 140)), None);
        // What the compositor animates moves back and forth, or around.
        let animated = SpaceToFrame::Transform(libgfx_rust::AffineTransform::new(1.0, 0.0, 0.0, 1.0, 0.0, -140.0));
        assert_eq!(movement_of(2, animated), None);
    }
}
