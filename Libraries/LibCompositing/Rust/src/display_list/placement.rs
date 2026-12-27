/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where the content of a display list can be rastered: the raster spaces a visual context tree offers, anchored at
//! the document's scroller, the scrollers in use and the sticky boxes within them, the space each visual context is
//! placed in and the clips left to apply when its rasters are composited, and the runs that are placed together
//! because they hold whole group effects.

use crate::display_list::animated_transform_spaces::{
    MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT, RasterOfTransform, SpaceOfTransform, animated_transform_anchors,
    raster_scale_of, roots_of_transform_animations,
};
use crate::display_list::commands::{
    ClipMode, ClipNodeIndex, ContextRef, DisplayListCommandRun, EffectNodeIndex, SpatialNodeIndex,
    VISUAL_VIEWPORT_NODE_INDEX,
};
use crate::display_list::effect_geometry::{Extent, FiltersOfEffects, changed_extent_through_filters};
use crate::display_list::plane_spaces::{MAXIMUM_PLANE_SPACE_COUNT, plane_anchors};
use crate::display_list::reach::Reach;
use crate::visual_context::queries::{StickyOffsetRange, TreeCullingScratch};
use crate::visual_context::world_transforms::{
    bounds_of_projected_rect_if_corners_in_front_of_eye, translation_on_whole_device_pixels,
};
use crate::visual_context::{
    ClipNodeData, CompositorScrollNodeRecord, EntriesWorkedOutAsRead, RasterRoot, RectMapping, SpatialData,
    SpatialNodeTransforms, StickyData, VisualContextTree, WorldTransformsWorkedOutAsRead,
};
use libgfx_rust::path::Path;
use libgfx_rust::{
    AffineTransform, CornerRadii, FloatMatrix4x4, FloatPoint, FloatRect, IntPoint, IntRect, WindingRule,
    enclosing_int_rect,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::rc::Rc;
use std::sync::Arc;

/// The index of a raster space among the spaces of a placement, each after the space it is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RasterSpaceIndex(pub usize);

impl RasterSpaceIndex {
    pub const VIEWPORT: Self = Self(0);
}

/// The most scrollers that get spaces, the document's among them.
pub const MAXIMUM_SCROLLER_SPACE_COUNT: usize = 7;
// Enough for twenty section headers and a row of sticky table headers.
const MAXIMUM_STICKY_BOX_SPACE_COUNT: usize = 32;
/// The most anchors that a placement makes spaces at.
const MAXIMUM_RASTER_SPACE_ANCHOR_COUNT: usize = MAXIMUM_SCROLLER_SPACE_COUNT
    + MAXIMUM_STICKY_BOX_SPACE_COUNT
    + MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT
    + MAXIMUM_PLANE_SPACE_COUNT;
/// The most clips with rounded corners or a path that the rasters of a node are composited within, each of which a
/// frame applies on its own.
pub(super) const MAXIMUM_ROUNDED_OR_PATH_COMPOSITE_CLIP_COUNT_OF_NODE: usize = 8;
/// How far past its bounds antialiasing can show content.
pub(crate) const ANTIALIASING_MARGIN_IN_DEVICE_PIXELS: i32 = 3;
const COMPOSITE_CLIP_EDGE_TOLERANCE_IN_DEVICE_PIXELS: f32 = 1.0 / 64.0;
const LARGEST_DEVICE_PIXEL_RATIO_EXTENTS_COVER_PAGES_AT: f32 = 8.0;
// Small enough that a rect twice as wide still fits in an `IntRect`.
pub(crate) const EXTENT_LIMIT_IN_DEVICE_PIXELS: f32 =
    (crate::css_pixels::MAX_INTEGER_VALUE as f32 + 1.0) * LARGEST_DEVICE_PIXEL_RATIO_EXTENTS_COVER_PAGES_AT;

pub fn extent_limit_rect() -> FloatRect {
    FloatRect::new(
        -EXTENT_LIMIT_IN_DEVICE_PIXELS,
        -EXTENT_LIMIT_IN_DEVICE_PIXELS,
        2.0 * EXTENT_LIMIT_IN_DEVICE_PIXELS,
        2.0 * EXTENT_LIMIT_IN_DEVICE_PIXELS,
    )
}

/// What the anchor of a space is, which decides how its translation is rounded and what the dump calls the space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RasterSpaceAnchorKind {
    Viewport,
    /// The scroll node that scrolls the viewport, whose content is the document.
    ViewportScroller,
    Scroller,
    /// A sticky box, laid out at `border_box_origin`, which its translation is rounded relative to as world transforms
    /// round it.
    StickyBox {
        border_box_origin: FloatPoint,
    },
    /// A spatial node whose transform the compositor animates or the page changes, whose content is rastered in its own
    /// coordinates times `raster_scale`, moved by `raster_translation`, and composited through the transform each frame.
    AnimatedTransform {
        raster_scale: f32,
        raster_translation: FloatPoint,
    },
    /// A plane of a 3D rendering context that sorts its planes by depth: the node its content is drawn in, whose content
    /// is rastered as `raster` says and composited in the order the depth sort gives the planes of the context.
    Plane {
        raster: RasterOfPlane,
    },
    /// The anchor of the space that `clip` moves with, once more, for what of the content of that space is inside the
    /// clip. The space holds that content in the same coordinates, without the clip, which the page keeps changing: a
    /// frame composites the rasters within it. It is in no space that the compositor animates or that is of a plane,
    /// and only others of its kind are in it.
    InsideClip {
        clip: ClipNodeIndex,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RasterOfPlane {
    /// Through the plane's matrix, in the raster coordinates of the space around the planes, where the frame composites
    /// it as it does that space: a plane the frame shows without perspective.
    AsContentOfSpaceAround,
    /// In the coordinates of the plane's node times `raster_scale`, composited through the node's matrix to the frame
    /// each frame.
    InOwnCoordinates { raster_scale: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterSpace {
    pub anchor: SpatialNodeIndex,
    /// Names the space by its anchor's scroll node or sticky box as the page knows it, which outlives the tree and its
    /// indices.
    pub identity: u64,
    pub parent_index: RasterSpaceIndex,
    pub anchor_kind: RasterSpaceAnchorKind,
    /// How far the anchor can translate its content: the negated scroll range of a scroller, the offset range of a
    /// sticky box.
    pub lowest_anchor_translation: FloatPoint,
    pub highest_anchor_translation: FloatPoint,
    /// Where content that moves with the anchor can show, in the space's raster coordinates: a scroller's scrollport
    /// over the whole scroll range, and for a sticky box the extent of the space around it wherever the box is held.
    /// For the viewport's space, the viewport.
    pub extent: IntRect,
}

impl RasterSpace {
    pub(crate) fn of_viewport(viewport_rect: IntRect) -> Self {
        Self {
            anchor: VISUAL_VIEWPORT_NODE_INDEX,
            identity: 0,
            parent_index: RasterSpaceIndex::VIEWPORT,
            anchor_kind: RasterSpaceAnchorKind::Viewport,
            lowest_anchor_translation: FloatPoint::default(),
            highest_anchor_translation: FloatPoint::default(),
            extent: viewport_rect,
        }
    }

    /// For a space whose anchor the compositor animates, or the space of a plane, the root its rasters map its anchor's
    /// content from.
    pub fn raster_root(&self) -> Option<RasterRoot> {
        match self.anchor_kind {
            RasterSpaceAnchorKind::AnimatedTransform {
                raster_scale,
                raster_translation,
            } => Some(RasterRoot {
                anchor: self.anchor,
                raster_scale,
                raster_translation,
            }),
            RasterSpaceAnchorKind::Plane {
                raster: RasterOfPlane::InOwnCoordinates { raster_scale },
            } => Some(RasterRoot {
                anchor: self.anchor,
                raster_scale,
                raster_translation: FloatPoint::default(),
            }),
            _ => None,
        }
    }

    /// The transform that this is the space of, where the compositor animates its anchor or the page changes it.
    pub(crate) fn space_of_transform(&self) -> Option<SpaceOfTransform> {
        let RasterSpaceAnchorKind::AnimatedTransform {
            raster_scale,
            raster_translation,
        } = self.anchor_kind
        else {
            return None;
        };
        Some(SpaceOfTransform {
            anchor: self.anchor,
            raster: RasterOfTransform {
                scale: raster_scale,
                translation: raster_translation,
            },
        })
    }

    pub fn is_of_a_plane(&self) -> bool {
        matches!(self.anchor_kind, RasterSpaceAnchorKind::Plane { .. })
    }

    /// The clip that the space holds the content inside of, if it is such a space.
    pub(crate) fn clip_around(&self) -> Option<ClipNodeIndex> {
        match self.anchor_kind {
            RasterSpaceAnchorKind::InsideClip { clip } => Some(clip),
            _ => None,
        }
    }

    /// How far the anchor, scrolled by `offset`, takes the content of the space within the space it is in.
    pub fn anchor_translation_on_whole_device_pixels(&self, offset: FloatPoint) -> IntPoint {
        let sticky_box_origin = match self.anchor_kind {
            RasterSpaceAnchorKind::StickyBox { border_box_origin } => Some(border_box_origin),
            // The space it is in moves with the same anchor.
            RasterSpaceAnchorKind::InsideClip { .. } => return IntPoint::default(),
            _ => None,
        };
        let translation = translation_on_whole_device_pixels(offset, sticky_box_origin);
        IntPoint {
            x: translation.x as i32,
            y: translation.y as i32,
        }
    }
}

/// A rect, with rounded corners or not, or a path within the rect, that rasters of content are clipped to as they are
/// composited, in the raster coordinates of a space whose anchor the content does not move with.
#[derive(Clone, Debug, PartialEq)]
pub struct CompositeClip {
    pub raster_space_index: RasterSpaceIndex,
    /// How many of the effects that the clip is inside have a filter that may spread what it filters. Such a filter
    /// reads past the clips around it, and only within those inside it.
    pub spreading_filters_around: u32,
    pub rect: IntRect,
    pub corner_radii: CornerRadii,
    pub path: Option<CompositeClipPath>,
    /// The node of a clip that the page keeps changing, which names the clip whatever it clips to.
    pub node_the_page_keeps_changing: Option<ClipNodeIndex>,
}

impl CompositeClip {
    pub fn is_rounded(&self) -> bool {
        self.corner_radii.has_any_radius()
    }

    /// Whether the clip cuts nothing within its rect, as it has no rounded corners and no path.
    pub fn is_plain_rect(&self) -> bool {
        !self.is_rounded() && self.path.is_none()
    }

    /// The rect of the clip in the viewport, where a frame composites each raster space at `composite_offsets`.
    pub fn rect_in_viewport(&self, composite_offsets: &[IntPoint]) -> IntRect {
        let offset = composite_offsets[self.raster_space_index.0];
        self.rect.translated(offset.x, offset.y)
    }
}

/// What a frame clips rasters to where it composites them within a clip of a tree.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShapeOfCompositeClip {
    pub rect: IntRect,
    pub corner_radii: CornerRadii,
    pub path: Option<CompositeClipPath>,
}

impl ShapeOfCompositeClip {
    /// The shape of the clip of `data` in pixels that are `translation` from the coordinates of its node, with the edges
    /// of a rect on the whole pixels nearest to them. None for a clip that leaves what is outside it.
    pub fn of(data: &ClipNodeData, translation: FloatPoint) -> Option<Self> {
        let bounds = data.bounds()?.translated(translation.x, translation.y);
        Some(match data {
            ClipNodeData::Path(data) => Self {
                rect: enclosing_int_rect_within_extent_limit(bounds),
                corner_radii: CornerRadii::default(),
                path: Some(CompositeClipPath {
                    path: data.path.clone(),
                    fill_rule: data.fill_rule,
                    path_to_clipped_pixels: AffineTransform {
                        values: [1.0, 0.0, 0.0, 1.0, translation.x, translation.y],
                    },
                }),
            },
            ClipNodeData::Rect(data) => {
                let [left, top, right, bottom] = edges_within_extent_limit(bounds).map(|edge| edge.round() as i32);
                Self {
                    rect: IntRect::new(left, top, right - left, bottom - top),
                    corner_radii: data.corner_radii,
                    path: None,
                }
            }
            ClipNodeData::Dead => return None,
        })
    }

    /// Whether frames can composite rasters within the clip of `data` as content rastered within it shows, where the
    /// pixels are `translation` from the coordinates of its node: a path is antialiased wherever it is, but what the
    /// edges of a rect cut between device pixels is not.
    pub fn frames_can_composite_within(data: &ClipNodeData, translation: FloatPoint) -> bool {
        let edge_is_on_whole_device_pixel =
            |edge: f32| (edge - edge.round()).abs() <= COMPOSITE_CLIP_EDGE_TOLERANCE_IN_DEVICE_PIXELS;
        data.bounds().is_some_and(|bounds| {
            matches!(data, ClipNodeData::Path(_))
                || edges_within_extent_limit(bounds.translated(translation.x, translation.y))
                    .into_iter()
                    .all(edge_is_on_whole_device_pixel)
        })
    }
}

// The left, top, right and bottom edges of a clip. One of one axis alone clips as much at the extent limit as at its far
// edges on the other axis.
fn edges_within_extent_limit(rect: FloatRect) -> [f32; 4] {
    [rect.x, rect.y, rect.right(), rect.bottom()]
        .map(|edge| edge.clamp(-EXTENT_LIMIT_IN_DEVICE_PIXELS, EXTENT_LIMIT_IN_DEVICE_PIXELS))
}

/// A path that rasters of content are clipped to as they are composited. The path stays in the coordinates of its clip
/// node, which `path_to_clipped_pixels` takes to the pixels the path clips: the raster coordinates of a space in a
/// plan, and the pixels of the raster in a frame.
#[derive(Clone, Debug)]
pub struct CompositeClipPath {
    pub path: Arc<Path>,
    pub fill_rule: WindingRule,
    pub path_to_clipped_pixels: AffineTransform,
}

// Two trees of one page hold paths that are alike as two objects, and the clips of one tree share one.
impl PartialEq for CompositeClipPath {
    fn eq(&self, other: &Self) -> bool {
        self.fill_rule == other.fill_rule
            && self.path_to_clipped_pixels == other.path_to_clipped_pixels
            && (Arc::ptr_eq(&self.path, &other.path) || self.path == other.path)
    }
}

impl CompositeClipPath {
    pub fn translated(&self, x: f32, y: f32) -> Self {
        let [a, b, c, d, e, f] = self.path_to_clipped_pixels.values;
        Self {
            path: self.path.clone(),
            fill_rule: self.fill_rule,
            path_to_clipped_pixels: AffineTransform {
                values: [a, b, c, d, e + x, f + y],
            },
        }
    }

    pub fn scaled(&self, factor: f32) -> Self {
        Self {
            path: self.path.clone(),
            fill_rule: self.fill_rule,
            path_to_clipped_pixels: AffineTransform {
                values: self.path_to_clipped_pixels.values.map(|value| value * factor),
            },
        }
    }

    /// Whether the path surely leaves all of `rect_in_clipped_pixels` unclipped.
    pub fn leaves_all_of(&self, rect_in_clipped_pixels: FloatRect) -> bool {
        let Some(clipped_pixels_to_path) = self.path_to_clipped_pixels.inverse() else {
            return false;
        };
        self.path
            .surely_covers_rect(clipped_pixels_to_path.map_rect(rect_in_clipped_pixels), self.fill_rule)
    }

    /// Hashes the path and where it clips, as what two plans or two frames clip alike hash alike.
    pub fn hash_into(&self, hasher: &mut impl Hasher) {
        hasher.write_u8(self.fill_rule as u8);
        for value in self.path_to_clipped_pixels.values {
            hasher.write_u32(value.to_bits());
        }
        hasher.write_usize(self.path.verbs().len());
        for verb in self.path.verbs() {
            hasher.write_u8(*verb as u8);
        }
        for point in self.path.points() {
            hasher.write_u32(point.x.to_bits());
            hasher.write_u32(point.y.to_bits());
        }
        for weight in self.path.conic_weights() {
            hasher.write_u32(weight.to_bits());
        }
    }
}

pub(crate) fn space_and_ancestors_below_viewport(
    spaces: &[RasterSpace],
    mut space: RasterSpaceIndex,
) -> impl Iterator<Item = RasterSpaceIndex> + '_ {
    std::iter::from_fn(move || {
        if space == RasterSpaceIndex::VIEWPORT {
            return None;
        }
        let current = space;
        space = spaces[space.0].parent_index;
        Some(current)
    })
}

/// The space of `spaces` whose anchor moves the content of `space`: the space itself, or for one inside clips, the space
/// that these move with.
pub(crate) fn space_moved_with(spaces: &[RasterSpace], mut space: RasterSpaceIndex) -> RasterSpaceIndex {
    while spaces[space.0].clip_around().is_some() {
        space = spaces[space.0].parent_index;
    }
    space
}

pub(crate) fn space_is_ancestor_or_self(
    spaces: &[RasterSpace],
    ancestor: RasterSpaceIndex,
    mut space: RasterSpaceIndex,
) -> bool {
    loop {
        if space == ancestor {
            return true;
        }
        if space == RasterSpaceIndex::VIEWPORT {
            return false;
        }
        space = spaces[space.0].parent_index;
    }
}

/// The scroll offsets content of `space` is rastered under: those of the frame, with the anchors of the space and of
/// the spaces it is in at their origin.
pub fn raster_scroll_offsets(
    spaces: &[RasterSpace],
    space: RasterSpaceIndex,
    scroll_offsets: &[FloatPoint],
) -> Arc<[FloatPoint]> {
    let mut offsets = Arc::<[FloatPoint]>::from(scroll_offsets);
    let values = Arc::make_mut(&mut offsets);
    for space in space_and_ancestors_below_viewport(spaces, space) {
        if let Some(offset) = values.get_mut(spaces[space.0].anchor.0 as usize) {
            *offset = FloatPoint::default();
        }
    }
    offsets
}

pub(crate) fn translation_if_only_translates(matrix: &FloatMatrix4x4) -> Option<FloatPoint> {
    if !matrix.is_2d_affine() {
        return None;
    }
    let affine = matrix.extract_2d_affine();
    affine.is_identity_or_translation().then(|| FloatPoint {
        x: affine.e(),
        y: affine.f(),
    })
}

/// A value per spatial node that is worked out of the node and the value of its parent, for each node asked about and
/// the nodes above it, each once, so that questions about many nodes of a deep tree take one walk of each chain. The
/// visual viewport's node has the value given for it. A node whose chain leaves the tree or loops has none.
pub(crate) struct ValuesFoldedDownSpatialChains<T> {
    value_by_spatial_index: Vec<Option<T>>,
    chain_without_values: Vec<SpatialNodeIndex>,
}

impl<T: Copy> ValuesFoldedDownSpatialChains<T> {
    // The table takes its memory at the first question.
    pub(crate) fn new() -> Self {
        Self {
            value_by_spatial_index: Vec::new(),
            chain_without_values: Vec::new(),
        }
    }

    /// The value of `node`, where the value of the viewport's node is `value_of_viewport` and that of any other node
    /// is what `fold` gives for it and the value of its parent. Every question to one table gives the same two.
    pub(crate) fn value_of(
        &mut self,
        tree: &VisualContextTree,
        node: SpatialNodeIndex,
        value_of_viewport: T,
        fold: impl Fn(SpatialNodeIndex, T) -> T,
    ) -> Option<T> {
        if node == VISUAL_VIEWPORT_NODE_INDEX {
            return Some(value_of_viewport);
        }
        if self.value_by_spatial_index.is_empty() {
            self.value_by_spatial_index = vec![None; tree.spatial_nodes.len()];
        }
        let mut node_on_chain = node;
        let mut value = loop {
            let Some(&known_value) = self.value_by_spatial_index.get(node_on_chain.0 as usize) else {
                self.chain_without_values.clear();
                return None;
            };
            if let Some(known_value) = known_value {
                break known_value;
            }
            if node_on_chain == VISUAL_VIEWPORT_NODE_INDEX {
                break value_of_viewport;
            }
            if self.chain_without_values.len() == self.value_by_spatial_index.len() {
                self.chain_without_values.clear();
                return None;
            }
            self.chain_without_values.push(node_on_chain);
            node_on_chain = tree.spatial_nodes[node_on_chain.0 as usize].parent;
        };
        self.value_by_spatial_index[node_on_chain.0 as usize] = Some(value);
        while let Some(node_below) = self.chain_without_values.pop() {
            value = fold(node_below, value);
            self.value_by_spatial_index[node_below.0 as usize] = Some(value);
        }
        Some(value)
    }
}

/// Whether scrolling the document or one of `scrollers_in_use` can change the offset of the sticky box at `node`. It
/// stays where it is in a scrollport that does not move past it, as the one of a scroller that is not in use does not
/// and, for a box inside a fixed one, that of the document, and where its containing block leaves it no room.
fn scrolling_can_move_sticky_box(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    node: SpatialNodeIndex,
    sticky: &StickyData,
) -> bool {
    if !sticky.non_scrolling_scroll_container.is_invalid() || !sticky.has_inset() {
        return false;
    }
    let mut some_box_around_is_sticky = false;
    let mut some_box_inside_containing_block_is_sticky = false;
    let mut is_inside_containing_block = true;
    let mut ancestor = tree.spatial_nodes[node.0 as usize].parent;
    while ancestor != sticky.scroller {
        if ancestor == VISUAL_VIEWPORT_NODE_INDEX {
            return some_box_around_is_sticky;
        }
        is_inside_containing_block &= sticky.containing_block_sticky != Some(ancestor);
        let ancestor_node = &tree.spatial_nodes[ancestor.0 as usize];
        if matches!(ancestor_node.data, SpatialData::Sticky(_)) {
            some_box_around_is_sticky = true;
            some_box_inside_containing_block_is_sticky |= is_inside_containing_block;
        }
        ancestor = ancestor_node.parent;
    }
    let scroller_is_scrolled =
        records_of_scrollers_in_use(tree, scrollers_in_use).any(|record| record.scroll_node_index == sticky.scroller);
    scroller_is_scrolled
        && (some_box_inside_containing_block_is_sticky
            || !sticky.offset_range(StickyOffsetRange::default()).only_holds_zero())
}

// The nodes that move what is under them other than as the compositor scrolls them, which no space at `anchors`
// follows: sticky boxes that scrolling can move, anchor scroll shifts and transforms the compositor animates.
pub(super) fn nodes_moving_what_is_under_them_without_scrolling_it(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    anchors: &[SpatialNodeIndex],
) -> Vec<SpatialNodeIndex> {
    let is_anchor = |node: SpatialNodeIndex| anchors.contains(&node);
    let mut nodes: Vec<SpatialNodeIndex> = roots_of_transform_animations(tree, |node| !is_anchor(node)).collect();
    nodes.extend(tree.spatial_nodes.iter().enumerate().filter_map(|(index, node)| {
        let node_index = SpatialNodeIndex(index as u32);
        let moves = match &node.data {
            SpatialData::Sticky(sticky) => {
                !is_anchor(node_index) && scrolling_can_move_sticky_box(tree, scrollers_in_use, node_index, sticky)
            }
            SpatialData::AnchorScrollShift(_) => true,
            _ => false,
        };
        moves.then_some(node_index)
    }));
    nodes
}

// Per spatial node, whether it is under a sticky box that scrolling can move, an anchor scroll shift or a transform
// the compositor animates that is none of `anchors`.
fn spatial_nodes_moved_without_being_scrolled(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    anchors: &[SpatialNodeIndex],
) -> Vec<bool> {
    tree.spatial_nodes_in_subtrees_of(&nodes_moving_what_is_under_them_without_scrolling_it(
        tree,
        scrollers_in_use,
        anchors,
    ))
}

/// Per spatial node, whether where it lands can change while the list and the tree's structure stay: it is under a
/// sticky box that scrolling can move, an anchor scroll shift, a transform the compositor animates or a scroller in use
/// that is none of `anchors`.
pub(crate) fn spatial_nodes_that_move_on_their_own_relative_to_spaces_at(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    anchors: &[SpatialNodeIndex],
) -> Vec<bool> {
    let mut roots_of_subtrees_moving_on_their_own =
        nodes_moving_what_is_under_them_without_scrolling_it(tree, scrollers_in_use, anchors);
    roots_of_subtrees_moving_on_their_own.extend(scrollers_in_use_without_own_space(tree, scrollers_in_use, anchors));
    tree.spatial_nodes_in_subtrees_of(&roots_of_subtrees_moving_on_their_own)
}

/// Per spatial node, whether placing a list among the spaces at `anchors` leaves out the node's scroll offset: the
/// node is one of the anchors, a scroller in use, or it moves on its own in those spaces. What moves with such a
/// node is placed in a space that follows it, or wherever the node can take it.
pub(crate) fn spatial_nodes_whose_scroll_offset_placement_leaves_out(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    anchors: &[SpatialNodeIndex],
    spatial_node_moves_on_its_own: Vec<bool>,
) -> Vec<bool> {
    let mut leaves_out_by_node = spatial_node_moves_on_its_own;
    let scrollers_in_use = records_of_scrollers_in_use(tree, scrollers_in_use).map(|record| record.scroll_node_index);
    // The compositor also moves a sticky box at an anchor as it scrolls the scroller of the box.
    for node in scrollers_in_use.chain(anchors.iter().copied()) {
        if let Some(leaves_out) = leaves_out_by_node.get_mut(node.0 as usize) {
            *leaves_out = true;
        }
    }
    leaves_out_by_node
}

// The records of the scroll nodes a plan holds for wherever they are scrolled to: the document's, and the scrollers in
// use, which are in the order of their indices. The scroll offset of any other scroll node is part of what a plan is
// made for.
fn records_of_scrollers_in_use<'a>(
    tree: &'a VisualContextTree,
    scrollers_in_use: &'a [SpatialNodeIndex],
) -> impl Iterator<Item = &'a CompositorScrollNodeRecord> {
    debug_assert!(
        scrollers_in_use.is_sorted(),
        "scrollers in use are in the order of their indices"
    );
    tree.compositor_scroll_table()
        .nodes
        .iter()
        .filter(|record| record.is_viewport || scrollers_in_use.binary_search(&record.scroll_node_index).is_ok())
}

