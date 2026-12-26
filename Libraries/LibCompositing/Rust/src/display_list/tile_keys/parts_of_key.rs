/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the content hash of a tile is made of, part by part, for the compositor layers overlay to tell what made it
//! another. The hash alone tells no more than that something did.

use super::{
    ContentHash, ContentHasher, ContentHashesNearArea, EffectHashScope, KeyedTile, LayerTileKeys,
    TileKeyingOfRasterSpace, write_records_of_placed_range_near_area,
};
use crate::display_list::commands::{
    ClipNodeIndex, ContextRef, EffectNodeIndex, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX,
};
use crate::display_list::summary::LiveContent;
use crate::visual_context::VisualContextTree;
use libgfx_rust::IntRect;
use std::collections::{BTreeSet, HashMap};

/// Content that frames can show in another state each while the list that draws it stays the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LiveContentKind {
    Canvas,
    VideoFrame,
    ImageFrame,
    NestedContext,
    Caret,
    ScrollBar,
    AnimatedBackgroundColor,
}

/// What made the key of a tile another than that of the tile its layer showed in the cell before. The nodes are those of
/// the tree the tile was keyed with, or none where that tree has other nodes than the one before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TileKeyChange {
    /// The colors below the content of the layer, whether its text is drawn for subpixels, or the space it is rastered
    /// in, as at another scale.
    RasterSettings,
    /// How far the rasters of the space go, which a backdrop filter of the tile reads up to.
    RasterExtent,
    /// How far past the cell the backdrop filters that show in the tile read.
    BackdropReach,
    /// The page draws something else in the tile.
    DrawnContent,
    /// What the node places in the tile moved within the space that the layer is rastered in.
    Moved(Option<SpatialNodeIndex>),
    /// Some of what the node places came into the tile or left it, and nothing that the tile showed before tells what
    /// moved it. It is so where another layer took the content, or gave it back.
    CameInOrLeft(Option<SpatialNodeIndex>),
    Clip(Option<ClipNodeIndex>),
    Effect(Option<EffectNodeIndex>),
    /// The same effects have other indices in the tree.
    EffectsRenumbered,
    LiveContent(LiveContentKind),
    /// The layer replays the whole list into every tile, so all that the page shows is in the key.
    AnythingInList,
    NotToldApart,
}

impl TileKeyChange {
    pub fn without_node(self) -> Self {
        match self {
            Self::Moved(_) => Self::Moved(None),
            Self::CameInOrLeft(_) => Self::CameInOrLeft(None),
            Self::Clip(_) => Self::Clip(None),
            Self::Effect(_) => Self::Effect(None),
            _ => self,
        }
    }

    /// As a person reads it after how many tiles it changed, such as "s4 moved".
    pub fn text(self) -> String {
        match self {
            Self::RasterSettings => "raster settings".into(),
            Self::RasterExtent => "raster extent".into(),
            Self::BackdropReach => "reach of backdrop filters".into(),
            Self::DrawnContent => "drawn content".into(),
            Self::Moved(None) => "moved".into(),
            Self::Moved(Some(node)) => format!("s{} moved", node.0),
            Self::CameInOrLeft(None) => "came in or left".into(),
            Self::CameInOrLeft(Some(node)) => format!("s{} came in or left", node.0),
            Self::Clip(None) => "clip".into(),
            Self::Clip(Some(node)) => format!("clip c{}", node.0),
            Self::Effect(None) => "effect".into(),
            Self::Effect(Some(node)) => format!("effect e{}", node.0),
            Self::EffectsRenumbered => "effects renumbered".into(),
            Self::LiveContent(kind) => match kind {
                LiveContentKind::Canvas => "canvas",
                LiveContentKind::VideoFrame => "video",
                LiveContentKind::ImageFrame => "animated image",
                LiveContentKind::NestedContext => "nested page",
                LiveContentKind::Caret => "caret",
                LiveContentKind::ScrollBar => "scroll bar",
                LiveContentKind::AnimatedBackgroundColor => "animated background color",
            }
            .into(),
            Self::AnythingInList => "anything on the page".into(),
            Self::NotToldApart => "not told apart".into(),
        }
    }
}

/// How much of a clip a key tells of. A filter spreads what a clip leaves of content past the clip, and so into cells
/// that the clip itself does not reach near.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ExtentOfClip {
    NearCell,
    Whole,
}

/// What the key of a tile says of a clip or an effect by itself, without those around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PartOfNode {
    /// Of a clip that the key tells of near the cell alone, only what shows there.
    content_hash: ContentHash,
    /// What the page says of it, wherever it is.
    values: ContentHash,
    spatial: SpatialNodeIndex,
    spatial_content_hash: ContentHash,
}

/// What the key of a tile says of the records it replays in one visual context, in paint order, and of that context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PartOfContext {
    /// As far as the records show in or around the tile, where they are.
    records: ContentHash,
    /// The records as the page drew them, wherever they are.
    bytes_of_records: ContentHash,
    /// Where the records are, and the effects drawn inside the tile.
    places: ContentHash,
    /// Those around the records, and those around what the effects make of them.
    clips: ContentHash,
    values_of_clips: ContentHash,
    values_of_effects: ContentHash,
    extent_of_clips: ExtentOfClip,
}

