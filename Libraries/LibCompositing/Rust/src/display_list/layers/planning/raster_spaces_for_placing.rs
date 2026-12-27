/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The raster spaces that a plan places a list among, and the geometry of each, with what placing reads past what
//! rastering reads: the spatial nodes that move on their own relative to the spaces, the spaces inside clips that
//! content is in, the effects whose filters can spread their content farther on their own, the bounds of the clip
//! chains fixed in a space, and the extent of each space.

use crate::display_list::animated_transform_spaces::{
    LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS, RasterOfTransform, anchors_space_of_transform_the_page_changes,
    raster_of_transform_the_page_changes, raster_shown_pixel_for_pixel,
};
use crate::display_list::commands::{
    ClipNodeIndex, ContextRef, EffectNodeIndex, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX,
};
use crate::display_list::effect_geometry::filter_may_spread_at_some_sample;
use crate::display_list::movers_without_spaces::{MoverWithoutSpace, movers_without_spaces};
use crate::display_list::placement::{
    ClipChainBounds, RasterOfPlane, RasterSpace, RasterSpaceAnchorKind, RasterSpaceGeometry, RasterSpaceIndex,
    RasterSpaces, WhatEverySpaceOfTreeShares, compositor_scroll_record_of, enclosing_int_rect_within_extent_limit,
    extent_limit_rect, is_finite_rect, raster_space_anchors, space_and_ancestors_below_viewport,
    space_is_ancestor_or_self, space_moved_with, spatial_nodes_that_move_on_their_own_relative_to_spaces_at,
    spatial_nodes_whose_scroll_offset_placement_leaves_out, translation_if_only_translates,
};
use crate::display_list::plane_spaces::{plane_is_shown_in_perspective, raster_scale_of_plane};
use crate::display_list::reach::Reach;
use crate::host::FfiVisualAnimationTargetKind;
use crate::visual_context::{
    NodesThePageKeepsChanging, SpatialNodeTransforms, VisualContextTree, WorldTransformsWorkedOutAsRead,
};
use libgfx_rust::{FloatPoint, FloatRect, IntRect};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

const ANCHOR_TRANSLATION_ROUNDING_OVERSHOOT_IN_DEVICE_PIXELS: i32 = 1;
/// The most clips that the page keeps changing whose content gets a space.
const MAXIMUM_CLIP_SPACE_COUNT: usize = 16;

/// The rect that content within `rect` covers wherever a translation between `lowest` and `highest` takes it, with the
/// rounding of that translation to whole device pixels.
pub(super) fn rect_swept_over_translations(rect: IntRect, lowest: FloatPoint, highest: FloatPoint) -> IntRect {
    if rect.is_empty() {
        return rect;
    }
    let swept = FloatRect::new(
        rect.x as f32 + lowest.x,
        rect.y as f32 + lowest.y,
        rect.width as f32 + highest.x - lowest.x,
        rect.height as f32 + highest.y - lowest.y,
    );
    if !is_finite_rect(swept) {
        return enclosing_int_rect_within_extent_limit(extent_limit_rect());
    }
    let margin = ANCHOR_TRANSLATION_ROUNDING_OVERSHOOT_IN_DEVICE_PIXELS;
    enclosing_int_rect_within_extent_limit(swept).inflated_edges(margin, margin, margin, margin)
}

/// Per effect node, whether how far its filters spread its content can change while the list and the tree's structure
/// stay, as the compositor animates the filter of it or of an effect above it, and the filter spreads at some sample.
fn effects_whose_spread_moves_on_its_own(tree: &VisualContextTree) -> Vec<bool> {
    let mut spread_moves = vec![false; tree.effect_nodes.len()];
    if !tree
        .visual_animations()
        .iter()
        .any(|animation| animation.target_kind == FfiVisualAnimationTargetKind::Filter)
    {
        return spread_moves;
    }
    tree.visit_effect_nodes_parents_first(|index| {
        let node = &tree.effect_nodes[index];
        let effect = EffectNodeIndex(index as u32);
        let spread_of_parent_moves = !node.parent.is_none() && spread_moves[node.parent.0 as usize];
        spread_moves[index] = spread_of_parent_moves
            || (tree.effect_filter_is_animated(effect) && filter_may_spread_at_some_sample(tree, effect));
    });
    spread_moves
}