pub(super) fn scrollers_in_use_without_own_space<'a>(
    tree: &'a VisualContextTree,
    scrollers_in_use: &'a [SpatialNodeIndex],
    scrollers_with_spaces: &'a [SpatialNodeIndex],
) -> impl Iterator<Item = SpatialNodeIndex> + 'a {
    records_of_scrollers_in_use(tree, scrollers_in_use)
        .map(|record| record.scroll_node_index)
        .filter(move |node| *node != VISUAL_VIEWPORT_NODE_INDEX && !scrollers_with_spaces.contains(node))
}

// How deep below the viewport each node is, where nothing between it and the viewport moves on its own or transforms
// but to translate by whole device pixels, so that content of the node lands on whole device pixels wherever it is
// scrolled to: the world transforms round its offsets by the same rule.
struct DepthsBelowViewportOnWholeDevicePixels<'a> {
    spatial_node_moves_on_its_own: &'a [bool],
    // Per node, how many nodes from it up to the viewport there are, where none of them breaks whole pixels.
    node_count_of_chain_on_whole_device_pixels: ValuesFoldedDownSpatialChains<Option<usize>>,
}

impl<'a> DepthsBelowViewportOnWholeDevicePixels<'a> {
    fn new(spatial_node_moves_on_its_own: &'a [bool]) -> Self {
        Self {
            spatial_node_moves_on_its_own,
            node_count_of_chain_on_whole_device_pixels: ValuesFoldedDownSpatialChains::new(),
        }
    }

