/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What placing a list reads of the raster spaces at a set of anchors: the clips that rasters of each visual context
//! leave to apply when they are composited, and the effects that keep content out of a space.

use super::is_animated_space;
use crate::display_list::animated_transform_spaces::{
    anchors_space_of_transform_the_page_changes, spatial_nodes_under_transform_animations,
};
use crate::display_list::commands::{ClipMode, ClipNodeIndex, ContextRef, EffectNodeIndex, SpatialNodeIndex};
use crate::display_list::effect_geometry::{
    backdrop_filter_read_reach, filter_may_spread_at_some_sample, nearest_effects_at_or_above_where,
};
use crate::display_list::layers::planning::raster_spaces_for_placing::{
    RasterSpaceGeometryForPlacing, RasterSpacesForPlacing, rect_swept_over_translations,
};
use crate::display_list::placement::{
    CompositeClip, CompositeClipPath, EXTENT_LIMIT_IN_DEVICE_PIXELS,
    MAXIMUM_ROUNDED_OR_PATH_COMPOSITE_CLIP_COUNT_OF_NODE, RasterSpace, RasterSpaceIndex,
    enclosing_int_rect_within_extent_limit, space_is_ancestor_or_self, translation_if_only_translates,
};
use crate::display_list::reach::Reach;
use crate::fast_hash::{FastMap, FastSet};
use crate::visual_context::{ClipNodeData, EffectNodeData, SpatialNodeTransforms, VisualContextTree};
use libgfx_rust::{AffineTransform, IntRect};
use std::cell::RefCell;
use std::sync::Arc;

const COMPOSITE_CLIP_EDGE_TOLERANCE_IN_DEVICE_PIXELS: f32 = 1.0 / 64.0;

impl CompositeClip {
    /// Whether the clip leaves all of `rect` unclipped: it lies within the clip's rect and outside its corner boxes,
    /// and the path of the clip, if it has one, surely covers it.
    fn leaves_all_of(&self, rect: IntRect) -> bool {
        if !self.rect.contains_rect(rect) {
            return false;
        }
        if let Some(path) = &self.path
            && !path.leaves_all_of(rect.to_float())
        {
            return false;
        }
        let radii = self.corner_radii;
        let (left, top, right, bottom) = (self.rect.x, self.rect.y, self.rect.right(), self.rect.bottom());
        [
            IntRect::new(
                left,
                top,
                radii.top_left.horizontal_radius,
                radii.top_left.vertical_radius,
            ),
            IntRect::new(
                right - radii.top_right.horizontal_radius,
                top,
                radii.top_right.horizontal_radius,
                radii.top_right.vertical_radius,
            ),
            IntRect::new(
                right - radii.bottom_right.horizontal_radius,
                bottom - radii.bottom_right.vertical_radius,
                radii.bottom_right.horizontal_radius,
                radii.bottom_right.vertical_radius,
            ),
            IntRect::new(
                left,
                bottom - radii.bottom_left.vertical_radius,
                radii.bottom_left.horizontal_radius,
                radii.bottom_left.vertical_radius,
            ),
        ]
        .iter()
        .all(|corner_box| corner_box.is_empty() || corner_box.intersected(rect).is_empty())
    }
}