fn extent_of_space(
    tree: &VisualContextTree,
    spaces: &[RasterSpace],
    space: RasterSpaceIndex,
    world_with_anchors_of_space_at_origin: &WorldTransformsWorkedOutAsRead<'_>,
    viewport_rect: IntRect,
) -> IntRect {
    let world = world_with_anchors_of_space_at_origin;
    let unbounded = enclosing_int_rect_within_extent_limit(extent_limit_rect());
    let space = &spaces[space.0];
    if let RasterSpaceAnchorKind::AnimatedTransform { .. } | RasterSpaceAnchorKind::Plane { .. } = space.anchor_kind {
        return unbounded;
    }
    let extent_of_parent = || {
        if space.parent_index == RasterSpaceIndex::VIEWPORT {
            viewport_rect
        } else {
            extent_of_space(tree, spaces, space.parent_index, world, viewport_rect)
        }
    };
    if space.clip_around().is_some() {
        return extent_of_parent();
    }
    if let RasterSpaceAnchorKind::StickyBox { .. } = space.anchor_kind {
        let negated = |point: FloatPoint| FloatPoint {
            x: -point.x,
            y: -point.y,
        };
        let extent_of_parent_translated_back_by_every_box_offset = rect_swept_over_translations(
            extent_of_parent(),
            negated(space.highest_anchor_translation),
            negated(space.lowest_anchor_translation),
        );
        return extent_of_parent_translated_back_by_every_box_offset;
    }
    let Some(record) = compositor_scroll_record_of(tree, space.anchor) else {
        return unbounded;
    };
    let Some(scrollport_offset) =
        translation_if_only_translates(&world.draw_matrix(tree.spatial_nodes[space.anchor.0 as usize].parent))
    else {
        return unbounded;
    };
    let scrollport = record
        .scrollport_rect
        .to_float()
        .translated(scrollport_offset.x, scrollport_offset.y);
    let (minimum, maximum) = (record.min_scroll_offset, record.max_scroll_offset);
    let extent = FloatRect::new(
        scrollport.x + minimum.x.min(0.0),
        scrollport.y + minimum.y.min(0.0),
        scrollport.width + (maximum.x.max(0.0) - minimum.x.min(0.0)),
        scrollport.height + (maximum.y.max(0.0) - minimum.y.min(0.0)),
    );
    if !is_finite_rect(extent) {
        return unbounded;
    }
    enclosing_int_rect_within_extent_limit(extent)
}

/// Of the clips that the page keeps changing, those whose content gets a space, those around others first.
fn clips_with_spaces_inside(
    tree: &VisualContextTree,
    clips_the_page_keeps_changing: &[ClipNodeIndex],
) -> Vec<ClipNodeIndex> {
    let mut clips: Vec<ClipNodeIndex> = clips_the_page_keeps_changing
        .iter()
        .copied()
        .filter(|clip| {
            tree.clip_nodes
                .get(clip.0 as usize)
                .is_some_and(|node| node.data.is_live())
        })
        .take(MAXIMUM_CLIP_SPACE_COUNT)
        .collect();
    clips.sort_by_cached_key(|&clip| (tree.clip_chain_from(clip).count(), clip.0));
    clips
}

/// What plans of layers work out of a tree, the scrollers in use on it and the nodes the page keeps changing of it alone,
/// once for every plan under those: the anchors of the raster spaces the tree offers, how each that is a plane or a
/// transform the page changes is rastered, the clips whose content gets a space of its own, and per spatial node,
/// whether the node moves on its own relative to those spaces, and whether a plan leaves out the scroll offset of the
/// node.
#[derive(Debug)]
pub(super) struct RasterSpaceAnchorsOfTree {
    pub(super) scrollers_in_use: Arc<[SpatialNodeIndex]>,
    pub(super) anchors: Vec<SpatialNodeIndex>,
    clips_with_spaces_inside: Vec<ClipNodeIndex>,
    raster_by_plane: HashMap<u32, RasterOfPlane>,
    raster_by_transform_the_page_changes: HashMap<u32, RasterOfTransform>,
    spatial_node_moves_on_its_own: Arc<[bool]>,
    pub(super) leaves_out_scroll_offset_of_node: Vec<bool>,
    pub(super) movers_without_spaces: Arc<[MoverWithoutSpace]>,
}