    fn depth_of(&mut self, tree: &VisualContextTree, node: SpatialNodeIndex) -> Option<usize> {
        let parent = tree.spatial_nodes.get(node.0 as usize)?.parent;
        let spatial_node_moves_on_its_own = self.spatial_node_moves_on_its_own;
        let node_count_of_chain_from_parent = self.node_count_of_chain_on_whole_device_pixels.value_of(
            tree,
            parent,
            Some(0),
            |node, node_count_of_chain_from_parent| {
                let node_breaks_whole_pixels = spatial_node_moves_on_its_own[node.0 as usize]
                    || !tree.local_transform(node, &[]).keeps_content_on_whole_device_pixels();
                node_count_of_chain_from_parent
                    .filter(|_| !node_breaks_whole_pixels)
                    .map(|count| count + 1)
            },
        )??;
        Some(node_count_of_chain_from_parent + 1)
    }
}

fn shallowest_first_up_to(
    mut depths_and_nodes: Vec<(usize, SpatialNodeIndex)>,
    maximum_count: usize,
) -> Vec<SpatialNodeIndex> {
    depths_and_nodes.sort_by_key(|&(depth, node)| (depth, node.0));
    depths_and_nodes.truncate(maximum_count);
    depths_and_nodes.into_iter().map(|(_, node)| node).collect()
}