impl PartOfContext {
    const NOTHING: Self = Self {
        records: 0,
        bytes_of_records: 0,
        places: 0,
        clips: 0,
        values_of_clips: 0,
        values_of_effects: 0,
        extent_of_clips: ExtentOfClip::Whole,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct LiveContentRead {
    pub(super) kind: LiveContentKind,
    /// Tells one from another of its kind.
    id: u64,
}

/// The parts of a tile's key, each by itself.
#[derive(Clone, Debug)]
pub struct PartsOfTileKey {
    raster_settings_hash: ContentHash,
    part_of_raster_extent_read: Option<IntRect>,
    raster_margin_in_device_pixels: Option<i32>,
    replays_every_record_into_every_tile: bool,
    /// Trees with the same one have the same nodes, whose values can differ.
    structural_epoch: u64,
    contexts: HashMap<ContextRef, PartOfContext>,
    /// The nodes that place something of the tile, and those around them.
    spatial_nodes: HashMap<SpatialNodeIndex, ContentHash>,
    clips: HashMap<(ClipNodeIndex, ExtentOfClip), PartOfNode>,
    effects: HashMap<EffectNodeIndex, PartOfNode>,
    live_content: HashMap<LiveContentRead, ContentHash>,
    /// All that the tile replays together, in paint order, whatever the indices of the nodes.
    in_paint_order: PartOfContext,
}

struct ContextBeingHashed {
    part_without_records: PartOfContext,
    records: ContentHasher,
    bytes_of_records: ContentHasher,
}

impl TileKeyingOfRasterSpace<'_> {
    /// The parts of the key of a tile that `tile_keys` holds.
    pub fn parts_of_key(&self, tile_keys: &LayerTileKeys, tile: &KeyedTile) -> PartsOfTileKey {
        let inputs = tile_keys
            .values_of_frame_tiles_were_keyed_with
            .expect("the values of a frame keyed the tile");
        let bound_layer = &tile_keys.bound_layer;
        let mut parts = PartsOfTileKey {
            raster_settings_hash: inputs.raster_settings_hash,
            part_of_raster_extent_read: tile
                .part_of_raster_extent_that_tiles_of_cell_read(inputs.rect_rasters_of_space_stay_within),
            raster_margin_in_device_pixels: tile.raster_margin_in_device_pixels,
            replays_every_record_into_every_tile: bound_layer.replays_every_record_into_every_tile,
            structural_epoch: self.list.tree.structural_epoch,
            contexts: HashMap::new(),
            spatial_nodes: HashMap::new(),
            clips: HashMap::new(),
            effects: HashMap::new(),
            live_content: HashMap::new(),
            in_paint_order: PartOfContext::NOTHING,
        };
        let mut near_area = ContentHashesNearArea::of_cell(tile.coord, tile.raster_margin_in_device_pixels);
        let mut contexts: HashMap<ContextRef, ContextBeingHashed> = HashMap::new();
        let [
            mut records,
            mut bytes_of_records,
            mut places,
            mut clips,
            mut values_of_clips,
            mut values_of_effects,
        ] = std::array::from_fn(|_| ContentHasher::new());
        for &item in &tile.replay_items_in_paint_order {
            let chunk = self
                .list
                .display_list
                .chunk(bound_layer.held_chunk(item.slot).chunk_index);
            let range = bound_layer.placed_record_range(item.slot, item.range_index);
            let records_of_range = chunk
                .record_table()
                .records_in(range.first_record_index..range.end_record_index);
            let mut near_area = near_area.as_mut().filter(|_| range.is_spread_by_no_filter);
            let context = contexts.entry(range.context).or_insert_with(|| ContextBeingHashed {
                part_without_records: self.note_nodes_of_context(range.context, near_area.as_deref_mut(), &mut parts),
                records: ContentHasher::new(),
                bytes_of_records: ContentHasher::new(),
            });
            for hasher in [&mut context.records, &mut records] {
                match &near_area {
                    Some(near_area) => write_records_of_placed_range_near_area(hasher, chunk, range, near_area.area),
                    None => records_of_range
                        .iter()
                        .for_each(|record| hasher.write_content_hash(record.content_hash_of_bytes)),
                }
            }
            for record in records_of_range {
                context
                    .bytes_of_records
                    .write_content_hash(record.content_hash_of_bytes);
                bytes_of_records.write_content_hash(record.content_hash_of_bytes);
                if record.frame_state_read_flags != 0 {
                    self.for_each_frame_state_read_by_record(chunk, record, |read, write_state| {
                        let mut state = ContentHasher::new();
                        write_state(&mut state);
                        parts.live_content.insert(read, state.finish());
                    });
                }
            }
            let part = &context.part_without_records;
            places.write_content_hash(part.places);
            clips.write_content_hash(part.clips);
            values_of_clips.write_content_hash(part.values_of_clips);
            values_of_effects.write_content_hash(part.values_of_effects);
        }
        parts.contexts = contexts
            .into_iter()
            .map(|(context, hashed)| {
                let part = PartOfContext {
                    records: hashed.records.finish(),
                    bytes_of_records: hashed.bytes_of_records.finish(),
                    ..hashed.part_without_records
                };
                (context, part)
            })
            .collect();
        parts.in_paint_order = PartOfContext {
            records: records.finish(),
            bytes_of_records: bytes_of_records.finish(),
            places: places.finish(),
            clips: clips.finish(),
            values_of_clips: values_of_clips.finish(),
            values_of_effects: values_of_effects.finish(),
            extent_of_clips: ExtentOfClip::Whole,
        };
        parts
    }

    /// Notes the nodes of the context, and answers what the key says of them together.
    fn note_nodes_of_context(
        &self,
        context: ContextRef,
        mut near_area: Option<&mut ContentHashesNearArea>,
        parts: &mut PartsOfTileKey,
    ) -> PartOfContext {
        let tree = self.list.tree;
        self.note_spatial_node(context.spatial, parts);
        let [mut places, mut clips, mut values_of_clips, mut values_of_effects] =
            std::array::from_fn(|_| ContentHasher::new());
        places.write_content_hash(self.spatial_content_hash(context.spatial));
        self.write_depth_sorting(&mut places, context.spatial);
        clips.write_content_hash(self.note_clips(context.clip, near_area.as_deref_mut(), parts, &mut values_of_clips));
        let mut effect = context.effect;
        while !effect.is_none() && !self.list.compositor_composites(effect) {
            let node = &tree.effect_nodes[effect.0 as usize];
            let mut values = ContentHasher::new();
            self.write_values_of_effect_node(&mut values, effect, EffectHashScope::EffectsDrawnInsideTiles);
            let values = values.finish();
            let spatial_content_hash = self.spatial_content_hash(node.spatial);
            self.note_spatial_node(node.spatial, parts);
            parts.effects.insert(
                effect,
                PartOfNode {
                    content_hash: values,
                    values,
                    spatial: node.spatial,
                    spatial_content_hash,
                },
            );
            places.write_content_hash(spatial_content_hash);
            values_of_effects.write_content_hash(values);
            clips.write_content_hash(self.note_clips(
                tree.effect_output_clip(effect),
                near_area.as_deref_mut(),
                parts,
                &mut values_of_clips,
            ));
            effect = node.parent;
        }
        PartOfContext {
            places: places.finish(),
            clips: clips.finish(),
            values_of_clips: values_of_clips.finish(),
            values_of_effects: values_of_effects.finish(),
            extent_of_clips: extent_of_clips_hashed(near_area.as_deref()),
            ..PartOfContext::NOTHING
        }
    }

    fn note_spatial_node(&self, mut spatial: SpatialNodeIndex, parts: &mut PartsOfTileKey) {
        while parts
            .spatial_nodes
            .insert(spatial, self.spatial_content_hash(spatial))
            .is_none()
            && spatial != VISUAL_VIEWPORT_NODE_INDEX
        {
            spatial = self.list.tree.spatial_nodes[spatial.0 as usize].parent;
        }
    }

    /// Notes the clip and those around it that the tile is rastered within, and answers the hash of them together.
    fn note_clips(
        &self,
        clip: ClipNodeIndex,
        near_area: Option<&mut ContentHashesNearArea>,
        parts: &mut PartsOfTileKey,
        values_of_clips: &mut ContentHasher,
    ) -> ContentHash {
        let tree = self.list.tree;
        let extent = extent_of_clips_hashed(near_area.as_deref());
        let mut noted_clip = clip;
        while !noted_clip.is_none() {
            let node = &tree.clip_nodes[noted_clip.0 as usize];
            if !self.geometry.clip_is_left_to_composite(noted_clip) {
                let part = parts.clips.get(&(noted_clip, extent)).copied().unwrap_or_else(|| {
                    let mut values = ContentHasher::new();
                    self.write_values_of_clip_node(&mut values, noted_clip);
                    let content_hash = match &near_area {
                        Some(near_area) => self.content_hash_of_clip_near_area(noted_clip, 0, near_area),
                        None => {
                            let mut hasher = ContentHasher::new();
                            self.write_clip_node(&mut hasher, noted_clip);
                            hasher.finish()
                        }
                    };
                    PartOfNode {
                        content_hash,
                        values: values.finish(),
                        spatial: node.spatial,
                        spatial_content_hash: self.spatial_content_hash(node.spatial),
                    }
                });
                values_of_clips.write_content_hash(part.values);
                self.note_spatial_node(node.spatial, parts);
                parts.clips.insert((noted_clip, extent), part);
            }
            noted_clip = node.parent;
        }
        match near_area {
            Some(near_area) => self.clip_content_hash_near_area(clip, near_area),
            None => self.clip_content_hash(clip),
        }
    }
}

fn extent_of_clips_hashed(near_area: Option<&ContentHashesNearArea>) -> ExtentOfClip {
    match near_area {
        Some(_) => ExtentOfClip::NearCell,
        None => ExtentOfClip::Whole,
    }
}

impl LiveContentRead {
    pub(super) fn of(content: LiveContent) -> Self {
        let (kind, id) = match content {
            LiveContent::Canvas(canvas) => (LiveContentKind::Canvas, canvas.0),
            LiveContent::VideoFrame(video_sink) => (LiveContentKind::VideoFrame, video_sink.0),
            LiveContent::ImageFrame(image_frame) => (LiveContentKind::ImageFrame, image_frame.0),
            LiveContent::CompositedContext(context) => (LiveContentKind::NestedContext, context.0),
            LiveContent::Caret => (LiveContentKind::Caret, 0),
            LiveContent::ScrollBar { scroll_node, vertical } => (
                LiveContentKind::ScrollBar,
                u64::from(scroll_node.0) << 1 | u64::from(vertical),
            ),
        };
        Self { kind, id }
    }