impl RasterSpaceAnchorsOfTree {
    /// The anchors of `tree`, where a plane or a transform the page changes that `earlier` anchors of a tree with the
    /// same nodes rastered at a scale keeps that scale while it suits it, and so does what the compositor animates in a
    /// box that the page moves. A plane is rastered in its own coordinates where the tree shows it in perspective, where
    /// the plane around it is rastered so, and where the compositor animates a plane; any other plane is rastered as
    /// content of the space around the planes. A transform the page kept changing that is at rest has its content
    /// rastered as a frame shows it pixel for pixel, or has no space where no raster of its own does, so that what comes
    /// to rest is as sharp as if it had never moved. One in a box that the page goes on moving is not at rest.
    pub(super) fn of(
        tree: &VisualContextTree,
        scrollers_in_use: Arc<[SpatialNodeIndex]>,
        nodes_the_page_keeps_changing: &NodesThePageKeepsChanging,
        earlier: Option<&RasterSpaceAnchorsOfTree>,
    ) -> Self {
        let page_moves_a_box_around = |node: SpatialNodeIndex| {
            let nodes = nodes_the_page_keeps_changing;
            std::iter::successors(Some(node), |node| Some(tree.spatial_nodes[node.0 as usize].parent))
                .skip(1)
                .take_while(|&around| around != VISUAL_VIEWPORT_NODE_INDEX)
                .any(|around| nodes.transforms.contains(&around) && !nodes.transforms_at_rest.contains(&around))
        };
        let raster_of_transforms_at_rest: HashMap<u32, Option<RasterOfTransform>> = nodes_the_page_keeps_changing
            .transforms_at_rest
            .iter()
            .filter(|node| tree.is_css_transform(**node) && !page_moves_a_box_around(**node))
            .map(|&node| (node.0, raster_shown_pixel_for_pixel(tree, node)))
            .collect();
        let transforms_that_move_or_show_pixel_for_pixel: Vec<SpatialNodeIndex> = nodes_the_page_keeps_changing
            .transforms
            .iter()
            .copied()
            .filter(|node| !matches!(raster_of_transforms_at_rest.get(&node.0), Some(None)))
            .collect();
        let anchors = raster_space_anchors(tree, &scrollers_in_use, &transforms_that_move_or_show_pixel_for_pixel);
        // No other anchor is in a context that sorts its planes by depth.
        let roots_of_contexts_sorting_planes_by_depth = tree.roots_of_contexts_sorting_planes_by_depth();
        let compositor_animates_a_plane = tree.transform_animation_animates_plane_of_sorting_context();
        let mut raster_by_plane: HashMap<u32, RasterOfPlane> = HashMap::new();
        for &plane in anchors
            .iter()
            .filter(|anchor| roots_of_contexts_sorting_planes_by_depth[anchor.0 as usize].is_some())
        {
            let mut plane_around = tree.spatial_nodes[plane.0 as usize].parent;
            while plane_around != VISUAL_VIEWPORT_NODE_INDEX && !raster_by_plane.contains_key(&plane_around.0) {
                plane_around = tree.spatial_nodes[plane_around.0 as usize].parent;
            }
            let plane_around_is_rastered_in_own_coordinates = matches!(
                raster_by_plane.get(&plane_around.0),
                Some(RasterOfPlane::InOwnCoordinates { .. })
            );
            let raster = if compositor_animates_a_plane
                || plane_around_is_rastered_in_own_coordinates
                || plane_is_shown_in_perspective(tree, plane)
            {
                let earlier_raster_scale = earlier.and_then(|earlier| match earlier.raster_by_plane.get(&plane.0) {
                    Some(RasterOfPlane::InOwnCoordinates { raster_scale }) => Some(*raster_scale),
                    _ => None,
                });
                RasterOfPlane::InOwnCoordinates {
                    raster_scale: raster_scale_of_plane(tree, plane, earlier_raster_scale),
                }
            } else {
                RasterOfPlane::AsContentOfSpaceAround
            };
            raster_by_plane.insert(plane.0, raster);
        }
        let raster_by_transform_the_page_changes = anchors
            .iter()
            .filter(|&&anchor| {
                !raster_by_plane.contains_key(&anchor.0)
                    && (anchors_space_of_transform_the_page_changes(tree, anchor)
                        || (tree.is_css_transform(anchor) && page_moves_a_box_around(anchor)))
            })
            .map(|&anchor| {
                let raster = raster_of_transforms_at_rest
                    .get(&anchor.0)
                    .copied()
                    .flatten()
                    .unwrap_or_else(|| {
                        let earlier_raster = earlier
                            .and_then(|earlier| earlier.raster_by_transform_the_page_changes.get(&anchor.0).copied());
                        raster_of_transform_the_page_changes(tree, anchor, earlier_raster)
                    });
                (anchor.0, raster)
            })
            .collect();
        let spatial_node_moves_on_its_own =
            spatial_nodes_that_move_on_their_own_relative_to_spaces_at(tree, &scrollers_in_use, &anchors);
        Self {
            clips_with_spaces_inside: clips_with_spaces_inside(tree, &nodes_the_page_keeps_changing.clips),
            raster_by_plane,
            raster_by_transform_the_page_changes,
            leaves_out_scroll_offset_of_node: spatial_nodes_whose_scroll_offset_placement_leaves_out(
                tree,
                &scrollers_in_use,
                &anchors,
                spatial_node_moves_on_its_own.clone(),
            ),
            movers_without_spaces: movers_without_spaces(
                tree,
                &scrollers_in_use,
                &transforms_that_move_or_show_pixel_for_pixel,
                &anchors,
            )
            .into(),
            scrollers_in_use,
            anchors,
            spatial_node_moves_on_its_own: spatial_node_moves_on_its_own.into(),
        }
    }
}