fn spatial_nodes_moving_on_their_own_or_under_scrollers_without_space(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    spatial_nodes_that_move_on_their_own: &[bool],
    scrollers_with_spaces: &[SpatialNodeIndex],
) -> Vec<bool> {
    let scrolled_nodes_without_own_space: Vec<SpatialNodeIndex> =
        scrollers_in_use_without_own_space(tree, scrollers_in_use, scrollers_with_spaces).collect();
    if scrolled_nodes_without_own_space.is_empty() {
        return spatial_nodes_that_move_on_their_own.to_vec();
    }
    spatial_nodes_that_move_on_their_own
        .iter()
        .zip(tree.spatial_nodes_in_subtrees_of(&scrolled_nodes_without_own_space))
        .map(|(&moves_on_its_own, under_scroller_without_own_space)| {
            moves_on_its_own || under_scroller_without_own_space
        })
        .collect()
}

// The sticky boxes without a space among `anchors` that scrolling can move, each with its depth, where they move with
// one of `scrollers_with_spaces` and land on whole device pixels wherever that one and the spaces at `anchors` are.
fn sticky_boxes_that_can_have_spaces_with_depths(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    spatial_nodes_that_move_on_their_own: &[bool],
    scrollers_with_spaces: &[SpatialNodeIndex],
    anchors: &[SpatialNodeIndex],
) -> Vec<(usize, SpatialNodeIndex)> {
    let can_have_space = |node: SpatialNodeIndex, sticky: &StickyData| {
        scrollers_with_spaces.contains(&sticky.scroller)
            && !anchors.contains(&node)
            && scrolling_can_move_sticky_box(tree, scrollers_in_use, node, sticky)
    };
    let sticky_boxes: Vec<(SpatialNodeIndex, &StickyData)> = tree
        .spatial_nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| match &node.data {
            SpatialData::Sticky(sticky) => Some((SpatialNodeIndex(index as u32), sticky)),
            _ => None,
        })
        .filter(|&(node, sticky)| can_have_space(node, sticky))
        .collect();
    if sticky_boxes.is_empty() {
        return Vec::new();
    }
    let spatial_node_moves_on_its_own = spatial_nodes_moving_on_their_own_or_under_scrollers_without_space(
        tree,
        scrollers_in_use,
        spatial_nodes_that_move_on_their_own,
        scrollers_with_spaces,
    );
    let mut depths_below_viewport = DepthsBelowViewportOnWholeDevicePixels::new(&spatial_node_moves_on_its_own);
    const _: () = assert!(MAXIMUM_SCROLLER_SPACE_COUNT <= u64::BITS as usize);
    let mut scrollers_with_spaces_at_or_above = ValuesFoldedDownSpatialChains::<u64>::new();
    let bit_of_scroller_with_space = |node: SpatialNodeIndex| {
        scrollers_with_spaces
            .iter()
            .position(|&scroller| scroller == node)
            .map_or(0, |position| 1u64 << position)
    };
    sticky_boxes
        .into_iter()
        .filter_map(|(node, sticky)| {
            let depth = depths_below_viewport.depth_of(tree, node)?;
            let moves_with_its_scroller = scrollers_with_spaces_at_or_above
                .value_of(
                    tree,
                    tree.spatial_nodes[node.0 as usize].parent,
                    0,
                    |node, scrollers_above| scrollers_above | bit_of_scroller_with_space(node),
                )
                .is_some_and(|scrollers| scrollers & bit_of_scroller_with_space(sticky.scroller) != 0);
            moves_with_its_scroller.then_some((depth, node))
        })
        .collect()
}

// The document's scroller and the scrollers in use that have a scroll range and no space among `anchors`, and whose
// content lands on whole device pixels wherever the spaces at `anchors` and the node itself are scrolled or held, each
// with its depth.
fn scrollers_that_can_have_spaces_with_depths(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    spatial_node_moves_on_its_own: &[bool],
    anchors: &[SpatialNodeIndex],
) -> Vec<(usize, SpatialNodeIndex)> {
    let mut depths_below_viewport = DepthsBelowViewportOnWholeDevicePixels::new(spatial_node_moves_on_its_own);
    records_of_scrollers_in_use(tree, scrollers_in_use)
        .filter_map(|record| {
            let node = record.scroll_node_index;
            if node == VISUAL_VIEWPORT_NODE_INDEX
                || record.min_scroll_offset == record.max_scroll_offset
                || anchors.contains(&node)
            {
                return None;
            }
            if !matches!(tree.spatial_nodes.get(node.0 as usize)?.data, SpatialData::Scroll(_)) {
                return None;
            }
            Some((depths_below_viewport.depth_of(tree, node)?, node))
        })
        .collect()
}

/// The nodes that layers can be rastered at, parents first, which the tree and the scrollers in use on it decide.
/// `scrollers_in_use` has, in the order of their indices, the scroll nodes besides the document's that are being
/// scrolled, or are about to be: a plan holds for wherever those and the document are scrolled to, and is made for the
/// scroll offset every other scroll node has. First come the document's scroller and the scrollers in use that have a
/// scroll range and whose content lands on whole device pixels of the viewport wherever they are scrolled to, since
/// nothing between them and the viewport can be animated, or transforms but to translate by whole device pixels. Then
/// the sticky boxes within those scrollers that can be held at a sticky edge, held or not, so that a box that starts
/// or stops being held moves its space rather than changing the spaces. Then, round by round, come the scrollers in use
/// and the sticky boxes inside the sticky boxes of the round before, as a side bar that sticks and scrolls its own
/// content holds, or a stage whose controls stick to the bottom of the viewport while it comes in. Each round goes
/// shallowest first and then in tree order, up to as many of each kind as the rounds before it leave. Last come the
/// transforms the compositor animates or the page changes that `animated_transform_anchors` gives, and the planes of 3D
/// rendering contexts that `plane_anchors` gives.
pub fn raster_space_anchors(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    transforms_the_page_keeps_changing: &[SpatialNodeIndex],
) -> Vec<SpatialNodeIndex> {
    let mut anchors: Vec<SpatialNodeIndex> = Vec::new();
    let mut scrollers_with_spaces: Vec<SpatialNodeIndex> = Vec::new();
    loop {
        let spatial_nodes_that_move_on_their_own =
            spatial_nodes_moved_without_being_scrolled(tree, scrollers_in_use, &anchors);
        let sticky_box_count_before = anchors.len() - scrollers_with_spaces.len();
        let scrollers = shallowest_first_up_to(
            scrollers_that_can_have_spaces_with_depths(
                tree,
                scrollers_in_use,
                &spatial_nodes_that_move_on_their_own,
                &anchors,
            ),
            MAXIMUM_SCROLLER_SPACE_COUNT - scrollers_with_spaces.len(),
        );
        anchors.extend(&scrollers);
        scrollers_with_spaces.extend(scrollers);
        let sticky_boxes = shallowest_first_up_to(
            sticky_boxes_that_can_have_spaces_with_depths(
                tree,
                scrollers_in_use,
                &spatial_nodes_that_move_on_their_own,
                &scrollers_with_spaces,
                &anchors,
            ),
            MAXIMUM_STICKY_BOX_SPACE_COUNT - sticky_box_count_before,
        );
        if sticky_boxes.is_empty() {
            break;
        }
        anchors.extend(sticky_boxes);
    }
    anchors.extend(animated_transform_anchors(tree, transforms_the_page_keeps_changing));
    anchors.extend(plane_anchors(tree));
    debug_assert!(anchors.len() <= MAXIMUM_RASTER_SPACE_ANCHOR_COUNT);
    anchors
}

pub(crate) fn compositor_scroll_record_of(
    tree: &VisualContextTree,
    node: SpatialNodeIndex,
) -> Option<&CompositorScrollNodeRecord> {
    tree.compositor_scroll_table()
        .nodes
        .iter()
        .find(|record| record.scroll_node_index == node)
}

const SCROLLER_ANCHOR_IDENTITY_SEED: u64 = 0x7261_7374_6572_5f73;
const ANIMATED_TRANSFORM_ANCHOR_IDENTITY_SEED: u64 = 0x616e_696d_6174_6564;

// A node index names the node for as long as the tree keeps it, which outlives lists and animation samples.
fn identity_of_transformed_anchor(seed: u64, anchor: SpatialNodeIndex, raster: RasterOfTransform) -> u64 {
    let mut hasher = foldhash::fast::FixedState::with_seed(seed).build_hasher();
    hasher.write_u32(anchor.0);
    hasher.write_u32(raster.scale.to_bits());
    hasher.write_u32(raster.translation.x.to_bits());
    hasher.write_u32(raster.translation.y.to_bits());
    hasher.finish()
}
const PLANE_ANCHOR_IDENTITY_SEED: u64 = 0x706c_616e_655f_7370;
const STICKY_BOX_ANCHOR_IDENTITY_SEED: u64 = 0x7374_6963_6b79_5f62;
const SPACE_INSIDE_CLIP_IDENTITY_SEED: u64 = 0x696e_7369_6465_5f63;