    pub(super) fn of_background_color_animation(effect: EffectNodeIndex) -> Self {
        Self {
            kind: LiveContentKind::AnimatedBackgroundColor,
            id: u64::from(effect.0),
        }
    }
}

impl PartsOfTileKey {
    /// What made the key another than `earlier`, the key of the tile that the layer showed in the cell before. `tree` is
    /// the one the tile was keyed with, and `draws_same_list` tells whether both tiles replay the same list.
    pub fn changes_since(&self, earlier: &Self, tree: &VisualContextTree, draws_same_list: bool) -> Vec<TileKeyChange> {
        let mut changes = BTreeSet::new();
        if self.raster_settings_hash != earlier.raster_settings_hash {
            changes.insert(TileKeyChange::RasterSettings);
        }
        if self.replays_every_record_into_every_tile || earlier.replays_every_record_into_every_tile {
            changes.insert(TileKeyChange::AnythingInList);
            return changes.into_iter().collect();
        }
        // A tile that reads farther past its cell reads more of the raster extent too.
        if self.raster_margin_in_device_pixels != earlier.raster_margin_in_device_pixels {
            changes.insert(TileKeyChange::BackdropReach);
        } else if self.part_of_raster_extent_read != earlier.part_of_raster_extent_read {
            changes.insert(TileKeyChange::RasterExtent);
        }
        for (read, state) in &self.live_content {
            if earlier.live_content.get(read).is_some_and(|earlier| earlier != state) {
                changes.insert(TileKeyChange::LiveContent(read.kind));
            }
        }
        if self.structural_epoch == earlier.structural_epoch {
            ChangesWithinTree {
                now: self,
                earlier,
                tree,
                draws_same_list,
            }
            .note(&mut changes);
        } else {
            self.note_changes_of_unnamed_nodes(earlier, &mut changes);
        }
        if changes.is_empty() {
            changes.insert(TileKeyChange::NotToldApart);
        }
        changes.into_iter().collect()
    }

