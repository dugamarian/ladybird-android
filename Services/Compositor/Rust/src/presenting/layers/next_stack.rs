/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Puts off a stack whose first frame would have to raster more tiles than fit in a refresh, and rasters them a few at a
//! time next to frames that go on scrolling what was painted last.
//!
//! A layout that moves the content of a page leaves none of its tiles as it was. Scroll anchoring moves the viewport
//! along, so that nothing seems to move, but the frame that shows the layout rasters every tile that shows. On a phone
//! whose display refreshes 120 times a second, that took two to four refreshes: the page stood still under the finger for
//! as long, and then leapt. A header that folds as the user scrolls changes the layout with each step it takes, so that
//! the page did this about every third refresh until the header was folded.
//!
//! So while the viewport scrolls, a frame that would have to raster many tiles puts its stack off, and draws the list
//! painted last instead. It scrolls that list to where it shows what the new one would show, which is where the viewport
//! would be had scroll anchoring not moved it. Once the frame is on its way, the compositor rasters a few tiles of the
//! next stack in what is left of the refresh, until a frame can show the stack with few tiles left to raster.
//!
//! A page that went on drawing meanwhile would replace the next stack before its tiles are done, over and over. It gets
//! its next rendering opportunity once a frame shows what it drew last.
//!
//! INTEROP: Like Chromium, which rasters what a page draws into a pending tree while the active one goes on scrolling, and
//!          holds back the page's frames until the pending tree is activated. This does the same only for what scroll
//!          anchoring moved, and for a tenth of a second at most, so that nothing else a page draws comes any later.

use super::{ContextLayers, LayerUpdate, clear_color_of_layer, replay_records_of_layer};
use crate::frame_inputs::FrameInputs;
use crate::host::PendingFrame;
use crate::layer_plan::LayerPlanForFrame;
use crate::presenting::damage::{FrameDamage, PaintedFrame};
use crate::presenting::layer_overlay::RasterCause;
use crate::presenting::tiles::{LayerTiles, LayerToRaster, TileShownInFrame};
use crate::presenting::{ContextPresenting, FrameToPaint, PresentingEnvironment};
use crate::raster_host::LiveContent;
use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::layers::{LayerIndex, LayerStack};
use libcompositing_rust::display_list::replay::ScrollbarShownByFrame;
use libcompositing_rust::display_list::tile_keys::TileCoverage;
use libcompositing_rust::display_list::tiles::TileCoord;
use libcompositing_rust::scrolling::{DisplayList, ScrollStateSnapshot, resolve_sticky_offsets};
use libcompositing_rust::visual_context::{CompositorScrollNodeRecord, VisualContextTree};
use libgfx_rust::{FloatPoint, FloatSize, IntRect};
use std::rc::Rc;
use std::sync::Arc;

/// Whether frames put stacks off. Elsewhere, a frame has the time to raster every tile it shows.
const PUTS_OFF_STACKS: bool = cfg!(any(target_os = "android", test));

/// How long frames go on with what was painted last. A page that waits for its next rendering opportunity goes ahead by
/// itself only after this (see PageClient::schedule_compositor_watchdog()).
const LONGEST_TIME_STACKS_ARE_PUT_OFF: Duration = Duration::from_milliseconds(100);

/// How many tiles there is the time to raster in a refresh of a display that refreshes `display_refresh_rate` times a
/// second, next to all else that a frame takes. A tile takes a phone up to a millisecond or so.
fn tiles_rastered_per_refresh(display_refresh_rate: f64) -> usize {
    (500.0 / display_refresh_rate).round().clamp(2.0, 8.0) as usize
}

/// What the first frame of a stack that was put off would have to raster.
pub(super) struct TilesOfNextStack {
    display_list: Rc<DisplayList>,
    frame_inputs: FrameInputs,
    frame_allows_lcd_text: bool,
    stack: Arc<LayerStack>,
    tiles_by_layer: Vec<Vec<TileShownInFrame>>,
    /// How many of the tiles there is the time for once the frame that put the stack off is on its way.
    count_to_raster_now: usize,
}

impl TilesOfNextStack {
    pub(super) fn are_of_list(&self, display_list: &Rc<DisplayList>) -> bool {
        Rc::ptr_eq(&self.display_list, display_list)
    }
}