fn identity_of_scroller_anchor(record: &CompositorScrollNodeRecord) -> u64 {
    let mut hasher = foldhash::fast::FixedState::with_seed(SCROLLER_ANCHOR_IDENTITY_SEED).build_hasher();
    hasher.write_i64(record.scrollable_node_id.0);
    hasher.write_u8(record.scroll_node_kind as u8);
    hasher.write_u8(record.pseudo_element_type);
    let page_leaves_node_unnamed = record.scrollable_node_id.0 == 0;
    if page_leaves_node_unnamed {
        hasher.write_u32(record.scroll_node_index.0);
    }
    hasher.finish() | 1
}

fn identity_of_sticky_box_anchor(sticky: &StickyData, node: SpatialNodeIndex) -> u64 {
    let mut hasher = foldhash::fast::FixedState::with_seed(STICKY_BOX_ANCHOR_IDENTITY_SEED).build_hasher();
    hasher.write_i64(sticky.box_node_id.0);
    hasher.write_u8(sticky.box_pseudo_element_type);
    let page_leaves_box_unnamed = sticky.box_node_id.0 == 0;
    if page_leaves_box_unnamed {
        hasher.write_u32(node.0);
    }
    hasher.finish() | 1
}

// A node index names the clip for as long as the tree keeps it, which outlives lists and what it clips to.
fn identity_of_space_inside_clip(clip: ClipNodeIndex) -> u64 {
    let mut hasher = foldhash::fast::FixedState::with_seed(SPACE_INSIDE_CLIP_IDENTITY_SEED).build_hasher();
    hasher.write_u32(clip.0);
    hasher.finish() | 1
}

pub(crate) fn enclosing_int_rect_within_extent_limit(rect: FloatRect) -> IntRect {
    enclosing_int_rect(rect.intersected(extent_limit_rect()))
}

/// The range of the offsets of the sticky box at `node`, which is inside the sticky boxes that anchor spaces of
/// `spaces_around`. Those that hold its containing block move it along with that, and those inside it do not.
fn offset_range_of_sticky_box(
    tree: &VisualContextTree,
    node: SpatialNodeIndex,
    sticky: &StickyData,
    spaces_around: &[RasterSpace],
) -> StickyOffsetRange {
    let mut range_of_boxes_inside_containing_block = StickyOffsetRange::default();
    let mut ancestor = tree.spatial_nodes[node.0 as usize].parent;
    while ancestor != sticky.scroller
        && ancestor != VISUAL_VIEWPORT_NODE_INDEX
        && sticky.containing_block_sticky != Some(ancestor)
    {
        let ancestor_node = &tree.spatial_nodes[ancestor.0 as usize];
        if matches!(ancestor_node.data, SpatialData::Sticky(_))
            && let Some(space) = spaces_around.iter().find(|space| space.anchor == ancestor)
        {
            range_of_boxes_inside_containing_block = range_of_boxes_inside_containing_block.plus(StickyOffsetRange {
                lowest: space.lowest_anchor_translation,
                highest: space.highest_anchor_translation,
            });
        }
        ancestor = ancestor_node.parent;
    }
    sticky.offset_range(range_of_boxes_inside_containing_block)
}

// The space anchored at `anchor` inside the last of `spaces_before` that is around it, which is at `parent`, unless the
// anchor is a scroller the compositor does not scroll. A plane is rastered as `raster_of_plane` says, and a transform
// that only the page changes as `raster_of_transform_the_page_changes` says.
fn space_at_anchor(
    tree: &VisualContextTree,
    anchor: SpatialNodeIndex,
    spaces_before: &[RasterSpace],
    parent: RasterSpaceIndex,
    raster_of_plane: Option<RasterOfPlane>,
    raster_of_transform_the_page_changes: Option<RasterOfTransform>,
) -> Option<RasterSpace> {
    if let Some(raster) = raster_of_plane {
        let raster_in_identity = RasterOfTransform::at_scale(match raster {
            RasterOfPlane::AsContentOfSpaceAround => 0.0,
            RasterOfPlane::InOwnCoordinates { raster_scale } => raster_scale,
        });
        return Some(RasterSpace {
            anchor,
            identity: identity_of_transformed_anchor(PLANE_ANCHOR_IDENTITY_SEED, anchor, raster_in_identity),
            parent_index: parent,
            anchor_kind: RasterSpaceAnchorKind::Plane { raster },
            lowest_anchor_translation: FloatPoint::default(),
            highest_anchor_translation: FloatPoint::default(),
            extent: IntRect::default(),
        });
    }
    if let SpatialData::Transform(_) = &tree.spatial_nodes[anchor.0 as usize].data {
        let raster = raster_of_transform_the_page_changes
            .unwrap_or_else(|| RasterOfTransform::at_scale(raster_scale_of(tree, anchor)));
        return Some(RasterSpace {
            anchor,
            identity: identity_of_transformed_anchor(ANIMATED_TRANSFORM_ANCHOR_IDENTITY_SEED, anchor, raster),
            parent_index: parent,
            anchor_kind: RasterSpaceAnchorKind::AnimatedTransform {
                raster_scale: raster.scale,
                raster_translation: raster.translation,
            },
            lowest_anchor_translation: FloatPoint::default(),
            highest_anchor_translation: FloatPoint::default(),
            extent: IntRect::default(),
        });
    }
    if let SpatialData::Sticky(sticky) = &tree.spatial_nodes[anchor.0 as usize].data {
        let range = offset_range_of_sticky_box(tree, anchor, sticky, spaces_before);
        return Some(RasterSpace {
            anchor,
            identity: identity_of_sticky_box_anchor(sticky, anchor),
            parent_index: parent,
            anchor_kind: RasterSpaceAnchorKind::StickyBox {
                border_box_origin: sticky.border_box_origin,
            },
            lowest_anchor_translation: range.lowest,
            highest_anchor_translation: range.highest,
            extent: IntRect::default(),
        });
    }
    let record = compositor_scroll_record_of(tree, anchor)?;
    let mut lowest_anchor_translation = FloatPoint {
        x: -record.max_scroll_offset.x,
        y: -record.max_scroll_offset.y,
    };
    let mut highest_anchor_translation = FloatPoint {
        x: -record.min_scroll_offset.x,
        y: -record.min_scroll_offset.y,
    };
    if record.shows_overscroll_effect_horizontally {
        lowest_anchor_translation.x -= record.scrollport_rect.width as f32;
        highest_anchor_translation.x += record.scrollport_rect.width as f32;
    }
    if record.shows_overscroll_effect_vertically {
        lowest_anchor_translation.y -= record.scrollport_rect.height as f32;
        highest_anchor_translation.y += record.scrollport_rect.height as f32;
    }
    Some(RasterSpace {
        anchor,
        identity: identity_of_scroller_anchor(record),
        parent_index: parent,
        anchor_kind: if record.is_viewport {
            RasterSpaceAnchorKind::ViewportScroller
        } else {
            RasterSpaceAnchorKind::Scroller
        },
        lowest_anchor_translation,
        highest_anchor_translation,
        extent: IntRect::default(),
    })
}

// Per spatial node of `tree`, the deepest of `spaces` that it moves with. Of those at one anchor that is the first, which
// the spaces inside clips come after.
fn deepest_space_by_spatial_node(tree: &VisualContextTree, spaces: &[RasterSpace]) -> Vec<RasterSpaceIndex> {
    let mut first_space_anchored_at_spatial_node: Vec<Option<RasterSpaceIndex>> = vec![None; tree.spatial_nodes.len()];
    for (space_index, space) in spaces.iter().enumerate().skip(1) {
        if let Some(first_space) = first_space_anchored_at_spatial_node.get_mut(space.anchor.0 as usize) {
            first_space.get_or_insert(RasterSpaceIndex(space_index));
        }
    }
    let mut deepest_space_of_spatial_node = vec![RasterSpaceIndex::VIEWPORT; tree.spatial_nodes.len()];
    tree.visit_spatial_nodes_parents_first(|index| {
        if index == VISUAL_VIEWPORT_NODE_INDEX.0 as usize {
            return;
        }
        let node = &tree.spatial_nodes[index];
        deepest_space_of_spatial_node[index] =
            if let Some(space_anchored_at_node) = first_space_anchored_at_spatial_node[index] {
                space_anchored_at_node
            } else if matches!(node.data, SpatialData::AnchorScrollShift(_)) {
                RasterSpaceIndex::VIEWPORT
            } else {
                deepest_space_of_spatial_node[node.parent.0 as usize]
            };
    });
    deepest_space_of_spatial_node
}

/// The raster spaces of a tree at a set of anchors, and the deepest of them that each spatial node moves with.
#[derive(Clone, Debug)]
pub struct RasterSpaces {
    spaces: Vec<RasterSpace>,
    deepest_space_of_spatial_node: Vec<RasterSpaceIndex>,
    clips_left_to_composite_by_space: Vec<Arc<[bool]>>,
}