/// Which of the raster spaces inside clips the content of each clip is in.
#[derive(Debug, Default)]
struct SpacesInsideClips {
    /// Each with the space that it moves with, those inside others after them.
    spaces: Vec<(RasterSpaceIndex, RasterSpaceIndex)>,
    /// Per clip node, a bit for each of `spaces` that is inside the clip or one around it. Empty where there are none.
    spaces_of_clip: Vec<u32>,
}

const _: () = assert!(MAXIMUM_CLIP_SPACE_COUNT <= u32::BITS as usize);

impl SpacesInsideClips {
    fn of(tree: &VisualContextTree, spaces: &[RasterSpace]) -> Self {
        let mut spaces_inside_clips = Self::default();
        for (index, space) in spaces.iter().enumerate() {
            if let Some(clip) = space.clip_around() {
                spaces_inside_clips.spaces_of_clip.resize(tree.clip_nodes.len(), 0);
                spaces_inside_clips.spaces_of_clip[clip.0 as usize] |= 1 << spaces_inside_clips.spaces.len();
                let space = RasterSpaceIndex(index);
                spaces_inside_clips
                    .spaces
                    .push((space, space_moved_with(spaces, space)));
            }
        }
        if !spaces_inside_clips.spaces.is_empty() {
            tree.visit_clip_nodes_parents_first(|index| {
                let parent = tree.clip_nodes[index].parent;
                if !parent.is_none() {
                    spaces_inside_clips.spaces_of_clip[index] |= spaces_inside_clips.spaces_of_clip[parent.0 as usize];
                }
            });
        }
        spaces_inside_clips
    }

    /// The innermost space of the clips from `clip` up among those that move with `space`.
    fn innermost_of(&self, clip: ClipNodeIndex, space: RasterSpaceIndex) -> Option<RasterSpaceIndex> {
        let spaces_of_clip = self.spaces_of_clip.get(clip.0 as usize).copied().unwrap_or(0);
        self.spaces
            .iter()
            .enumerate()
            .rev()
            .find(|(position, (_, space_moved_with))| {
                spaces_of_clip & (1 << position) != 0 && *space_moved_with == space
            })
            .map(|(_, &(space_inside_clip, _))| space_inside_clip)
    }
}

/// The raster spaces of a tree at a set of anchors, with what placing a list among them reads past what rastering
/// reads: per spatial node, whether it moves on its own relative to the spaces, per clip, the spaces inside clips that
/// its content is in, and per effect node, whether how far its filters spread its content moves on its own.
#[derive(Debug)]
pub(super) struct RasterSpacesForPlacing {
    raster_spaces: RasterSpaces,
    spaces_inside_clips: SpacesInsideClips,
    spatial_node_moves_on_its_own: Arc<[bool]>,
    effect_node_spread_moves_on_its_own: Vec<bool>,
}