/// Whether a frame would have to raster the tile, and the compositor can do it ahead of the frame: the pixels of a tile
/// that a filter spreads into depend on the tiles around it, so it is left to the frame that shows it along with them.
fn can_raster_ahead_of_frame(tiles: &LayerTiles, tile: &TileShownInFrame) -> bool {
    tile.raster_margin_in_device_pixels == Some(0)
        && tile.extended_range_headroom.is_none()
        && !matches!(tile.coverage, TileCoverage::OneColor(_))
        && tiles
            .current_coverage(tile.content_hash, tile.part_of_cell_needed)
            .is_none()
}

/// The scroller of the viewport in the tree painted last, and in the tree of the scene.
fn scrollers_of_viewport<'a>(
    painted_tree: &'a VisualContextTree,
    tree: &'a VisualContextTree,
) -> Result<(&'a CompositorScrollNodeRecord, &'a CompositorScrollNodeRecord), &'static str> {
    let scroller_in = |tree: &'a VisualContextTree| {
        let mut nodes = tree.compositor_scroll_table().nodes.iter();
        nodes.find(|node| node.is_viewport).ok_or("viewport-scroller")
    };
    let (painted_scroller, scroller) = (scroller_in(painted_tree)?, scroller_in(tree)?);
    // What scroll anchoring moves the viewport by is told of each document from its start.
    if painted_scroller.scrollable_node_id != scroller.scrollable_node_id {
        return Err("document");
    }
    Ok((painted_scroller, scroller))
}

/// The scroll state in which `painted_tree` shows, of the layout it was painted with, what `tree` shows in `state`, where
/// scroll anchoring moved the viewport along with the content since. The scrollers within the page stay where they were
/// painted.
fn scroll_state_before_anchoring(
    painted_tree: &VisualContextTree,
    painted_state: &ScrollStateSnapshot,
    tree: &VisualContextTree,
    state: &ScrollStateSnapshot,
    device_pixels_per_css_pixel: f64,
) -> Result<ScrollStateSnapshot, &'static str> {
    let (painted_scroller, scroller) = scrollers_of_viewport(painted_tree, tree)?;
    let offset = state.device_offset_for_index(scroller.scroll_node_index);
    // NB: Every adjustment is a whole number of device pixels, so rounding only undoes what taking it to CSS pixels and
    //     back did to it.
    let adjustment = state.viewport_anchoring_total() - painted_state.viewport_anchoring_total();
    let offset = FloatPoint {
        x: offset.x,
        y: offset.y + (adjustment * device_pixels_per_css_pixel).round() as f32,
    };
    if offset == painted_state.device_offset_for_index(painted_scroller.scroll_node_index) {
        return Err("rest");
    }
    let (min, max) = (painted_scroller.min_scroll_offset, painted_scroller.max_scroll_offset);
    if !(min.x..=max.x).contains(&-offset.x) || !(min.y..=max.y).contains(&-offset.y) {
        return Err("scroll-range");
    }
    let mut state_before_anchoring = painted_state.clone();
    state_before_anchoring.set_device_offset_for_index(painted_scroller.scroll_node_index, offset);
    resolve_sticky_offsets(painted_tree, &mut state_before_anchoring);
    Ok(state_before_anchoring)
}

/// The scrollbars to draw `painted_tree` with, of which `painted` were painted with it last: those of the viewport go on
/// moving, as those of the frame that draws `tree` do.
fn scrollbars_before_anchoring(
    painted_tree: &VisualContextTree,
    painted: &[ScrollbarShownByFrame],
    tree: &VisualContextTree,
    scrollbars: &[ScrollbarShownByFrame],
) -> Vec<ScrollbarShownByFrame> {
    let mut scrollbars_before_anchoring = painted.to_vec();
    if let Ok((painted_scroller, scroller)) = scrollers_of_viewport(painted_tree, tree) {
        for scrollbar in &mut scrollbars_before_anchoring {
            if scrollbar.scroll_node_index != painted_scroller.scroll_node_index {
                continue;
            }
            let moved = scrollbars.iter().find(|moved| {
                moved.scroll_node_index == scroller.scroll_node_index && moved.vertical == scrollbar.vertical
            });
            if let Some(moved) = moved {
                *scrollbar = ScrollbarShownByFrame {
                    scroll_node_index: scrollbar.scroll_node_index,
                    ..*moved
                };
            }
        }
    }
    scrollbars_before_anchoring
}