/// The clips a node keeps of `clips`, which hold no clip twice, in the order of their spaces. The clips of one space
/// move together, so of each space the node keeps one clip without rounded corners or a path, the bounds of what every
/// clip of the space leaves, and after it each clip whose rounded corners or path cut into those bounds. Such a clip of
/// the same rect as the bounds stands for them too. The node keeps the clips on the two sides of a filter apart, as the
/// filter reads past those around it. It keeps a clip that the page keeps changing as it is, apart from all others.
pub(super) fn composite_clips_as_a_node_keeps_them(clips: &[CompositeClip]) -> Vec<CompositeClip> {
    let bounded_together = |clip: &CompositeClip| (clip.raster_space_index, clip.spreading_filters_around);
    let (clips_the_page_keeps_changing, clips): (Vec<&CompositeClip>, Vec<&CompositeClip>) = clips
        .iter()
        .partition(|clip| clip.node_the_page_keeps_changing.is_some());
    let mut bounds_of_clips: Vec<CompositeClip> = Vec::new();
    for clip in &clips {
        match bounds_of_clips
            .iter_mut()
            .find(|bounds| bounded_together(bounds) == bounded_together(clip))
        {
            Some(bounds) => bounds.rect = bounds.rect.intersected(clip.rect),
            None => bounds_of_clips.push(CompositeClip {
                corner_radii: Default::default(),
                path: None,
                ..**clip
            }),
        }
    }
    bounds_of_clips.sort_by_key(bounded_together);
    let mut clips_of_node = Vec::with_capacity(clips.len());
    for bounds in bounds_of_clips {
        let (clips_bounded, rect_of_bounds) = (bounded_together(&bounds), bounds.rect);
        let rounded_or_path_clips_cutting_into_bounds = || {
            clips.iter().filter(move |clip| {
                bounded_together(clip) == clips_bounded && !clip.is_plain_rect() && !clip.leaves_all_of(rect_of_bounds)
            })
        };
        if rounded_or_path_clips_cutting_into_bounds().all(|clip| clip.rect != rect_of_bounds) {
            clips_of_node.push(bounds);
        }
        clips_of_node.extend(rounded_or_path_clips_cutting_into_bounds().copied().cloned());
    }
    clips_of_node.extend(clips_the_page_keeps_changing.into_iter().cloned());
    clips_of_node.sort_by_key(bounded_together);
    clips_of_node
}

fn holds_more_rounded_clips_and_paths_than_a_node_may(clips: &[CompositeClip]) -> bool {
    clips.iter().filter(|clip| !clip.is_plain_rect()).count() > MAXIMUM_ROUNDED_OR_PATH_COMPOSITE_CLIP_COUNT_OF_NODE
}

pub(super) fn lowest_common_ancestor_space(
    spaces: &[RasterSpace],
    first: RasterSpaceIndex,
    second: RasterSpaceIndex,
) -> RasterSpaceIndex {
    let mut candidate = first;
    while !space_is_ancestor_or_self(spaces, candidate, second) {
        candidate = spaces[candidate.0].parent_index;
    }
    candidate
}

type CompositeClipsInSpace = Option<Arc<[CompositeClip]>>;

/// Which of the backdrop filters around content the tiles that hold the content draw.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BackdropFiltersDrawnInTiles {
    /// Those that the frame may leave to the tiles.
    LeftToTilesByFrame,
    /// All of them, as the tiles hold everything the list draws up to the content.
    All,
}

/// What decides the clips that rasters of a context leave to apply when they are composited, besides the context's
/// spatial node.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ClipsAskedAbout {
    clip: ClipNodeIndex,
    innermost_spreading_filter: EffectNodeIndex,
    backdrop_to_keep_uncut: EffectNodeIndex,
    space: RasterSpaceIndex,
}

struct ClipsAsANodeKeepsThem {
    clips: Vec<CompositeClip>,
    kept_clips: Arc<[CompositeClip]>,
}