impl RasterSpacesForPlacing {
    /// The spaces at the anchors of `tree`, without the extent of each but the viewport's, which placing reads of the
    /// geometry of each space.
    pub(super) fn at_anchors(
        tree: &VisualContextTree,
        anchors_of_tree: &RasterSpaceAnchorsOfTree,
        viewport_rect: IntRect,
    ) -> Self {
        let spaces = RasterSpaces::spaces_at_anchors(
            tree,
            &anchors_of_tree.anchors,
            |anchor| anchors_of_tree.raster_by_plane.get(&anchor.0).copied(),
            |anchor| {
                anchors_of_tree
                    .raster_by_transform_the_page_changes
                    .get(&anchor.0)
                    .copied()
            },
            viewport_rect,
        );
        debug_assert!(
            spaces
                .iter()
                .skip(1)
                .map(|space| space.anchor)
                .eq(anchors_of_tree.anchors.iter().copied()),
            "every anchor of a tree has a space"
        );
        let spaces = RasterSpaces::with_spaces_inside_clips(tree, spaces, &anchors_of_tree.clips_with_spaces_inside);
        let raster_spaces = RasterSpaces::of_spaces(tree, spaces);
        Self {
            spaces_inside_clips: SpacesInsideClips::of(tree, raster_spaces.spaces()),
            spatial_node_moves_on_its_own: anchors_of_tree.spatial_node_moves_on_its_own.clone(),
            effect_node_spread_moves_on_its_own: effects_whose_spread_moves_on_its_own(tree),
            raster_spaces,
        }
    }

    /// `tree`, which the spaces are of, as a plan reads it that is to hold while the page goes on changing the clips with
    /// spaces inside them: with these cutting nothing as far around them as the page can take their edges meanwhile.
    /// None where there are none.
    pub(super) fn tree_with_leeway_around_clips(&self, tree: &VisualContextTree) -> Option<VisualContextTree> {
        let clips = self.spaces().iter().filter_map(RasterSpace::clip_around);
        let tree_with_leeway = tree.with_leeway_around_clips(clips, LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS)?;
        // What a list keeps for the tree reads no clips.
        tree_with_leeway.show_with_the_tiles_of(tree);
        Some(tree_with_leeway)
    }

    pub(super) fn spaces(&self) -> &[RasterSpace] {
        self.raster_spaces.spaces()
    }

    pub(super) fn deepest_space_of(&self, spatial: SpatialNodeIndex) -> RasterSpaceIndex {
        self.raster_spaces.deepest_space_of(spatial)
    }

    /// The deepest space that holds content of `context`: the one that its spatial node moves with, or the innermost of
    /// the spaces inside the clips around it that move with that one.
    pub(super) fn deepest_space_of_content(&self, context: ContextRef) -> RasterSpaceIndex {
        let space = self.deepest_space_of(context.spatial);
        self.spaces_inside_clips
            .innermost_of(context.clip, space)
            .unwrap_or(space)
    }

    /// Whether content of `context` moves with `space`, inside the clips that it is the space inside of.
    pub(super) fn content_moves_with(&self, context: ContextRef, space: RasterSpaceIndex) -> bool {
        space_is_ancestor_or_self(self.spaces(), space, self.deepest_space_of_content(context))
    }

    /// The node of `clip` if there is a space inside it.
    pub(super) fn clip_with_space_inside(&self, clip: ClipNodeIndex) -> Option<ClipNodeIndex> {
        self.spaces_inside_clips
            .spaces
            .iter()
            .any(|(space, _)| self.spaces()[space.0].clip_around() == Some(clip))
            .then_some(clip)
    }

    /// Whether content of `clip` is inside the clip that `space` is the space inside of.
    pub(super) fn clip_is_in_clip_around_space(&self, clip: ClipNodeIndex, space: RasterSpaceIndex) -> bool {
        let SpacesInsideClips { spaces, spaces_of_clip } = &self.spaces_inside_clips;
        let spaces_of_clip = spaces_of_clip.get(clip.0 as usize).copied().unwrap_or(0);
        spaces
            .iter()
            .position(|&(space_inside_clip, _)| space_inside_clip == space)
            .is_some_and(|position| spaces_of_clip & (1 << position) != 0)
    }