/// Whether the frame painted last can be drawn once more in `scroll_state`, with what is left of its list and its tree:
/// a list can hold only what shows around where the viewport was when it was recorded, and the images that the filters
/// of a tree draw are held only for the tree of the scene.
fn painted_frame_covers_viewport(
    painted: &PaintedFrame,
    scroll_state: &ScrollStateSnapshot,
    shown_above_viewport: i32,
) -> bool {
    let tree = &painted.frame_inputs.visual_context_tree;
    let mut filters_draw_images = false;
    tree.for_each_effects_filter_image_frame_id(&mut |_| filters_draw_images = true);
    !filters_draw_images
        && painted.display_list.window().is_none_or(|window| {
            window.still_covers(
                tree,
                tree,
                painted.viewport_size,
                painted.frame_inputs.device_pixels_per_css_pixel,
                |node, _| scroll_state.device_offset_for_index(node),
                FloatSize {
                    width: 0.0,
                    height: shown_above_viewport as f32,
                },
            )
        })
}

impl ContextLayers {
    fn count_of_tiles_to_raster(&self, layer_update: &LayerUpdate) -> usize {
        layer_update
            .shown_tiles_by_layer
            .iter()
            .flatten()
            .filter(|tile| can_raster_ahead_of_frame(&self.tiles, tile))
            .count()
    }

    /// What a frame of the stack put off would have to raster, where the frame draws `display_list` with `frame_inputs`
    /// and does what `layer_update` says. Every tile that the frame shows stays pooled until then.
    fn hold_tiles_of_next_stack(
        &mut self,
        display_list: Rc<DisplayList>,
        frame_inputs: FrameInputs,
        layer_update: LayerUpdate,
        count_to_raster_now: usize,
    ) -> TilesOfNextStack {
        let mut tiles_by_layer = layer_update.shown_tiles_by_layer;
        self.tiles
            .keep_tiles_shown_by_next_stack(tiles_by_layer.iter().flatten().map(|tile| tile.content_hash).collect());
        for tiles in &mut tiles_by_layer {
            tiles.retain(|tile| can_raster_ahead_of_frame(&self.tiles, tile));
        }
        TilesOfNextStack {
            display_list,
            frame_inputs,
            frame_allows_lcd_text: layer_update.frame_allows_lcd_text,
            stack: layer_update.layers.stack,
            tiles_by_layer,
            count_to_raster_now,
        }
    }
}

impl ContextPresenting {
    /// Whether the scene's frame can be put off, where scroll anchoring moved the viewport by `viewport_anchoring_total`
    /// in all for it: the frame painted last shows the layout before that.
    fn can_put_off_next_stack(&self, viewport_anchoring_total: f64, now: MonotonicTime) -> bool {
        PUTS_OFF_STACKS
            && self.presents_to_client
            && !self.presents_next_frame_in_full
            && !self.window_resize_in_progress
            && self
                .painted_frame
                .as_ref()
                .is_some_and(|painted| painted.is_of_layout_before_anchoring_to(viewport_anchoring_total))
            && self
                .pending_stack
                .put_off_since
                .is_none_or(|put_off_since| now - put_off_since < LONGEST_TIME_STACKS_ARE_PUT_OFF)
    }

    /// Whether the page is to draw nothing more until a frame shows what it drew last, for which scroll anchoring moved
    /// the viewport by `viewport_anchoring_total` in all.
    pub fn page_waits_for_next_stack(&self, viewport_anchoring_total: f64, now: MonotonicTime) -> bool {
        let frame_is_to_come = self.pending_present_frame.is_some() || self.pending_stack.is_pending();
        frame_is_to_come && self.can_put_off_next_stack(viewport_anchoring_total, now)
    }

    /// Whether the frame worked out last put off the next stack, and is not on its way, as it shows nothing new.
    pub fn next_stack_is_put_off_by_frame_that_shows_nothing_new(&self) -> bool {
        self.layers.tiles_of_next_stack.is_some() && !self.is_present_blocked()
    }