    /// Whether both keys tell of clips and records as far as those show in the same area around the cell.
    fn looks_as_far_around_the_cell_as(&self, other: &Self) -> bool {
        self.raster_margin_in_device_pixels == other.raster_margin_in_device_pixels
    }

    fn draws_other_records(&self, now: &PartOfContext, earlier_key: &Self, earlier: &PartOfContext) -> bool {
        now.bytes_of_records != earlier.bytes_of_records
            && (now.records != earlier.records || !self.looks_as_far_around_the_cell_as(earlier_key))
    }

    fn clips_changed(&self, now: &PartOfContext, earlier_key: &Self, earlier: &PartOfContext) -> bool {
        now.clips != earlier.clips
            && now.extent_of_clips == earlier.extent_of_clips
            && self.looks_as_far_around_the_cell_as(earlier_key)
    }

    /// The trees can number the same nodes otherwise, so all that can be told is whether the tile still draws the same,
    /// and what of the way it does changed.
    fn note_changes_of_unnamed_nodes(&self, earlier: &Self, changes: &mut BTreeSet<TileKeyChange>) {
        let (now, before) = (&self.in_paint_order, &earlier.in_paint_order);
        if self.draws_other_records(now, earlier, before) {
            changes.insert(TileKeyChange::DrawnContent);
            return;
        }
        let clips_changed = self.clips_changed(now, earlier, before);
        let values_of_clips_changed = clips_changed && now.values_of_clips != before.values_of_clips;
        if now.places != before.places || (clips_changed && !values_of_clips_changed) {
            changes.insert(TileKeyChange::Moved(None));
        }
        if values_of_clips_changed {
            changes.insert(TileKeyChange::Clip(None));
        }
        if now.values_of_effects != before.values_of_effects {
            changes.insert(TileKeyChange::Effect(None));
        }
        if changes.is_empty() {
            changes.insert(TileKeyChange::EffectsRenumbered);
        }
    }
}

/// The keys of two tiles whose trees have the same nodes.
struct ChangesWithinTree<'a> {
    now: &'a PartsOfTileKey,
    earlier: &'a PartsOfTileKey,
    tree: &'a VisualContextTree,
    draws_same_list: bool,
}