impl RasterSpaces {
    /// The spaces at `anchors`, without what `of_spaces` works out of every node of the tree for them, where
    /// `raster_of_plane` gives how each anchor that is a plane is rastered, and `raster_of_transform_the_page_changes`
    /// how each anchor is whose transform only the page changes, or that is in a box that the page moves.
    pub fn spaces_at_anchors(
        tree: &VisualContextTree,
        anchors: &[SpatialNodeIndex],
        raster_of_plane: impl Fn(SpatialNodeIndex) -> Option<RasterOfPlane>,
        raster_of_transform_the_page_changes: impl Fn(SpatialNodeIndex) -> Option<RasterOfTransform>,
        viewport_rect: IntRect,
    ) -> Vec<RasterSpace> {
        let mut spaces = vec![RasterSpace::of_viewport(viewport_rect)];
        let mut nearest_anchor_at_or_above = ValuesFoldedDownSpatialChains::<Option<SpatialNodeIndex>>::new();
        for &anchor in anchors {
            // The space is in the space of the nearest anchor above it that has a space already.
            let mut parent = RasterSpaceIndex::VIEWPORT;
            let mut ancestor = tree.spatial_nodes[anchor.0 as usize].parent;
            while ancestor != VISUAL_VIEWPORT_NODE_INDEX {
                let Some(nearest_anchor) = nearest_anchor_at_or_above
                    .value_of(tree, ancestor, None, |node, nearest_anchor_above| {
                        if anchors.contains(&node) {
                            Some(node)
                        } else {
                            nearest_anchor_above
                        }
                    })
                    .flatten()
                else {
                    break;
                };
                if let Some(space) = spaces.iter().position(|space| space.anchor == nearest_anchor) {
                    parent = RasterSpaceIndex(space);
                    break;
                }
                ancestor = tree.spatial_nodes[nearest_anchor.0 as usize].parent;
            }
            let Some(space) = space_at_anchor(
                tree,
                anchor,
                &spaces,
                parent,
                raster_of_plane(anchor),
                raster_of_transform_the_page_changes(anchor),
            ) else {
                continue;
            };
            spaces.push(space);
        }
        spaces
    }

    /// `spaces`, which are at anchors of `tree`, and after them a space for what is inside each of `clips`, of which
    /// those around others come first. It is in the space inside the next of the clips around it that moves with the
    /// same anchor, or in the space of that anchor. What the compositor animates and what is in a plane gets none, as a
    /// frame composites rasters only within clips that it scrolls or holds.
    pub fn with_spaces_inside_clips(
        tree: &VisualContextTree,
        mut spaces: Vec<RasterSpace>,
        clips: &[ClipNodeIndex],
    ) -> Vec<RasterSpace> {
        if clips.is_empty() {
            return spaces;
        }
        let deepest_space_of_spatial_node = deepest_space_by_spatial_node(tree, &spaces);
        for &clip in clips {
            let node = &tree.clip_nodes[clip.0 as usize];
            let space_of_clip = deepest_space_of_spatial_node[node.spatial.0 as usize];
            if spaces[space_of_clip.0].space_of_transform().is_some() || spaces[space_of_clip.0].is_of_a_plane() {
                continue;
            }
            let parent = tree
                .clip_chain_from(node.parent)
                .find_map(|clip_around| {
                    let space_inside_it = spaces
                        .iter()
                        .position(|space| space.clip_around() == Some(clip_around))?;
                    Some(RasterSpaceIndex(space_inside_it))
                        .filter(|&space| space_moved_with(&spaces, space) == space_of_clip)
                })
                .unwrap_or(space_of_clip);
            spaces.push(RasterSpace {
                anchor: spaces[space_of_clip.0].anchor,
                identity: identity_of_space_inside_clip(clip),
                parent_index: parent,
                anchor_kind: RasterSpaceAnchorKind::InsideClip { clip },
                lowest_anchor_translation: FloatPoint::default(),
                highest_anchor_translation: FloatPoint::default(),
                extent: IntRect::default(),
            });
        }
        spaces
    }

    /// The given spaces, which a tree offers, and the deepest of them each spatial node of the tree moves with.
    pub fn of_spaces(tree: &VisualContextTree, spaces: Vec<RasterSpace>) -> Self {
        let deepest_space_of_spatial_node = deepest_space_by_spatial_node(tree, &spaces);
        // A clip moves with its deepest space and all the spaces above it. Other spaces leave the
        // clip to the compositor. The viewport applies every clip, so it needs no flags.
        let mut clips_left_to_composite_by_space = vec![Vec::new(); spaces.len()];
        if spaces.len() > 1 {
            for clips in &mut clips_left_to_composite_by_space[1..] {
                clips.resize(tree.clip_nodes.len(), true);
            }
            for (index, clip) in tree.clip_nodes.iter().enumerate() {
                let Some(&deepest) = deepest_space_of_spatial_node.get(clip.spatial.0 as usize) else {
                    continue;
                };
                for space in space_and_ancestors_below_viewport(&spaces, deepest) {
                    clips_left_to_composite_by_space[space.0][index] = false;
                }
            }
        }
        // The space inside a clip leaves that clip to the compositor besides those that the space around it leaves.
        for (index, space) in spaces.iter().enumerate() {
            if let Some(clip) = space.clip_around() {
                let mut clips = clips_left_to_composite_by_space[space.parent_index.0].clone();
                clips.resize(tree.clip_nodes.len(), false);
                if let Some(is_left_to_composite) = clips.get_mut(clip.0 as usize) {
                    *is_left_to_composite = true;
                }
                clips_left_to_composite_by_space[index] = clips;
            }
        }
        Self {
            clips_left_to_composite_by_space: clips_left_to_composite_by_space.into_iter().map(Arc::from).collect(),
            spaces,
            deepest_space_of_spatial_node,
        }
    }

    pub fn spaces(&self) -> &[RasterSpace] {
        &self.spaces
    }

    pub fn len(&self) -> usize {
        self.spaces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spaces.is_empty()
    }

    /// The deepest space that `spatial` moves with, which is never one inside a clip: those hold content by the clips it
    /// is inside of.
    pub fn deepest_space_of(&self, spatial: SpatialNodeIndex) -> RasterSpaceIndex {
        self.deepest_space_of_spatial_node
            .get(spatial.0 as usize)
            .copied()
            .unwrap_or(RasterSpaceIndex::VIEWPORT)
    }
}

pub(crate) fn is_finite_rect(rect: FloatRect) -> bool {
    rect.x.is_finite() && rect.y.is_finite() && rect.width.is_finite() && rect.height.is_finite()
}

/// What the filters and clips of a list drawn under a tree do to where its content can show.
#[derive(Clone, Copy)]
pub struct FiltersAndClipsOfList<'a> {
    pub tree: &'a VisualContextTree,
    /// The filters of the whole effect chain of each effect: of every sample of the animations of the tree, as placing
    /// follows them, or those the tree holds, as keying the tiles of a frame follows them.
    pub filters: &'a FiltersOfEffects,
}

impl FiltersAndClipsOfList<'_> {
    /// The clip that bounds how far the filters that content of `context` is drawn through spread it: the clip outside
    /// every such filter, or the clip of the context where no filter spreads it.
    pub(crate) fn clip_bounding_filter_spread(&self, context: ContextRef) -> ClipNodeIndex {
        clip_bounding_spread_of_filters(self.filters, self.tree, context)
    }
}

fn clip_bounding_spread_of_filters(
    filters: &FiltersOfEffects,
    tree: &VisualContextTree,
    context: ContextRef,
) -> ClipNodeIndex {
    filters
        .effect_bounding_spread_of(context.effect)
        .map_or(context.clip, |effect| tree.effect_output_clip(effect))
}

/// A raster space often uses only a few nodes of the tree. Reserve a small index per node
/// on the first write and keep the values together in the order the space reads them.
#[derive(Default)]
pub(super) struct CachedNodeValues<T> {
    index_by_node: Vec<u32>,
    values: Vec<T>,
}

impl<T: Copy> CachedNodeValues<T> {
    pub(super) fn get(&self, node: u32) -> Option<T> {
        let index = *self.index_by_node.get(node as usize)?;
        self.values.get(index as usize).copied()
    }

    pub(super) fn cache(&mut self, node: u32, value: T, node_count: usize) -> T {
        if self.index_by_node.is_empty() {
            self.index_by_node.resize(node_count, u32::MAX);
        }
        let index = &mut self.index_by_node[node as usize];
        debug_assert_eq!(*index, u32::MAX);
        *index = self.values.len() as u32;
        self.values.push(value);
        value
    }
}

/// A missing entry has not been visited yet. A cached entry with no rect means that the
/// clip chain imposes no finite bound. Clips that have nothing in common have bounds of a
/// negative size, as far as the gap between them, so that a rect widened by what filters read
/// tells whether they read across it.
#[derive(Default)]
pub(crate) struct ClipChainBounds {
    by_clip: CachedNodeValues<Option<FloatRect>>,
    pending: Vec<ClipNodeIndex>,
}

impl ClipChainBounds {
    /// Walk up to a known ancestor, then apply the missing clips in parent order. A clip chain
    /// can be deeper than the call stack.
    pub(crate) fn for_clip(
        &mut self,
        tree: &VisualContextTree,
        clip: ClipNodeIndex,
        own_bounds: impl Fn(ClipNodeIndex) -> Option<FloatRect>,
    ) -> Option<FloatRect> {
        if clip.is_none() {
            return None;
        }
        let mut bounds = None;
        for ancestor in tree.clip_chain_from(clip) {
            if let Some(known) = self.by_clip.get(ancestor.0) {
                bounds = known;
                break;
            }
            self.pending.push(ancestor);
        }
        while let Some(ancestor) = self.pending.pop() {
            bounds = match (own_bounds(ancestor), bounds) {
                (Some(own_bounds), Some(bounds)) => Some(part_in_common_or_gap_between(own_bounds, bounds)),
                (own_bounds, bounds) => own_bounds.or(bounds),
            };
            self.by_clip.cache(ancestor.0, bounds, tree.clip_nodes.len());
        }
        bounds
    }
}

fn part_in_common_or_gap_between(rect: FloatRect, other: FloatRect) -> FloatRect {
    let (left, top) = (rect.x.max(other.x), rect.y.max(other.y));
    let (right, bottom) = (rect.right().min(other.right()), rect.bottom().min(other.bottom()));
    FloatRect::new(left, top, right - left, bottom - top)
}