/// Where content is placed among the spaces at a set of anchors: the spaces, the clips that can be left to apply when
/// rasters are composited, and the effects whose content reads its backdrop. Where each context is placed is worked out
/// as it is first asked for.
pub(super) struct PlacementTables {
    spaces: RasterSpacesForPlacing,
    /// Per spatial node, whether a sample of the compositor's animations can move it within the deepest space it is
    /// in, as it is under a node whose transform the compositor animates that anchors no space. Empty where the tree
    /// has no transform animations.
    spatial_node_moves_with_animation_samples: Vec<bool>,
    /// Per space, whether the compositor animates the transform of its anchor, rather than only the page changing it.
    compositor_animates_anchor_of_space: Vec<bool>,
    nearest_backdrop_to_keep_uncut: Vec<EffectNodeIndex>,
    /// Per effect, the nearest effect at or above it whose filter may spread what it filters.
    nearest_spreading_filter: Vec<EffectNodeIndex>,
    /// Per effect, how many effects at and above it have such a filter.
    spreading_filters_at_and_around: Vec<u32>,
    /// Per effect, whether the frame filters the page below it whatever layers the list gets, so that only the frame
    /// ever draws its backdrop filter.
    frame_draws_backdrop_filter_of_effect: Vec<bool>,
    deepest_space_and_backdrop_filter_read_rect_by_effect: Vec<Option<(RasterSpaceIndex, IntRect)>>,
    cached_composite_clips: RefCell<FastMap<ClipsAskedAbout, CompositeClipsInSpace>>,
    /// The clips a node keeps of each list of clips asked about so far. The contexts of a list are under few lists of
    /// clips, and testing a path against the bounds of a list walks the path.
    cached_clips_as_a_node_keeps_them: RefCell<Vec<ClipsAsANodeKeepsThem>>,
}