    /// The space whose coordinates a frame composites rasters of `space` within `clip`, a clip of `spatial`, in: the
    /// space around the one inside the clip for rasters of that one and of those in it, and the space that the clip
    /// moves with for others.
    pub(super) fn space_around_clip(
        &self,
        clip: ClipNodeIndex,
        spatial: SpatialNodeIndex,
        space: RasterSpaceIndex,
    ) -> RasterSpaceIndex {
        let spaces = self.spaces();
        space_and_ancestors_below_viewport(spaces, space)
            .find(|space| spaces[space.0].clip_around() == Some(clip))
            .map_or_else(
                || self.deepest_space_of(spatial),
                |space_inside_clip| spaces[space_inside_clip.0].parent_index,
            )
    }

    pub(super) fn spatial_moves_on_its_own(&self, spatial: SpatialNodeIndex) -> bool {
        self.spatial_node_moves_on_its_own
            .get(spatial.0 as usize)
            .copied()
            .unwrap_or(false)
    }

    pub(super) fn effect_spread_moves_on_its_own(&self, effect: EffectNodeIndex) -> bool {
        !effect.is_none()
            && self
                .effect_node_spread_moves_on_its_own
                .get(effect.0 as usize)
                .copied()
                .unwrap_or(false)
    }
}

/// The geometry of one raster space, with what placing a list in it reads past what rastering reads: the bounds of
/// the clip chains fixed in the space, and the extent of the space.
pub(super) struct RasterSpaceGeometryForPlacing<'a> {
    pub(super) raster: RasterSpaceGeometry<'a>,
    pub(super) fixed_clip_bounds: RefCell<ClipChainBounds>,
    pub(super) extent: IntRect,
}

impl<'a> RasterSpaceGeometryForPlacing<'a> {
    fn new(
        tree: &'a VisualContextTree,
        spaces: &RasterSpacesForPlacing,
        space: RasterSpaceIndex,
        scroll_offsets: Arc<[FloatPoint]>,
        viewport_rect: IntRect,
        what_every_space_of_tree_shares: &Arc<WhatEverySpaceOfTreeShares>,
        world_of_viewport_space: Option<&Rc<WorldTransformsWorkedOutAsRead<'a>>>,
    ) -> Self {
        let raster = match world_of_viewport_space {
            Some(world) if spaces.spaces()[space.0].raster_root().is_none() => RasterSpaceGeometry::with_world(
                &spaces.raster_spaces,
                space,
                scroll_offsets,
                world.clone(),
                what_every_space_of_tree_shares,
            ),
            _ => RasterSpaceGeometry::new(
                tree,
                &spaces.raster_spaces,
                space,
                scroll_offsets,
                what_every_space_of_tree_shares,
            ),
        };
        let extent = if space == RasterSpaceIndex::VIEWPORT {
            viewport_rect
        } else {
            extent_of_space(tree, spaces.spaces(), space, &raster.world, viewport_rect)
        };
        Self {
            raster,
            fixed_clip_bounds: RefCell::default(),
            extent,
        }
    }

    pub(super) fn part_of_extent_reached_by(&self, reach: Reach<IntRect>) -> IntRect {
        reach.part_of(self.extent)
    }
}

/// The geometry of each of `spaces`, which are at anchors of `tree`, in the device pixels of the viewport.
pub(super) fn geometries_of_spaces<'a>(
    tree: &'a VisualContextTree,
    spaces: &RasterSpacesForPlacing,
    scroll_offsets: &[FloatPoint],
    viewport_rect: IntRect,
) -> Vec<RasterSpaceGeometryForPlacing<'a>> {
    let what_every_space_of_tree_shares = WhatEverySpaceOfTreeShares::of(tree);
    // A plan already sets every anchor's offset to zero. All spaces can share these offsets, including
    // animated spaces that need their own world transforms.
    let scroll_offsets: Arc<[FloatPoint]> = scroll_offsets.into();
    let geometry_of_viewport_space = RasterSpaceGeometryForPlacing::new(
        tree,
        spaces,
        RasterSpaceIndex::VIEWPORT,
        scroll_offsets.clone(),
        viewport_rect,
        &what_every_space_of_tree_shares,
        None,
    );
    let world_of_viewport_space = geometry_of_viewport_space.raster.world.clone();
    std::iter::once(geometry_of_viewport_space)
        .chain((1..spaces.spaces().len()).map(|space| {
            RasterSpaceGeometryForPlacing::new(
                tree,
                spaces,
                RasterSpaceIndex(space),
                scroll_offsets.clone(),
                viewport_rect,
                &what_every_space_of_tree_shares,
                Some(&world_of_viewport_space),
            )
        }))
        .collect()
}