    /// What a frame draws the list painted last with, on the way of the viewport from where it was painted, in place of
    /// the list of the scene, whose frame has `inputs` and shows what scroll anchoring moved the viewport along with.
    pub(in crate::presenting) fn inputs_of_live_frame_before_anchoring(
        &self,
        now: MonotonicTime,
        painted: &PaintedFrame,
        inputs: &FrameInputs,
    ) -> Result<FrameInputs, &'static str> {
        let anchored_state = &inputs.presented_scroll_state_snapshot;
        if !self.can_put_off_next_stack(anchored_state.viewport_anchoring_total(), now) {
            return Err("scroll-anchoring");
        }
        let painted_inputs = &painted.frame_inputs;
        if inputs.raster_scale != 1
            || painted_inputs.raster_to_frame != inputs.raster_to_frame
            || painted_inputs.device_pixels_per_css_pixel != inputs.device_pixels_per_css_pixel
        {
            return Err("raster");
        }
        let painted_tree = &painted_inputs.visual_context_tree;
        let scroll_state = scroll_state_before_anchoring(
            painted_tree,
            &painted_inputs.presented_scroll_state_snapshot,
            &inputs.visual_context_tree,
            anchored_state,
            inputs.device_pixels_per_css_pixel,
        )?;
        if !painted_frame_covers_viewport(painted, &scroll_state, self.reach_above_viewport()) {
            return Err("coverage");
        }
        let plan = self
            .layers
            .live_layer_plan(painted, inputs.raster_scale)?
            .filter(|plan| plan.inputs.reads_same_offsets(scroll_state.device_offsets()))
            .ok_or("plan-scroll-offsets")?;
        let time_ns = inputs.painted_at.nanoseconds();
        let visual_context_tree = if painted_tree.has_active_visual_animation_at(time_ns) {
            Arc::new(painted_tree.with_visual_animation_samples(time_ns))
        } else {
            painted_tree.clone()
        };
        Ok(FrameInputs {
            visual_context_tree,
            tree_as_layers_are_planned: painted_inputs.tree_as_layers_are_planned.clone(),
            layer_plan: LayerPlanForFrame::Held(plan),
            presented_scroll_state_snapshot: scroll_state,
            scrollbars: scrollbars_before_anchoring(
                painted_tree,
                &painted_inputs.scrollbars,
                &inputs.visual_context_tree,
                &inputs.scrollbars,
            ),
            ..inputs.clone()
        })
    }

    /// Has a frame draw the list painted last while the stack that the scene's frame took lacks more tiles than there is
    /// the time to raster, where scroll anchoring moved the viewport along with the content since. `display_list`,
    /// `frame_inputs` and `damage` are those of the scene's frame, and become those of the frame to paint.
    pub(in crate::presenting) fn put_off_next_stack_while_it_lacks_tiles(
        &mut self,
        env: &PresentingEnvironment<'_>,
        pending_frame: PendingFrame,
        display_list: &mut Rc<DisplayList>,
        frame_inputs: &mut FrameInputs,
        damage: (FrameDamage, LiveContent),
    ) -> (FrameDamage, LiveContent) {
        let next = &damage.0.layers;
        let count_lacked = self.layers.count_of_tiles_to_raster(next);
        let count_per_refresh = tiles_rastered_per_refresh(self.display_refresh_rate);
        let viewport_anchoring_total = frame_inputs.presented_scroll_state_snapshot.viewport_anchoring_total();
        if count_lacked > count_per_refresh
            && self.can_put_off_next_stack(viewport_anchoring_total, env.now)
            && !next
                .layers
                .stack
                .one_layer_list_cannot_tell_which_records_show_in_tile()
        {
            let _trace = crate::trace::section_named(|| {
                format!("Compositor: put off the next stack, which lacks {count_lacked} tiles")
            });
            self.layers.put_off_live_stack();
            let live_frame = self.live_frame_with_damage(env, pending_frame, frame_inputs).and_then(
                |(painted_list, live_inputs, live_damage)| {
                    let count_lacked = self.layers.count_of_tiles_to_raster(&live_damage.0.layers);
                    let count_left = count_per_refresh.checked_sub(count_lacked).ok_or("tiles")?;
                    Ok((painted_list, live_inputs, live_damage, count_left))
                },
            );
            match live_frame {
                Ok((painted_list, live_inputs, mut live_damage, count_left)) => {
                    let list_of_scene = std::mem::replace(display_list, painted_list);
                    let inputs_of_scene = std::mem::replace(frame_inputs, live_inputs);
                    let (next, live) = (damage.0.layers, &mut live_damage.0.layers);
                    live.work_counts.add_keying_of_stack_put_off(&next.work_counts);
                    live.tiles_of_next_stack = Some(self.layers.hold_tiles_of_next_stack(
                        list_of_scene,
                        inputs_of_scene,
                        next,
                        count_left.max(1),
                    ));
                    self.pending_stack.put_off_since.get_or_insert(env.now);
                    self.queue_present_frame(pending_frame);
                    return live_damage;
                }
                Err(reason) => {
                    let _trace = crate::trace::section_named(|| {
                        format!("Compositor: show the next stack at once, as the live one fails at {reason}")
                    });
                    self.layers.make_pending_stack_live();
                }
            }
        }
        self.pending_stack.put_off_since = None;
        self.layers.discard_pending_stack();
        damage
    }

    /// Rasters some of the tiles that the stack put off lacks, and answers whether that drew anything.
    pub(super) fn raster_tiles_of_next_stack(
        &mut self,
        env: &PresentingEnvironment<'_>,
        next: &TilesOfNextStack,
    ) -> bool {
        let (Some(painted_frame), Some(next_stack), Some(like)) = (
            &self.painted_frame,
            &self.layers.pending_stack,
            self.backing_stores.latest_rendered_surface(),
        ) else {
            return false;
        };
        if !Arc::ptr_eq(&next_stack.stack, &next.stack) {
            return false;
        }
        let stack = next.stack.as_ref();
        let frame = FrameToPaint {
            display_list: &next.display_list,
            frame_inputs: &next.frame_inputs,
            updates_layer_overlay: false,
        };
        let holder_count_by_content_hash = self.layers.tiles.holder_counts(&[]);
        let geometry_shared_among_replays = Default::default();
        let mut count_left = next.count_to_raster_now;
        let mut rastered_count = 0;
        for (index, tiles) in next.tiles_by_layer.iter().enumerate() {
            let tiles = &tiles[..tiles.len().min(count_left)];
            let Some(tile_keys) = next_stack.tile_keys[index].as_ref().filter(|_| !tiles.is_empty()) else {
                continue;
            };
            let tile_keys = &tile_keys.tile_keys;
            let layer_index = LayerIndex(index);
            let rastered = self.layers.tiles.raster_layer(
                env,
                &like,
                LayerToRaster {
                    held_by: None,
                    shown: tiles,
                    rect_shown_in_layer_space: IntRect::default(),
                    kept_tile_rect: IntRect::default(),
                    clear_color: clear_color_of_layer(stack, layer_index, frame.surface_clear_color()),
                    raster_independent_tiles_directly: true,
                    rastered_within: stack.rect_rasters_of_space_stay_within(stack.space_of_layer(layer_index)),
                    shown_by_window_server: false,
                    window_server_shows_tiles: painted_frame.layers.window_server_compositing.is_ok(),
                    is_painted_straight: &|_| false,
                },
                &holder_count_by_content_hash,
                |target, tiles_replayed, gain_map_headroom| {
                    let record_spans = tile_keys
                        .record_spans_of_tiles(tiles_replayed.iter().filter_map(|tile| tile_keys.tile(tile.coord)));
                    replay_records_of_layer(
                        env,
                        target,
                        &frame,
                        next_stack,
                        layer_index,
                        record_spans.as_deref(),
                        next.frame_allows_lcd_text,
                        gain_map_headroom,
                        &geometry_shared_among_replays,
                        None,
                    );
                },
                None::<fn(TileCoord, RasterCause, IntRect)>,
            );
            count_left -= tiles.len();
            rastered_count += rastered.tile_count;
        }
        self.layers.tiles.did_raster_tiles_ahead(rastered_count);
        rastered_count != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::display_list::commands::{SpatialNodeIndex, UniqueNodeId, VISUAL_VIEWPORT_NODE_INDEX};
    use libcompositing_rust::node_slot_id::NodeSlotId;
    use libcompositing_rust::visual_context::scroll_state::NO_SCROLL_STATE_SLOT;
    use libcompositing_rust::visual_context::{CompositorScrollTable, ScrollData, SpatialData, StickyData};
    use libgfx_rust::FloatRect;

    const DEVICE_PIXELS_PER_CSS_PIXEL: f64 = 3.0;
    const VIEWPORT: IntRect = IntRect::new(0, 0, 1344, 2992);
    const HEIGHT_OF_DOCUMENT: f32 = 9000.0;

    // The nodes of a document that scrolls under a header, which sticks to the top of the viewport, and that holds a
    // scroller of its own.
    const DOCUMENT: SpatialNodeIndex = SpatialNodeIndex(1);
    const HEADER: SpatialNodeIndex = SpatialNodeIndex(2);
    const SCROLLER_IN_DOCUMENT: SpatialNodeIndex = SpatialNodeIndex(3);

    fn tree_of_document(document_node_id: i64) -> VisualContextTree {
        let scroller = || {
            SpatialData::Scroll(ScrollData {
                state_slot: NO_SCROLL_STATE_SLOT,
                owner_paintable: NodeSlotId::INVALID,
            })
        };
        let mut header = StickyData::unconstrained(DOCUMENT, None, NO_SCROLL_STATE_SLOT, NodeSlotId::INVALID);
        header.border_box_size = FloatSize {
            width: VIEWPORT.width as f32,
            height: 150.0,
        };
        header.scrollport_size = FloatSize {
            width: VIEWPORT.width as f32,
            height: VIEWPORT.height as f32,
        };
        header.containing_block_region = FloatRect::new(0.0, 0.0, VIEWPORT.width as f32, HEIGHT_OF_DOCUMENT);
        header.inset_top = Some(0.0);

        let mut tree = VisualContextTree::create_identity();
        assert_eq!(tree.append_spatial(scroller(), VISUAL_VIEWPORT_NODE_INDEX), DOCUMENT);
        assert_eq!(tree.append_spatial(SpatialData::Sticky(header), DOCUMENT), HEADER);
        assert_eq!(tree.append_spatial(scroller(), DOCUMENT), SCROLLER_IN_DOCUMENT);
        assert!(
            tree.set_compositor_scroll_table(CompositorScrollTable {
                nodes: vec![
                    CompositorScrollNodeRecord {
                        scrollable_node_id: UniqueNodeId(document_node_id),
                        scroll_node_index: DOCUMENT,
                        parent_scroll_node_index: VISUAL_VIEWPORT_NODE_INDEX,
                        scrollport_rect: VIEWPORT,
                        max_scroll_offset: FloatPoint {
                            x: 0.0,
                            y: HEIGHT_OF_DOCUMENT - VIEWPORT.height as f32,
                        },
                        is_viewport: true,
                        can_be_wheel_scrolled_vertically: true,
                        ..CompositorScrollNodeRecord::default()
                    },
                    CompositorScrollNodeRecord {
                        scrollable_node_id: UniqueNodeId(document_node_id + 1),
                        scroll_node_index: SCROLLER_IN_DOCUMENT,
                        parent_scroll_node_index: DOCUMENT,
                        scrollport_rect: IntRect::new(0, 1000, VIEWPORT.width, 300),
                        max_scroll_offset: FloatPoint { x: 500.0, y: 0.0 },
                        can_be_wheel_scrolled_horizontally: true,
                        ..CompositorScrollNodeRecord::default()
                    },
                ]
                .into(),
                ..CompositorScrollTable::default()
            })
        );
        tree
    }

    // The document scrolled by `offset` device pixels, where scroll anchoring moved the viewport by
    // `viewport_anchoring_total` CSS pixels in all, with the scroller in it scrolled by `offset_in_document`.
    fn scrolled_by(
        tree: &VisualContextTree,
        offset: f32,
        viewport_anchoring_total: f64,
        offset_in_document: f32,
    ) -> ScrollStateSnapshot {
        let mut state = ScrollStateSnapshot::default().with_viewport_anchoring_total(viewport_anchoring_total);
        state.set_node_count(tree.spatial_nodes.len());
        state.set_device_offset_for_index(DOCUMENT, FloatPoint { x: 0.0, y: -offset });
        state.set_device_offset_for_index(
            SCROLLER_IN_DOCUMENT,
            FloatPoint {
                x: -offset_in_document,
                y: 0.0,
            },
        );
        resolve_sticky_offsets(tree, &mut state);
        state
    }

    #[test]
    fn a_faster_display_leaves_the_time_for_fewer_tiles_per_refresh() {
        let counts = [30.0, 60.0, 90.0, 120.0, 240.0, 480.0].map(tiles_rastered_per_refresh);
        assert_eq!(counts, [8, 8, 6, 4, 2, 2]);
    }

    // The header folds by 3 CSS pixels, for which scroll anchoring moves the viewport up by 9 device pixels, while the
    // finger scrolls the page down by 40.
    #[test]
    fn the_layout_painted_last_scrolls_to_where_the_viewport_would_be_without_scroll_anchoring() {
        let tree = tree_of_document(1);
        let painted_state = scrolled_by(&tree, 900.0, -12.0, 50.0);
        let state = scrolled_by(&tree, 900.0 - 9.0 + 40.0, -15.0, 80.0);
        let state_before_anchoring =
            scroll_state_before_anchoring(&tree, &painted_state, &tree, &state, DEVICE_PIXELS_PER_CSS_PIXEL).unwrap();
        assert_eq!(
            state_before_anchoring.device_offset_for_index(DOCUMENT),
            FloatPoint { x: 0.0, y: -940.0 }
        );
        assert_eq!(
            state_before_anchoring.device_offset_for_index(HEADER),
            FloatPoint { x: 0.0, y: 940.0 }
        );
        assert_eq!(
            state_before_anchoring.device_offset_for_index(SCROLLER_IN_DOCUMENT),
            FloatPoint { x: -50.0, y: 0.0 }
        );
        // The frame still shows the layout painted last.
        assert_eq!(state_before_anchoring.viewport_anchoring_total(), -12.0);
    }

    #[test]
    fn the_layout_painted_last_is_not_scrolled_for_a_viewport_at_rest_or_where_it_cannot_go() {
        let tree = tree_of_document(1);
        let painted_state = scrolled_by(&tree, 900.0, 0.0, 0.0);
        let reason_not_to_scroll = |tree_of_scene: &VisualContextTree, offset: f32, viewport_anchoring_total: f64| {
            let state = scrolled_by(tree_of_scene, offset, viewport_anchoring_total, 0.0);
            scroll_state_before_anchoring(
                &tree,
                &painted_state,
                tree_of_scene,
                &state,
                DEVICE_PIXELS_PER_CSS_PIXEL,
            )
            .err()
        };
        // Only scroll anchoring moved the viewport.
        assert_eq!(reason_not_to_scroll(&tree, 891.0, -3.0), Some("rest"));
        assert_eq!(reason_not_to_scroll(&tree, 892.0, -3.0), None);
        // The next layout is longer, or shorter, than the one painted last.
        assert_eq!(reason_not_to_scroll(&tree, 6000.0, -3.0), Some("scroll-range"));
        assert_eq!(reason_not_to_scroll(&tree, 5999.0, -3.0), None);
        assert_eq!(reason_not_to_scroll(&tree, 8.0, 3.0), Some("scroll-range"));
        assert_eq!(reason_not_to_scroll(&tree, 9.0, 3.0), None);
        // The adjustments of another document are counted from zero.
        assert_eq!(
            reason_not_to_scroll(&tree_of_document(7), 892.0, -3.0),
            Some("document")
        );
        assert_eq!(
            scroll_state_before_anchoring(
                &VisualContextTree::create_identity(),
                &painted_state,
                &tree,
                &painted_state,
                DEVICE_PIXELS_PER_CSS_PIXEL,
            )
            .err(),
            Some("viewport-scroller")
        );
    }

    #[test]
    fn only_the_scrollbar_of_the_viewport_moves_over_the_layout_painted_last() {
        let scrollbar_of = |scroll_node_index, thumb_top| ScrollbarShownByFrame {
            scroll_node_index,
            vertical: true,
            gutter_rect: FloatRect::new(1300.0, 0.0, 44.0, 2992.0),
            thumb_rect: FloatRect::new(1300.0, thumb_top, 44.0, 400.0),
            expansion: 0.0,
            opacity: 1.0,
        };
        let tree = tree_of_document(1);
        let painted = [scrollbar_of(DOCUMENT, 100.0), scrollbar_of(SCROLLER_IN_DOCUMENT, 200.0)];
        let next = [scrollbar_of(DOCUMENT, 110.0), scrollbar_of(SCROLLER_IN_DOCUMENT, 220.0)];
        assert_eq!(
            scrollbars_before_anchoring(&tree, &painted, &tree, &next),
            [next[0], painted[1]]
        );
        assert_eq!(scrollbars_before_anchoring(&tree, &painted, &tree, &[]), painted);
        assert_eq!(
            scrollbars_before_anchoring(&tree, &painted, &tree_of_document(7), &next),
            painted
        );
    }
}