impl PlacementTables {
    pub fn new(
        tree: &VisualContextTree,
        spaces: RasterSpacesForPlacing,
        geometries: &[RasterSpaceGeometryForPlacing],
    ) -> Self {
        let spatial_node_moves_with_animation_samples = spatial_nodes_under_transform_animations(tree, |node| {
            spaces.spaces().iter().skip(1).all(|space| space.anchor != node)
        });
        let compositor_animates_anchor_of_space = spaces
            .spaces()
            .iter()
            .map(|space| is_animated_space(space) && !anchors_space_of_transform_the_page_changes(tree, space.anchor))
            .collect();
        let nearest_backdrop_to_keep_uncut = nearest_effects_at_or_above_where(tree, |effect, node| {
            Some(effect) != tree.root_isolation_effect
                && match &node.data {
                    EffectNodeData::Effects(effects) => effects.backdrop_filter.is_some(),
                    EffectNodeData::Mask(mask) => mask.masks_backdrop,
                    _ => false,
                }
        });
        let nearest_spreading_filter =
            nearest_effects_at_or_above_where(tree, |effect, _| filter_may_spread_at_some_sample(tree, effect));
        let mut spreading_filters_at_and_around = vec![0; tree.effect_nodes.len()];
        tree.visit_effect_nodes_parents_first(|index| {
            let parent = tree.effect_nodes[index].parent;
            let around = spreading_filters_at_and_around
                .get(parent.0 as usize)
                .copied()
                .unwrap_or(0);
            let filter_of_effect_spreads = nearest_spreading_filter[index] == EffectNodeIndex(index as u32);
            spreading_filters_at_and_around[index] = around + u32::from(filter_of_effect_spreads);
        });
        let deepest_space_and_backdrop_filter_read_rect_by_effect = tree
            .effect_nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                if spaces.spatial_moves_on_its_own(node.spatial) {
                    return None;
                }
                let space = spaces.deepest_space_of(node.spatial);
                match backdrop_filter_read_reach(tree, &geometries[space.0].raster, EffectNodeIndex(index as u32)) {
                    Reach::Within(read_rect) => Some((space, read_rect)),
                    _ => None,
                }
            })
            .collect();
        Self {
            spaces,
            spatial_node_moves_with_animation_samples,
            compositor_animates_anchor_of_space,
            nearest_backdrop_to_keep_uncut,
            nearest_spreading_filter,
            spreading_filters_at_and_around,
            frame_draws_backdrop_filter_of_effect: vec![false; tree.effect_nodes.len()],
            deepest_space_and_backdrop_filter_read_rect_by_effect,
            cached_composite_clips: RefCell::default(),
            cached_clips_as_a_node_keeps_them: RefCell::new(Vec::new()),
        }
    }

    /// Leaves the backdrop filters of the effects to the frame, which draws them within their clips wherever those are.
    /// Such a filter keeps nothing it filters, and nothing drawn above it, out of a space that leaves clips to apply
    /// when its rasters are composited.
    pub fn leave_backdrop_filters_to_frame(&mut self, frame_draws_backdrop_filter_of_effect: Vec<bool>) {
        debug_assert!(self.cached_composite_clips.borrow().is_empty());
        self.frame_draws_backdrop_filter_of_effect = frame_draws_backdrop_filter_of_effect;
    }

    pub fn frame_draws_backdrop_filter_of(&self, effect: EffectNodeIndex) -> bool {
        self.frame_draws_backdrop_filter_of_effect[effect.0 as usize]
    }

    pub fn spaces(&self) -> &[RasterSpace] {
        self.spaces.spaces()
    }

    pub fn deepest_space_of(&self, spatial: SpatialNodeIndex) -> RasterSpaceIndex {
        self.spaces.deepest_space_of(spatial)
    }

    pub fn deepest_space_of_content(&self, context: ContextRef) -> RasterSpaceIndex {
        self.spaces.deepest_space_of_content(context)
    }

    /// Clips to apply to the item's layer, or none if the space cannot represent its spatial node,
    /// its clips, or the area that an enclosing backdrop filter drawn in the same tiles needs to sample.
    pub fn composite_clips_in(
        &self,
        tree: &VisualContextTree,
        geometries: &[RasterSpaceGeometryForPlacing],
        context: ContextRef,
        space: RasterSpaceIndex,
        filters_drawn_in_tiles: BackdropFiltersDrawnInTiles,
    ) -> CompositeClipsInSpace {
        if !self.spaces.content_moves_with(context, space) {
            return None;
        }
        if space == RasterSpaceIndex::VIEWPORT || context.clip.is_none() {
            return Some(Arc::default());
        }
        // Once the item moves with the space, only its clips, the filters that read past them, and the backdrop they
        // must leave uncut matter.
        let mut backdrop = self.nearest_backdrop_to_keep_uncut(context.effect);
        if filters_drawn_in_tiles == BackdropFiltersDrawnInTiles::LeftToTilesByFrame {
            while !backdrop.is_none() && self.frame_draws_backdrop_filter_of(backdrop) {
                backdrop = self.nearest_backdrop_to_keep_uncut(tree.effect_nodes[backdrop.0 as usize].parent);
            }
        }
        let asked_about = ClipsAskedAbout {
            clip: context.clip,
            innermost_spreading_filter: self.nearest_spreading_filter_at_or_above(context.effect),
            backdrop_to_keep_uncut: backdrop,
            space,
        };
        self.cached_composite_clips
            .borrow_mut()
            .entry(asked_about)
            .or_insert_with(|| self.clips_in_space(tree, geometries, asked_about))
            .clone()
    }

    fn nearest_backdrop_to_keep_uncut(&self, effect: EffectNodeIndex) -> EffectNodeIndex {
        self.nearest_backdrop_to_keep_uncut
            .get(effect.0 as usize)
            .copied()
            .unwrap_or(EffectNodeIndex::NONE)
    }

    fn nearest_spreading_filter_at_or_above(&self, effect: EffectNodeIndex) -> EffectNodeIndex {
        self.nearest_spreading_filter
            .get(effect.0 as usize)
            .copied()
            .unwrap_or(EffectNodeIndex::NONE)
    }

    /// How many effects at and above `effect` have a filter that may spread what it filters.
    pub fn spreading_filters_at_and_around(&self, effect: EffectNodeIndex) -> u32 {
        self.spreading_filters_at_and_around
            .get(effect.0 as usize)
            .copied()
            .unwrap_or(0)
    }

    /// The clips that content of `clip` and `effect` is within, innermost first, each with how many of the effects
    /// around the content whose filter may spread it are around the clip too.
    fn clips_with_spreading_filters_around<'a>(
        &'a self,
        tree: &'a VisualContextTree,
        clip: ClipNodeIndex,
        effect: EffectNodeIndex,
    ) -> impl Iterator<Item = (ClipNodeIndex, u32)> + 'a {
        let mut innermost_filter = self.nearest_spreading_filter_at_or_above(effect);
        tree.clip_chain_from(clip).map(move |clip| {
            while !innermost_filter.is_none() && tree.effect_output_clip(innermost_filter) == clip {
                innermost_filter =
                    self.nearest_spreading_filter_at_or_above(tree.effect_nodes[innermost_filter.0 as usize].parent);
            }
            (clip, self.spreading_filters_at_and_around(innermost_filter))
        })
    }

    // How a frame composites rasters of `space` within `clip`, or none where it cannot.
    fn composite_form_of_clip(
        &self,
        tree: &VisualContextTree,
        clip: ClipNodeIndex,
        space: RasterSpaceIndex,
        spreading_filters_around: u32,
        geometries: &[RasterSpaceGeometryForPlacing],
    ) -> Option<CompositeClip> {
        let node = &tree.clip_nodes[clip.0 as usize];
        if self.spaces.spatial_moves_on_its_own(node.spatial) {
            return None;
        }
        let node_the_page_keeps_changing = self.spaces.clip_with_space_inside(clip);
        let clip_space = self.spaces.space_around_clip(clip, node.spatial, space);
        let world = &geometries[clip_space.0].raster.world;
        let translation = translation_if_only_translates(&world.draw_matrix(node.spatial))?;
        let data = match &node.data {
            ClipNodeData::Rect(data) if data.mode == ClipMode::Intersect => data,
            // A path is antialiased wherever it is, so it need not lie on whole device pixels.
            ClipNodeData::Path(data) => {
                let bounds = world.map_rect_to_root(node.spatial, data.bounding_rect.to_float());
                return Some(CompositeClip {
                    raster_space_index: clip_space,
                    spreading_filters_around,
                    rect: enclosing_int_rect_within_extent_limit(bounds),
                    corner_radii: Default::default(),
                    path: Some(CompositeClipPath {
                        path: data.path.clone(),
                        fill_rule: data.fill_rule,
                        path_to_clipped_pixels: AffineTransform {
                            values: [1.0, 0.0, 0.0, 1.0, translation.x, translation.y],
                        },
                    }),
                    node_the_page_keeps_changing,
                });
            }
            ClipNodeData::Rect(_) | ClipNodeData::Dead => return None,
        };
        let rect = world.map_rect_to_root(node.spatial, data.rect);
        // A clip of one axis alone clips as much at the extent limit as at its far edges on the other axis.
        let [left, top, right, bottom] = [rect.x, rect.y, rect.right(), rect.bottom()]
            .map(|edge| edge.clamp(-EXTENT_LIMIT_IN_DEVICE_PIXELS, EXTENT_LIMIT_IN_DEVICE_PIXELS));
        let edges_are_on_whole_device_pixels = [left, top, right, bottom]
            .iter()
            .all(|edge| (edge - edge.round()).abs() <= COMPOSITE_CLIP_EDGE_TOLERANCE_IN_DEVICE_PIXELS);
        if !edges_are_on_whole_device_pixels {
            return None;
        }
        Some(CompositeClip {
            raster_space_index: clip_space,
            spreading_filters_around,
            rect: IntRect::new(
                left.round() as i32,
                top.round() as i32,
                right.round() as i32 - left.round() as i32,
                bottom.round() as i32 - top.round() as i32,
            ),
            corner_radii: data.corner_radii,
            path: None,
            node_the_page_keeps_changing,
        })
    }

    fn clips_in_space(
        &self,
        tree: &VisualContextTree,
        geometries: &[RasterSpaceGeometryForPlacing],
        ClipsAskedAbout {
            clip,
            innermost_spreading_filter,
            backdrop_to_keep_uncut: mut backdrop,
            space,
        }: ClipsAskedAbout,
    ) -> CompositeClipsInSpace {
        let mut composite_clips = Vec::new();
        for (clip, spreading_filters_around) in
            self.clips_with_spreading_filters_around(tree, clip, innermost_spreading_filter)
        {
            if !geometries[space.0].raster.clip_is_left_to_composite(clip) {
                continue;
            }
            let composite_clip =
                self.composite_form_of_clip(tree, clip, space, spreading_filters_around, geometries)?;
            let space_of_clip = composite_clip.raster_space_index;
            if space_of_clip == space || !space_is_ancestor_or_self(self.spaces(), space_of_clip, space) {
                return None;
            }
            // A frame composites within clips that it scrolls or holds alone, which stay rects along its axes.
            if self.spaces()[space_of_clip.0].is_of_a_plane() || is_animated_space(&self.spaces()[space_of_clip.0]) {
                return None;
            }
            if composite_clips.contains(&composite_clip) {
                continue;
            }
            composite_clips.push(composite_clip);
        }
        if composite_clips.is_empty() {
            return Some(Arc::default());
        }
        if holds_more_rounded_clips_and_paths_than_a_node_may(&composite_clips) {
            return None;
        }
        while !backdrop.is_none() {
            if !self.composite_clips_cut_nothing_backdrop_filter_reads(backdrop, space, &composite_clips) {
                return None;
            }
            backdrop = self.nearest_backdrop_to_keep_uncut(tree.effect_nodes[backdrop.0 as usize].parent);
        }
        let mut cached_clips_as_a_node_keeps_them = self.cached_clips_as_a_node_keeps_them.borrow_mut();
        if let Some(cached) = cached_clips_as_a_node_keeps_them
            .iter()
            .find(|cached| cached.clips == composite_clips)
        {
            return Some(cached.kept_clips.clone());
        }
        let kept_clips: Arc<[CompositeClip]> = composite_clips_as_a_node_keeps_them(&composite_clips).into();
        cached_clips_as_a_node_keeps_them.push(ClipsAsANodeKeepsThem {
            clips: composite_clips,
            kept_clips: kept_clips.clone(),
        });
        Some(kept_clips)
    }

    /// Of the clips that a raster of `space` is composited within where it holds content of `contexts`, those up to
    /// `end_clip`, which each of the contexts is in, as a node keeps them. None where a frame would not composite within
    /// so many.
    pub fn composite_clips_up_to(
        &self,
        tree: &VisualContextTree,
        geometries: &[RasterSpaceGeometryForPlacing],
        contexts: impl Iterator<Item = ContextRef>,
        end_clip: ClipNodeIndex,
        space: RasterSpaceIndex,
    ) -> Option<Vec<CompositeClip>> {
        let mut clips_followed = FastSet::default();
        let mut composite_clips = Vec::new();
        for context in contexts {
            for (clip, spreading_filters_around) in self
                .clips_with_spreading_filters_around(tree, context.clip, context.effect)
                .take_while(|&(clip, _)| clip != end_clip && clips_followed.insert(clip))
            {
                if !geometries[space.0].raster.clip_is_left_to_composite(clip) {
                    continue;
                }
                let composite_clip =
                    self.composite_form_of_clip(tree, clip, space, spreading_filters_around, geometries)?;
                if !composite_clips.contains(&composite_clip) {
                    composite_clips.push(composite_clip);
                }
            }
        }
        let composite_clips = composite_clips_as_a_node_keeps_them(&composite_clips);
        (!holds_more_rounded_clips_and_paths_than_a_node_may(&composite_clips)).then_some(composite_clips)
    }

    fn composite_clips_cut_nothing_backdrop_filter_reads(
        &self,
        effect: EffectNodeIndex,
        space: RasterSpaceIndex,
        composite_clips: &[CompositeClip],
    ) -> bool {
        let Some((space_of_read_rect, read_rect)) =
            self.deepest_space_and_backdrop_filter_read_rect_by_effect[effect.0 as usize]
        else {
            return false;
        };
        if space_of_read_rect != space {
            return false;
        }
        let spaces = self.spaces.spaces();
        composite_clips.iter().all(|clip| {
            let mut read_rect_swept_over_anchor_translations = read_rect;
            let mut space_swept_through = space;
            while space_swept_through != clip.raster_space_index {
                // How far an animation takes what the filter reads is not worked out here.
                let anchor_is_animated = super::is_animated_space(&spaces[space_swept_through.0]);
                if space_swept_through == RasterSpaceIndex::VIEWPORT || anchor_is_animated {
                    return false;
                }
                read_rect_swept_over_anchor_translations = rect_swept_over_translations(
                    read_rect_swept_over_anchor_translations,
                    spaces[space_swept_through.0].lowest_anchor_translation,
                    spaces[space_swept_through.0].highest_anchor_translation,
                );
                space_swept_through = spaces[space_swept_through.0].parent_index;
            }
            clip.leaves_all_of(read_rect_swept_over_anchor_translations)
        })
    }

    /// Whether a sample of the compositor's animations can change how rasters of `space`, which `spatial` moves with,
    /// draw what is drawn in `spatial`, as a transform the compositor animates is between them.
    pub fn animation_samples_move_spatial_within_space(
        &self,
        spatial: SpatialNodeIndex,
        space: RasterSpaceIndex,
    ) -> bool {
        if self
            .spatial_node_moves_with_animation_samples
            .get(spatial.0 as usize)
            .copied()
            .unwrap_or(false)
        {
            return true;
        }
        let spaces = self.spaces.spaces();
        let mut space_of_spatial = self.deepest_space_of(spatial);
        while space_of_spatial != space && space_of_spatial != RasterSpaceIndex::VIEWPORT {
            if self.compositor_animates_anchor_of_space[space_of_spatial.0] {
                return true;
            }
            space_of_spatial = spaces[space_of_spatial.0].parent_index;
        }
        false
    }

    /// Whether what is drawn in `spatial` moves within rasters of `space`: it is in a space inside it, or moves on its
    /// own.
    pub fn spatial_moves_within_space(&self, spatial: SpatialNodeIndex, space: RasterSpaceIndex) -> bool {
        let deepest = self.deepest_space_of(spatial);
        (deepest != space && space_is_ancestor_or_self(self.spaces.spaces(), space, deepest))
            || self.spaces.spatial_moves_on_its_own(spatial)
    }

    /// Whether content of `context` rastered in `space` moves within it as an anchor of a space inside it scrolls, a
    /// sticky box sticks or the compositor animates a transform or a filter, so that where it lands holds at the
    /// current values only.
    pub fn context_moves_within_space(
        &self,
        tree: &VisualContextTree,
        context: ContextRef,
        space: RasterSpaceIndex,
        composited_boundary: EffectNodeIndex,
    ) -> bool {
        let moves_within_space = |spatial: SpatialNodeIndex| self.spatial_moves_within_space(spatial, space);
        let rastered_effects = || {
            tree.effect_chain_from(context.effect)
                .take_while(|&effect| effect != composited_boundary)
        };
        if self.spaces.effect_spread_moves_on_its_own(context.effect)
            && (composited_boundary.is_none()
                || rastered_effects().any(|effect| {
                    tree.effect_filter_is_animated(effect)
                        && crate::display_list::effect_geometry::filter_may_spread_at_some_sample(tree, effect)
                }))
        {
            return true;
        }
        if moves_within_space(context.spatial) {
            return true;
        }
        if tree
            .clip_chain_from(context.clip)
            .any(|clip| moves_within_space(tree.clip_nodes[clip.0 as usize].spatial))
        {
            return true;
        }
        rastered_effects().any(|effect| {
            tree.root_isolation_effect != Some(effect)
                && moves_within_space(tree.effect_nodes[effect.0 as usize].spatial)
        })
    }
}