fn reach_within_extent_limit(bounds: Option<FloatRect>) -> Reach<FloatRect> {
    let Some(bounds) = bounds.filter(|bounds| is_finite_rect(*bounds)) else {
        return Reach::Anywhere;
    };
    let bounds = bounds.intersected(extent_limit_rect());
    if bounds.is_empty() {
        return Reach::Nothing;
    }
    Reach::Within(bounds)
}

fn antialiased_reach_of(reach: Reach<FloatRect>) -> Reach<IntRect> {
    let margin = ANTIALIASING_MARGIN_IN_DEVICE_PIXELS;
    match reach {
        Reach::Nothing => Reach::Nothing,
        Reach::Within(bounds) => {
            Reach::Within(enclosing_int_rect(bounds).inflated_edges(margin, margin, margin, margin))
        }
        Reach::Anywhere => Reach::Anywhere,
    }
}

pub(crate) fn antialiased_reach_in_device_pixels(bounds: Option<FloatRect>) -> Reach<IntRect> {
    antialiased_reach_of(reach_within_extent_limit(bounds))
}

/// What the geometries of every space of a tree share: what the tree culls.
pub struct WhatEverySpaceOfTreeShares {
    culling: TreeCullingScratch,
}

impl WhatEverySpaceOfTreeShares {
    pub fn of(tree: &VisualContextTree) -> Arc<Self> {
        Self::of_tree_leaving_out(tree, &[], &[])
    }

    /// As `of`, for rasters that leave out the clips and effects `clips_left_out` and `effects_left_out` mark.
    pub(crate) fn of_tree_leaving_out(
        tree: &VisualContextTree,
        clips_left_out: &[bool],
        effects_left_out: &[bool],
    ) -> Arc<Self> {
        let is_marked = |marks: &[bool], index: u32| marks.get(index as usize).copied().unwrap_or(false);
        let mut culling = TreeCullingScratch::default();
        tree.fill_culling_scratch_leaving_out(
            &mut culling,
            |clip| is_marked(clips_left_out, clip.0),
            |effect| is_marked(effects_left_out, effect.0),
        );
        Arc::new(Self { culling })
    }
}

/// Where the content of one raster space lands in the space's raster coordinates under the scroll offsets of a frame:
/// the transforms of the tree's spatial nodes with the anchors of the space's chain at their origin, what the tree
/// culls, and the bounds of its clip chains.
pub struct RasterSpaceGeometry<'a> {
    /// Works out the transforms of the nodes it is asked for, with a cache local to this reader.
    pub world: Rc<WorldTransformsWorkedOutAsRead<'a>>,
    rastered_clip_bounds: RefCell<ClipChainBounds>,
    snapshot: Arc<RasterSpaceGeometrySnapshot>,
}

/// The placement inputs shared by a frame and a job keying its tiles. Each reader caches the transforms and clip bounds it uses.
pub struct RasterSpaceGeometrySnapshot {
    raster_scroll_offsets: Arc<[FloatPoint]>,
    what_every_space_of_tree_shares: Arc<WhatEverySpaceOfTreeShares>,
    clips_left_to_composite: Arc<[bool]>,
    root_parent_matrix: Option<FloatMatrix4x4>,
    raster_root: Option<RasterRoot>,
    is_of_a_plane: bool,
}

impl RasterSpaceGeometrySnapshot {
    /// Reads the frame's tree, as the geometry this was taken from does.
    pub fn geometry_for_tree<'a>(self: &Arc<Self>, tree: &'a VisualContextTree) -> RasterSpaceGeometry<'a> {
        RasterSpaceGeometry {
            world: Rc::new(WorldTransformsWorkedOutAsRead::new(
                tree,
                self.raster_scroll_offsets.clone(),
                self.root_parent_matrix,
                self.raster_root,
                EntriesWorkedOutAsRead::default(),
            )),
            rastered_clip_bounds: RefCell::default(),
            snapshot: self.clone(),
        }
    }
}

impl<'a> RasterSpaceGeometry<'a> {
    /// The offsets already put the space's anchor and its ancestors at the origin.
    pub fn new(
        tree: &'a VisualContextTree,
        spaces: &RasterSpaces,
        space: RasterSpaceIndex,
        raster_scroll_offsets: Arc<[FloatPoint]>,
        what_every_space_of_tree_shares: &Arc<WhatEverySpaceOfTreeShares>,
    ) -> Self {
        let world = WorldTransformsWorkedOutAsRead::new(
            tree,
            raster_scroll_offsets.clone(),
            Some(FloatMatrix4x4::identity()),
            spaces.spaces()[space.0].raster_root(),
            EntriesWorkedOutAsRead::default(),
        );
        Self::with_world(
            spaces,
            space,
            raster_scroll_offsets,
            Rc::new(world),
            what_every_space_of_tree_shares,
        )
    }

    /// As `new`, with world transforms that hold what `new` fills for the space under `raster_scroll_offsets`.
    pub fn with_world(
        spaces: &RasterSpaces,
        space: RasterSpaceIndex,
        raster_scroll_offsets: Arc<[FloatPoint]>,
        world: Rc<WorldTransformsWorkedOutAsRead<'a>>,
        what_every_space_of_tree_shares: &Arc<WhatEverySpaceOfTreeShares>,
    ) -> Self {
        Self::with_world_leaving_clips_to_composite(
            raster_scroll_offsets,
            world,
            what_every_space_of_tree_shares,
            spaces.clips_left_to_composite_by_space[space.0].clone(),
            spaces.spaces()[space.0].is_of_a_plane(),
        )
    }

    /// As `with_world`, for a raster that leaves the clips `clips_left_to_composite` marks to be applied as it is
    /// composited, of the space of a plane or of another space.
    pub(crate) fn with_world_leaving_clips_to_composite(
        raster_scroll_offsets: Arc<[FloatPoint]>,
        world: Rc<WorldTransformsWorkedOutAsRead<'a>>,
        what_every_space_of_tree_shares: &Arc<WhatEverySpaceOfTreeShares>,
        clips_left_to_composite: Arc<[bool]>,
        is_of_a_plane: bool,
    ) -> Self {
        let (root_parent_matrix, raster_root) = world.raster_inputs();
        Self {
            world,
            rastered_clip_bounds: RefCell::default(),
            snapshot: Arc::new(RasterSpaceGeometrySnapshot {
                raster_scroll_offsets,
                what_every_space_of_tree_shares: what_every_space_of_tree_shares.clone(),
                clips_left_to_composite,
                root_parent_matrix,
                raster_root,
                is_of_a_plane,
            }),
        }
    }

    pub fn snapshot(&self) -> &Arc<RasterSpaceGeometrySnapshot> {
        &self.snapshot
    }

    pub fn raster_scroll_offsets(&self) -> &[FloatPoint] {
        &self.snapshot.raster_scroll_offsets
    }

    pub fn clips_left_to_composite(&self) -> &[bool] {
        &self.snapshot.clips_left_to_composite
    }

    /// The node whose subtree the space rasters in the node's own coordinates, if it does.
    pub fn raster_root(&self) -> Option<RasterRoot> {
        self.snapshot.raster_root
    }

    pub fn is_of_a_plane(&self) -> bool {
        self.snapshot.is_of_a_plane
    }

    pub(crate) fn rastered_affine_own_clip_bounds(
        &self,
        tree: &VisualContextTree,
        clip: ClipNodeIndex,
    ) -> Option<FloatRect> {
        if self.clip_is_left_to_composite(clip) {
            return None;
        }
        let node = &tree.clip_nodes[clip.0 as usize];
        let rect = node.data.bounds()?;
        let matrix = self.world.draw_matrix(node.spatial);
        if !matrix.is_2d_affine() {
            return None;
        }
        let bounds = matrix.extract_2d_affine().map_rect(rect);
        is_finite_rect(bounds).then_some(bounds)
    }

    fn rastered_clip_chain_bounds(&self, tree: &VisualContextTree, clip: ClipNodeIndex) -> Option<FloatRect> {
        self.rastered_clip_bounds
            .borrow_mut()
            .for_clip(tree, clip, |clip| self.rastered_affine_own_clip_bounds(tree, clip))
    }

    pub fn clip_is_left_to_composite(&self, clip: ClipNodeIndex) -> bool {
        self.snapshot
            .clips_left_to_composite
            .get(clip.0 as usize)
            .copied()
            .unwrap_or(false)
    }

    /// Whether the clips that a replay in the space applies to content of `clip` are known to cut nothing of `rect`,
    /// of the raster's pixels. That is known of rect clips without rounded corners that lie along the raster's axes.
    pub(crate) fn rastered_clips_leave_all_of(
        &self,
        tree: &VisualContextTree,
        mut clip: ClipNodeIndex,
        rect: FloatRect,
    ) -> bool {
        while !clip.is_none() {
            let node = &tree.clip_nodes[clip.0 as usize];
            if !self.clip_is_left_to_composite(clip) {
                let ClipNodeData::Rect(data) = &node.data else {
                    return false;
                };
                let matrix = self.world.draw_matrix(node.spatial);
                if data.mode != ClipMode::Intersect || data.corner_radii.has_any_radius() || !matrix.is_2d_affine() {
                    return false;
                }
                let to_raster = matrix.extract_2d_affine();
                let lies_along_axes_of_raster = to_raster.b() == 0.0 && to_raster.c() == 0.0;
                if !lies_along_axes_of_raster || !to_raster.map_rect(data.rect).contains_rect(rect) {
                    return false;
                }
            }
            clip = node.parent;
        }
        true
    }