impl ChangesWithinTree<'_> {
    fn note(&self, changes: &mut BTreeSet<TileKeyChange>) {
        for (&context, now) in &self.now.contexts {
            match self.earlier.contexts.get(&context) {
                Some(earlier) => self.note_changes_of_context(context, now, earlier, changes),
                None => self.note_context_that_came_in_or_left(context, changes),
            }
        }
        for &context in self.earlier.contexts.keys() {
            if !self.now.contexts.contains_key(&context) {
                self.note_context_that_came_in_or_left(context, changes);
            }
        }
    }

    fn note_changes_of_context(
        &self,
        context: ContextRef,
        now: &PartOfContext,
        earlier: &PartOfContext,
        changes: &mut BTreeSet<TileKeyChange>,
    ) {
        let moved = now.places != earlier.places;
        if moved {
            changes.extend(self.change_of_place(context.spatial));
            self.for_each_effect_around(context.effect, |effect| {
                changes.extend(self.change_of_place(self.tree.effect_nodes[effect.0 as usize].spatial));
            });
        }
        let clips_changed = self.now.clips_changed(now, self.earlier, earlier);
        if clips_changed {
            self.note_changes_of_clips(context.clip, now.extent_of_clips, changes);
            self.for_each_effect_around(context.effect, |effect| {
                self.note_changes_of_clips(self.tree.effect_output_clip(effect), now.extent_of_clips, changes);
            });
        }
        let effects_changed = now.values_of_effects != earlier.values_of_effects;
        if effects_changed {
            self.for_each_effect_around(context.effect, |effect| {
                self.note_change_of_node(
                    self.now.effects.get(&effect),
                    self.earlier.effects.get(&effect),
                    TileKeyChange::Effect(Some(effect)),
                    changes,
                );
            });
        }
        // What moves, or is clipped otherwise, brings records into the tile and takes others out of it.
        if !moved && !clips_changed && !effects_changed && self.now.draws_other_records(now, self.earlier, earlier) {
            changes.insert(self.change_of_records(context));
        }
    }

    /// Tells of records that only one of the keys has, though no node took them into the tile or out of it. In one list,
    /// those are the records that another layer holds in the frame of the other key.
    fn change_of_records(&self, context: ContextRef) -> TileKeyChange {
        if self.draws_same_list {
            TileKeyChange::CameInOrLeft(Some(context.spatial))
        } else {
            TileKeyChange::DrawnContent
        }
    }

    fn for_each_effect_around(&self, mut effect: EffectNodeIndex, mut visit: impl FnMut(EffectNodeIndex)) {
        while !effect.is_none() {
            visit(effect);
            effect = self.tree.effect_nodes[effect.0 as usize].parent;
        }
    }

    fn note_context_that_came_in_or_left(&self, context: ContextRef, changes: &mut BTreeSet<TileKeyChange>) {
        changes.insert(
            self.change_of_place(context.spatial)
                .unwrap_or_else(|| self.change_of_records(context)),
        );
    }

    fn note_changes_of_clips(
        &self,
        mut clip: ClipNodeIndex,
        extent: ExtentOfClip,
        changes: &mut BTreeSet<TileKeyChange>,
    ) {
        while !clip.is_none() {
            self.note_change_of_node(
                self.now.clips.get(&(clip, extent)),
                self.earlier.clips.get(&(clip, extent)),
                TileKeyChange::Clip(Some(clip)),
                changes,
            );
            clip = self.tree.clip_nodes[clip.0 as usize].parent;
        }
    }

    /// A node that only one of the keys has is left to composite in the other.
    fn note_change_of_node(
        &self,
        now: Option<&PartOfNode>,
        earlier: Option<&PartOfNode>,
        change_of_its_values: TileKeyChange,
        changes: &mut BTreeSet<TileKeyChange>,
    ) {
        if now.map(|part| part.content_hash) == earlier.map(|part| part.content_hash) {
            return;
        }
        if let (Some(now), Some(earlier)) = (now, earlier)
            && now.spatial_content_hash != earlier.spatial_content_hash
        {
            changes.extend(self.change_of_place(now.spatial));
            if now.values == earlier.values {
                return;
            }
        }
        changes.insert(change_of_its_values);
    }

    /// Tells of the outermost node that moved `spatial` and all between them, or nothing if neither it nor the nearest
    /// node around it that both keys tell of moved.
    fn change_of_place(&self, spatial: SpatialNodeIndex) -> Option<TileKeyChange> {
        let mut change = None;
        let mut node = spatial;
        loop {
            match (self.now.spatial_nodes.get(&node), self.earlier.spatial_nodes.get(&node)) {
                (Some(now), Some(earlier)) if now != earlier => change = Some(TileKeyChange::Moved(Some(node))),
                (Some(_), Some(_)) => return change,
                _ => {}
            }
            if node == VISUAL_VIEWPORT_NODE_INDEX {
                return change;
            }
            node = self.tree.spatial_nodes[node.0 as usize].parent;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{FrameStateReadByReplay, LiveContentVersions, TileKeyingOfList};
    use super::*;
    use crate::display_list::commands::{
        CanvasId, ClipMode, CompositorContextId, DrawScaledDecodedImageFrame, ImageFrameResourceId, VideoSinkHandle,
    };
    use crate::display_list::layers::{LayerStack, LayeringObstacles};
    use crate::display_list::placement::{RasterSpaceGeometry, RasterSpaces, WhatEverySpaceOfTreeShares};
    use crate::display_list::storage::DisplayListStorage;
    use crate::display_list::test_fixtures::{
        GREEN, ListOfOneChunk, NO_FRAME_STATE, VIEWPORT, effects, fill, frosted_glass, raster_settings_hash_by_layer,
        transform, tree_with_root_isolation_effect,
    };
    use crate::display_list::tiles::TileCoord;
    use crate::visual_context::{ClipData, ClipNodeData, EffectNodeData, SpatialData};
    use libgfx_rust::{Color, CompositingAndBlendingOperator, CornerRadii, FloatRect, translation_matrix};
    use std::sync::Arc;

    const BLUE: Color = Color::from_rgb(0, 0, 255);

    #[derive(Clone, Copy)]
    struct Frame<'a> {
        list: &'a Arc<DisplayListStorage>,
        tree: &'a VisualContextTree,
        /// How many runs of the list, from its first on, the layer holds.
        run_count: usize,
        image_generation: u64,
    }

    struct ImagesAtGeneration(u64);

    impl LiveContentVersions for ImagesAtGeneration {
        fn canvas_content_generation(&self, _: CanvasId) -> u64 {
            0
        }
        fn video_frame_id(&self, _: VideoSinkHandle) -> Option<u64> {
            None
        }
        fn image_frame_pixel_generation(&self, _: ImageFrameResourceId) -> Option<u64> {
            Some(self.0)
        }
        fn nested_context_frame_generation(&self, _: CompositorContextId) -> Option<u64> {
            None
        }
    }

    impl<'a> Frame<'a> {
        fn of(list: &'a Arc<DisplayListStorage>, tree: &'a VisualContextTree) -> Self {
            Self {
                list,
                tree,
                run_count: list.run_count(),
                image_generation: 0,
            }
        }

        /// The content hash of the tile at the top left of the page, with the parts of its key.
        fn key_of_first_tile(&self) -> (ContentHash, PartsOfTileKey) {
            let stack = LayerStack::one_layer_replaying_whole_list(
                VIEWPORT,
                self.run_count,
                None,
                LayeringObstacles::default(),
            );
            let live_content = ImagesAtGeneration(self.image_generation);
            let list = TileKeyingOfList::new(
                self.list,
                self.tree,
                &stack,
                FrameStateReadByReplay {
                    live_content: &live_content,
                    ..NO_FRAME_STATE
                },
            );
            let geometry = RasterSpaceGeometry::new(
                self.tree,
                &RasterSpaces::of_spaces(self.tree, stack.spaces.clone()),
                stack.space_of_layer(stack.base_layer),
                Arc::default(),
                &WhatEverySpaceOfTreeShares::of(self.tree),
            );
            let keying = TileKeyingOfRasterSpace::new(&list, &geometry);
            let mut keys = keying.bind_layer(&stack, stack.base_layer);
            let raster_settings_hash = raster_settings_hash_by_layer(&stack)[stack.base_layer.0];
            keying.key_shown_tiles(&mut keys, &stack, raster_settings_hash, VIEWPORT, VIEWPORT);
            let tile = keys.tile(TileCoord::new(0, 0)).unwrap();
            (tile.content_hash, keying.parts_of_key(&keys, tile))
        }

        fn changes_since(&self, earlier: &Self) -> Vec<TileKeyChange> {
            let (content_hash, parts) = self.key_of_first_tile();
            let (earlier_content_hash, earlier_parts) = earlier.key_of_first_tile();
            assert_ne!(content_hash, earlier_content_hash);
            parts.changes_since(&earlier_parts, self.tree, Arc::ptr_eq(self.list, earlier.list))
        }
    }

    fn box_in(tree: &mut VisualContextTree, parent: ContextRef) -> ContextRef {
        let bounds = FloatRect::new(0.0, 0.0, 100.0, 100.0);
        ContextRef {
            spatial: tree.append_spatial(SpatialData::Transform(transform(bounds)), parent.spatial),
            ..parent
        }
    }

    fn with_box_moved(tree: &VisualContextTree, moved: ContextRef, x: f32, y: f32) -> VisualContextTree {
        let mut tree = tree.clone();
        let SpatialData::Transform(transform) = &mut tree.spatial_nodes[moved.spatial.0 as usize].data else {
            unreachable!("the box has a transform")
        };
        transform.matrix = translation_matrix(x, y, 0.0);
        tree
    }

    fn clipped(tree: &mut VisualContextTree, parent: ContextRef, rect: IntRect) -> ContextRef {
        let clip = tree.append_clip(
            ClipNodeData::Rect(ClipData {
                rect: rect.to_float(),
                corner_radii: CornerRadii::default(),
                mode: ClipMode::Intersect,
            }),
            parent.clip,
            parent.spatial,
        );
        ContextRef { clip, ..parent }
    }

    #[test]
    fn a_change_names_the_box_that_moved_and_none_that_moved_along_inside_it() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let panel = box_in(&mut tree, root);
        let part_of_panel = box_in(&mut tree, panel);
        let elsewhere = box_in(&mut tree, root);
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(fill(IntRect::new(10, 10, 40, 40), BLUE), panel)
            .with(fill(IntRect::new(20, 20, 10, 10), GREEN), part_of_panel)
            .with(fill(IntRect::new(300, 10, 40, 40), BLUE), elsewhere)
            .storage();
        let moved = with_box_moved(&tree, panel, 8.0, 0.0);
        assert_eq!(
            Frame::of(&list, &moved).changes_since(&Frame::of(&list, &tree)),
            [TileKeyChange::Moved(Some(panel.spatial))]
        );
        let part_moved = with_box_moved(&tree, part_of_panel, 0.0, 4.0);
        assert_eq!(
            Frame::of(&list, &part_moved).changes_since(&Frame::of(&list, &tree)),
            [TileKeyChange::Moved(Some(part_of_panel.spatial))]
        );
    }

    #[test]
    fn a_change_tells_of_content_that_a_move_brings_into_the_tile() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let panel = box_in(&mut tree, root);
        let part_of_panel = box_in(&mut tree, panel);
        let below_the_tile = IntRect::new(10, 540, 40, 40);
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(fill(below_the_tile, BLUE), part_of_panel)
            .storage();
        let moved_up = with_box_moved(&tree, panel, 0.0, -200.0);
        for (now, earlier) in [(&moved_up, &tree), (&tree, &moved_up)] {
            assert_eq!(
                Frame::of(&list, now).changes_since(&Frame::of(&list, earlier)),
                [TileKeyChange::CameInOrLeft(Some(part_of_panel.spatial))]
            );
        }

        // Where the tile shows some of the panel before and after, that tells what moved.
        let list_with_panel_in_tile = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(fill(IntRect::new(10, 300, 40, 40), GREEN), panel)
            .with(fill(below_the_tile, BLUE), part_of_panel)
            .storage();
        assert_eq!(
            Frame::of(&list_with_panel_in_tile, &moved_up).changes_since(&Frame::of(&list_with_panel_in_tile, &tree)),
            [TileKeyChange::Moved(Some(panel.spatial))]
        );
    }

    #[test]
    fn a_change_names_the_clip_that_changed_or_the_box_that_moved_it() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let window = box_in(&mut tree, root);
        let clipped_by_window = clipped(&mut tree, window, IntRect::new(0, 0, 100, 100));
        let behind_window = ContextRef {
            spatial: root.spatial,
            ..clipped_by_window
        };
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(fill(IntRect::new(0, 0, 400, 400), BLUE), behind_window)
            .storage();
        let window_moved = with_box_moved(&tree, window, 8.0, 0.0);
        assert_eq!(
            Frame::of(&list, &window_moved).changes_since(&Frame::of(&list, &tree)),
            [TileKeyChange::Moved(Some(window.spatial))]
        );
        let mut clip_grown = tree.clone();
        let ClipNodeData::Rect(clip) = &mut clip_grown.clip_nodes[clipped_by_window.clip.0 as usize].data else {
            unreachable!("the window clips to a rect")
        };
        clip.rect.height = 150.0;
        assert_eq!(
            Frame::of(&list, &clip_grown).changes_since(&Frame::of(&list, &tree)),
            [TileKeyChange::Clip(Some(clipped_by_window.clip))]
        );
    }

    #[test]
    fn a_change_tells_of_content_that_another_layer_takes_or_gives_back() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let card = box_in(&mut tree, root);
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(fill(IntRect::new(10, 10, 40, 40), BLUE), card)
            .with(fill(IntRect::new(30, 30, 40, 40), GREEN), root)
            .storage();
        let with_all = Frame::of(&list, &tree);
        // The tile shows something else that the same node places, or no longer shows anything of the node.
        for (run_count, node) in [(2, root.spatial), (1, card.spatial)] {
            let without_the_last = Frame { run_count, ..with_all };
            let with_one_more = Frame {
                run_count: run_count + 1,
                ..with_all
            };
            for (now, earlier) in [(&without_the_last, &with_one_more), (&with_one_more, &without_the_last)] {
                assert_eq!(now.changes_since(earlier), [TileKeyChange::CameInOrLeft(Some(node))]);
            }
        }
    }

    #[test]
    fn a_change_names_the_effect_whose_values_changed() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let faded = tree.append_effect_node_under(root, effects(0.5, CompositingAndBlendingOperator::Normal));
        let inside = tree.append_effect_node_under(faded, effects(0.9, CompositingAndBlendingOperator::Normal));
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(fill(IntRect::new(10, 10, 40, 40), BLUE), inside)
            .storage();
        let mut faded_further = tree.clone();
        let EffectNodeData::Effects(effects) = &mut faded_further.effect_nodes[faded.effect.0 as usize].data else {
            unreachable!("the group has effects")
        };
        effects.opacity = 0.4;
        assert_eq!(
            Frame::of(&list, &faded_further).changes_since(&Frame::of(&list, &tree)),
            [TileKeyChange::Effect(Some(faded.effect))]
        );
    }

    #[test]
    fn a_change_tells_content_drawn_otherwise_from_content_that_only_moved() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let card = box_in(&mut tree, root);
        let list_with_card_of = |color| {
            ListOfOneChunk::default()
                .with(fill(VIEWPORT, GREEN), root)
                .with(fill(IntRect::new(10, 10, 40, 40), color), card)
                .storage()
        };
        let green_card = list_with_card_of(GREEN);
        let blue_card = list_with_card_of(BLUE);
        assert_eq!(
            Frame::of(&blue_card, &tree).changes_since(&Frame::of(&green_card, &tree)),
            [TileKeyChange::DrawnContent]
        );
        // The page records the list anew as it moves the card, and draws the same.
        let green_card_again = list_with_card_of(GREEN);
        let moved = with_box_moved(&tree, card, 8.0, 0.0);
        assert_eq!(
            Frame::of(&green_card_again, &moved).changes_since(&Frame::of(&green_card, &tree)),
            [TileKeyChange::Moved(Some(card.spatial))]
        );
    }

    #[test]
    fn a_change_tells_of_the_live_content_that_shows_another_state() {
        let (tree, root) = tree_with_root_isolation_effect(1.0);
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(
                DrawScaledDecodedImageFrame {
                    dst_rect: FloatRect::new(10.0, 10.0, 40.0, 40.0),
                    src_rect: Default::default(),
                    frame_id: ImageFrameResourceId(1),
                    scaling_mode: libgfx_rust::ScalingMode::NearestNeighbor,
                    compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                    isolated_backdrop_color: Default::default(),
                    apply_force_dark: false,
                    force_dark_as_fill: false,
                },
                root,
            )
            .storage();
        let next_frame_of_image = Frame {
            image_generation: 1,
            ..Frame::of(&list, &tree)
        };
        assert_eq!(
            next_frame_of_image.changes_since(&Frame::of(&list, &tree)),
            [TileKeyChange::LiveContent(LiveContentKind::ImageFrame)]
        );
    }

    #[test]
    fn a_change_tells_of_a_backdrop_filter_that_reads_farther_past_the_tile() {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let pill = box_in(&mut tree, root);
        let glass = frosted_glass(&mut tree, pill, IntRect::new(100, 480, 100, 40));
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), root)
            .with(fill(IntRect::new(100, 480, 100, 40), BLUE.with_alpha(40)), glass)
            .storage();
        let moved = with_box_moved(&tree, pill, 0.0, 20.0);
        let changes = Frame::of(&list, &moved).changes_since(&Frame::of(&list, &tree));
        assert_eq!(
            changes,
            [TileKeyChange::BackdropReach, TileKeyChange::Moved(Some(pill.spatial))]
        );
    }

    #[test]
    fn a_tree_with_other_nodes_changes_a_key_as_it_numbers_the_same_effects_otherwise() {
        let page_with_banner = |has_banner: bool, x: f32| {
            let (mut tree, root) = tree_with_root_isolation_effect(1.0);
            if has_banner {
                tree.append_effect_node_under(root, effects(0.5, CompositingAndBlendingOperator::Normal));
            }
            let card = box_in(&mut tree, root);
            let faded = tree.append_effect_node_under(card, effects(0.5, CompositingAndBlendingOperator::Normal));
            let list = ListOfOneChunk::default()
                .with(fill(VIEWPORT, GREEN), root)
                .with(fill(IntRect::new(10, 10, 40, 40), BLUE), faded)
                .storage();
            (with_box_moved(&tree, card, x, 0.0), list)
        };
        let (tree, list) = page_with_banner(false, 0.0);
        let earlier = Frame::of(&list, &tree);
        let (tree, list) = page_with_banner(true, 0.0);
        assert_eq!(
            Frame::of(&list, &tree).changes_since(&earlier),
            [TileKeyChange::EffectsRenumbered]
        );
        let (tree, list) = page_with_banner(true, 8.0);
        assert_eq!(
            Frame::of(&list, &tree).changes_since(&earlier),
            [TileKeyChange::Moved(None)]
        );
        // The same page recorded once more keeps the keys of its tiles.
        let (tree, list) = page_with_banner(false, 0.0);
        assert_eq!(
            Frame::of(&list, &tree).key_of_first_tile().0,
            earlier.key_of_first_tile().0
        );
    }

    #[test]
    fn changes_read_as_what_happened() {
        assert_eq!(TileKeyChange::Moved(Some(SpatialNodeIndex(4))).text(), "s4 moved");
        assert_eq!(
            TileKeyChange::CameInOrLeft(Some(SpatialNodeIndex(4))).text(),
            "s4 came in or left"
        );
        assert_eq!(TileKeyChange::Clip(Some(ClipNodeIndex(3))).text(), "clip c3");
        assert_eq!(TileKeyChange::Effect(Some(EffectNodeIndex(2))).text(), "effect e2");
        assert_eq!(TileKeyChange::LiveContent(LiveContentKind::VideoFrame).text(), "video");
        assert_eq!(
            TileKeyChange::CameInOrLeft(Some(SpatialNodeIndex(4))).without_node(),
            TileKeyChange::CameInOrLeft(None)
        );
    }
}