    fn shows_nothing_of(&self, drawn_within: FloatRect, context: ContextRef) -> bool {
        drawn_within.is_empty()
            || self
                .snapshot
                .what_every_space_of_tree_shares
                .culling
                .context_culls_everything(context)
            || self.world.is_backface_culled(context.spatial)
    }

    /// Where content of `context` can show in the space's raster coordinates, antialiased: drawn within `drawn_within`
    /// as the frame places it, spread by the filters it is drawn through, within the clips that rasters of the space
    /// apply. Placing a list asks this of the ink of its runs, and keying tiles of the records in them, so what a
    /// record reaches in a frame is within what its run reaches, as far as the space's extent shows either.
    pub fn reach_of_content(
        &self,
        list: &FiltersAndClipsOfList<'_>,
        drawn_within: FloatRect,
        context: ContextRef,
    ) -> Reach<IntRect> {
        if self.shows_nothing_of(drawn_within, context) {
            return Reach::Nothing;
        }
        let (space_of_extent, extent) = changed_extent_through_filters(
            list.tree,
            list.filters,
            context.spatial,
            drawn_within,
            context.effect,
            &self.world,
        );
        let Some(bounds) = self.bounds_where_extent_lands(space_of_extent, extent, context.spatial) else {
            return Reach::Nothing;
        };
        antialiased_reach_in_device_pixels(intersect_bounds(
            bounds,
            self.rastered_clip_chain_bounds(list.tree, list.clip_bounding_filter_spread(context)),
        ))
    }

    /// As `reach_of_content`, for content a raster draws inside `composited_effect`, the innermost effect the compositor
    /// composites at or above the effect of `context`, which it leaves out with the effects around it and the clips the
    /// effect is entered within: through the filters inside the effect, within the clips inside it, and within as far
    /// past the clips it is entered within as the filters left out read, by `read_reach_of_filters_left_out` where that
    /// is known. `bounds_of_rastered_clips` gives what `rastered_bounds_of_clips_from_up_to` gives, which a caller can
    /// keep for every content of one context.
    #[allow(clippy::too_many_arguments)]
    pub fn reach_of_content_inside_composited_effect(
        &self,
        list: &FiltersAndClipsOfList<'_>,
        filters_inside_composited_effects: &FiltersOfEffects,
        drawn_within: FloatRect,
        context: ContextRef,
        composited_effect: EffectNodeIndex,
        read_reach_of_filters_left_out: Option<i32>,
        bounds_of_rastered_clips: impl FnOnce(ClipNodeIndex, ClipNodeIndex) -> Option<FloatRect>,
    ) -> Reach<IntRect> {
        antialiased_reach_of(self.bounds_of_content_inside_composited_effect(
            list,
            filters_inside_composited_effects,
            drawn_within,
            context,
            composited_effect,
            read_reach_of_filters_left_out,
            bounds_of_rastered_clips,
        ))
    }

    /// As `reach_of_content_inside_composited_effect`, without the margin antialiasing can show content past.
    #[allow(clippy::too_many_arguments)]
    pub fn bounds_of_content_inside_composited_effect(
        &self,
        list: &FiltersAndClipsOfList<'_>,
        filters_inside_composited_effects: &FiltersOfEffects,
        drawn_within: FloatRect,
        context: ContextRef,
        composited_effect: EffectNodeIndex,
        read_reach_of_filters_left_out: Option<i32>,
        bounds_of_rastered_clips: impl FnOnce(ClipNodeIndex, ClipNodeIndex) -> Option<FloatRect>,
    ) -> Reach<FloatRect> {
        if self.shows_nothing_of(drawn_within, context) {
            return Reach::Nothing;
        }
        let (space_of_extent, extent) = changed_extent_through_filters(
            list.tree,
            filters_inside_composited_effects,
            context.spatial,
            drawn_within,
            context.effect,
            &self.world,
        );
        let Some(bounds) = self.bounds_where_extent_lands(space_of_extent, extent, context.spatial) else {
            return Reach::Nothing;
        };
        let clip_bounding_filter_spread =
            clip_bounding_spread_of_filters(filters_inside_composited_effects, list.tree, context);
        let clip_composited_effect_is_entered_within = list.tree.effect_output_clip(composited_effect);
        let bounds_of_clips_inside_composited_effect =
            bounds_of_rastered_clips(clip_bounding_filter_spread, clip_composited_effect_is_entered_within);
        let clips_entered_within_widened_by_what_filters_left_out_read =
            read_reach_of_filters_left_out.and_then(|read_reach| {
                let bounds = self.rastered_clip_chain_bounds(list.tree, clip_composited_effect_is_entered_within)?;
                let twice_read_reach = 2.0 * read_reach as f32;
                Some(bounds.inflated(twice_read_reach, twice_read_reach))
            });
        reach_within_extent_limit(intersect_bounds(
            intersect_bounds(bounds, bounds_of_clips_inside_composited_effect),
            clips_entered_within_widened_by_what_filters_left_out_read,
        ))
    }

    /// The bounds, rastered in the space, of the clips from `first_clip` up to the clip before `end_clip`, using what
    /// `bounds_by_first_and_end_clip` holds, and keeping there what it works out, so that a walk of the clips of many
    /// contents passes each clip once for each end clip.
    pub fn rastered_bounds_of_clips_from_up_to(
        &self,
        tree: &VisualContextTree,
        first_clip: ClipNodeIndex,
        end_clip: ClipNodeIndex,
        bounds_by_first_and_end_clip: &mut HashMap<(ClipNodeIndex, ClipNodeIndex), Option<FloatRect>>,
        clips_without_bounds: &mut Vec<ClipNodeIndex>,
    ) -> Option<FloatRect> {
        clips_without_bounds.clear();
        let mut clip = first_clip;
        let mut bounds = loop {
            if clip.is_none() || clip == end_clip {
                break None;
            }
            if let Some(&bounds) = bounds_by_first_and_end_clip.get(&(clip, end_clip)) {
                break bounds;
            }
            clips_without_bounds.push(clip);
            clip = tree.clip_nodes[clip.0 as usize].parent;
        };
        while let Some(clip) = clips_without_bounds.pop() {
            bounds = intersect_bounds(self.rastered_affine_own_clip_bounds(tree, clip), bounds);
            bounds_by_first_and_end_clip.insert((clip, end_clip), bounds);
        }
        bounds
    }

    // None where the extent lands nowhere, Some(None) where nothing bounds where it lands.
    fn bounds_where_extent_lands(
        &self,
        space_of_extent: SpatialNodeIndex,
        extent: Extent,
        context_spatial: SpatialNodeIndex,
    ) -> Option<Option<FloatRect>> {
        let rect = match extent {
            Extent::Nothing => return None,
            Extent::Anywhere => return Some(None),
            Extent::Within(rect) => rect,
        };
        let same_space = space_of_extent == context_spatial;
        let bounds = match RectMapping::new(self.world.draw_matrix(space_of_extent)) {
            RectMapping::Affine(mapping) if same_space || self.world.draw_matrix(context_spatial).is_2d_affine() => {
                Some(mapping.map_rect(rect))
            }
            RectMapping::Projective(matrix) if same_space => {
                bounds_of_projected_rect_if_corners_in_front_of_eye(matrix, rect)
            }
            _ => None,
        };
        Some(bounds.filter(|rect| is_finite_rect(*rect)))
    }
}

pub(crate) fn intersect_bounds(bounds: Option<FloatRect>, limit: Option<FloatRect>) -> Option<FloatRect> {
    match (bounds, limit) {
        (Some(bounds), Some(limit)) => Some(bounds.intersected(limit)),
        (bounds, limit) => bounds.or(limit),
    }
}

/// Depth-sorting information shared by placement, tile selection and replay.
#[derive(PartialEq, Eq)]
pub struct DepthSorting {
    roots_of_contexts_sorting_planes_by_depth: Vec<Option<SpatialNodeIndex>>,
    /// Per spatial node in such a context, the node its plane is named by. Empty where no context sorts its planes.
    plane_by_spatial_node: Vec<SpatialNodeIndex>,
}

impl DepthSorting {
    pub fn new(tree: &VisualContextTree) -> Self {
        let roots_of_contexts_sorting_planes_by_depth = tree.roots_of_contexts_sorting_planes_by_depth();
        let plane_by_spatial_node = if roots_of_contexts_sorting_planes_by_depth.iter().any(Option::is_some) {
            tree.resolve_sorting_contexts().leaf_by_node
        } else {
            Vec::new()
        };
        Self {
            roots_of_contexts_sorting_planes_by_depth,
            plane_by_spatial_node,
        }
    }

    /// The node that names the plane the content of `spatial` is drawn in, for content of a context that sorts its
    /// planes by depth.
    pub fn plane_of(&self, spatial: SpatialNodeIndex) -> Option<SpatialNodeIndex> {
        self.root_of_context_sorting_planes_by_depth(spatial)?;
        self.plane_by_spatial_node.get(spatial.0 as usize).copied()
    }

    pub fn root_of_context_sorting_planes_by_depth(&self, spatial: SpatialNodeIndex) -> Option<SpatialNodeIndex> {
        self.roots_of_contexts_sorting_planes_by_depth
            .get(spatial.0 as usize)
            .copied()
            .flatten()
    }

    /// Whether the run is in a 3D sorting context that sorts its planes by depth, whose runs are replayed whole
    /// wherever any of them shows, as sorting the planes reads all of them.
    pub fn run_is_sorted_by_depth(&self, run: &DisplayListCommandRun) -> bool {
        self.root_of_context_sorting_planes_by_depth(run.context.spatial)
            .is_some()
    }
}
