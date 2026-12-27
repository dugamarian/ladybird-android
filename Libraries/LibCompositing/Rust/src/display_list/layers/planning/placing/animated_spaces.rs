/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Geometry of runs in animated transform spaces and in the spaces of planes.

use super::*;
use crate::display_list::animated_transform_spaces::roots_of_transform_animations;
use crate::display_list::effect_geometry::spreading_filter_of;
use crate::display_list::placement::{RasterOfPlane, enclosing_int_rect_within_extent_limit, is_finite_rect};
use crate::visual_context::world_transforms::bounds_of_projected_rect_if_corners_in_front_of_eye;

/// What there is to know of the spaces whose anchors the compositor animates or the page changes before anything is
/// placed in them, by the index of the space.
pub(super) struct AnimatedSpaces {
    /// Where the content of each space can show in the space it is in, or none for a space that gets no content.
    pub swept: Vec<Option<IntRect>>,
    /// The runs that move with the anchor of each space, those of the spaces inside it among them.
    pub runs: Vec<Vec<usize>>,
    /// As `WhatThePageChangesOfPlan::rect_moved_with_anchor_by_space_index` has them.
    pub rects_the_page_moves: Vec<Option<IntRect>>,
}

impl ListBeingPlaced<'_> {
    pub(super) fn animated_spaces(
        &self,
        without_layers: &mut Vec<(AnimatedNode, WhyAnimationHasNoLayer)>,
    ) -> AnimatedSpaces {
        let spaces = self.tables.spaces();
        let mut animated_spaces = AnimatedSpaces {
            swept: vec![None; spaces.len()],
            runs: vec![Vec::new(); spaces.len()],
            rects_the_page_moves: vec![None; spaces.len()],
        };
        if !self.some_space_is_animated {
            return animated_spaces;
        }
        for (index, run) in self.list.runs().enumerate() {
            let deepest_space = self.tables.deepest_space_of(run.context.spatial);
            for space in space_and_ancestors_below_viewport(spaces, deepest_space) {
                if is_animated_space(&spaces[space.0]) {
                    animated_spaces.runs[space.0].push(index);
                }
            }
        }
        let mut why_space_gets_no_content = vec![None; spaces.len()];
        // Spaces come after those around them, and how far one reaches is known once that of those inside it is.
        for (index, runs) in animated_spaces.runs.iter().enumerate().rev() {
            let space = RasterSpaceIndex(index);
            let content_reach = self.reach_of_runs_in_animated_space(space, runs, &animated_spaces.swept);
            if self.page_moves_anchor_of_space[index] && !self.some_space_moves_past_its_anchor(space) {
                animated_spaces.rects_the_page_moves[index] = match content_reach {
                    Reach::Nothing => Some(IntRect::default()),
                    Reach::Within(rect) => Some(self.rect_with_what_is_read_in_animated_space(space, runs, rect)),
                    Reach::Anywhere => None,
                };
            }
            if runs.is_empty() {
                continue;
            }
            match self.swept_reach_of_animated_space_in_parent_space(space, runs, content_reach) {
                Ok(reach) => animated_spaces.swept[index] = Some(reach),
                Err(why) => why_space_gets_no_content[index] = Some(why),
            }
        }
        without_layers.extend(
            spaces
                .iter()
                .zip(why_space_gets_no_content)
                .filter_map(|(space, why)| Some((AnimatedNode::Transform(space.anchor), why?))),
        );
        animated_spaces
    }

    // Whether another space is anchored under the anchor of `space` without being inside the space, as one of a
    // scroller or a sticky box is, which is made for where the anchor is now.
    fn some_space_moves_past_its_anchor(&self, space: RasterSpaceIndex) -> bool {
        let spaces = self.tables.spaces();
        let anchor = spaces[space.0].anchor;
        let is_under_anchor = |mut node: SpatialNodeIndex| {
            while node != VISUAL_VIEWPORT_NODE_INDEX && node != anchor {
                node = self.tree.spatial_nodes[node.0 as usize].parent;
            }
            node == anchor
        };
        spaces.iter().enumerate().skip(1).any(|(index, other)| {
            !space_is_ancestor_or_self(spaces, space, RasterSpaceIndex(index)) && is_under_anchor(other.anchor)
        })
    }

    // Where the runs, which move with `space`, show in the raster coordinates of the space. Those of a space inside it
    // show where `swept` has all of that space, or each by itself where that space gets no content.
    fn reach_of_runs_in_animated_space(
        &self,
        space: RasterSpaceIndex,
        run_indices: &[usize],
        swept: &[Option<IntRect>],
    ) -> Reach<IntRect> {
        let spaces = self.tables.spaces();
        let reach_of_spaces_inside = spaces
            .iter()
            .zip(swept)
            .filter(|(inside, _)| inside.parent_index == space)
            .filter_map(|(_, swept)| swept.filter(|swept| !swept.is_empty()))
            .fold(Reach::Nothing, |reach, swept| reach.united(Reach::Within(swept)));
        run_indices.iter().fold(reach_of_spaces_inside, |reach, &run_index| {
            let run = self.list.run(run_index);
            if run.ink_bounds.is_empty() || self.run_is_transparent(run) {
                return reach;
            }
            let space_directly_inside =
                space_and_ancestors_below_viewport(spaces, self.tables.deepest_space_of(run.context.spatial))
                    .take_while(|&inside| inside != space)
                    .last();
            if space_directly_inside.is_some_and(|inside| swept[inside.0].is_some()) {
                return reach;
            }
            reach.united(self.reach_of_content_in_space(
                space,
                run.ink_bounds.to_float(),
                run.context,
                self.context_moves_within_space(run.context, space),
            ))
        })
    }

    // `content_rect` of the raster coordinates of `space`, which the runs that move with the space show within, with what
    // the filters that move with it read around them.
    fn rect_with_what_is_read_in_animated_space(
        &self,
        space: RasterSpaceIndex,
        run_indices: &[usize],
        content_rect: IntRect,
    ) -> IntRect {
        const LARGEST_READ_REACH: i32 = LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS;
        let inflated = |rect: IntRect, by: i32| rect.inflated_edges(by, by, by, by);
        let (tree, spaces, geometry) = (self.tree, self.tables.spaces(), &self.geometries[space.0].raster);
        let moves_with_space = |other: RasterSpaceIndex| space_is_ancestor_or_self(spaces, space, other);
        let holds_other_spaces =
            (0..spaces.len()).any(|index| index != space.0 && moves_with_space(RasterSpaceIndex(index)));
        if holds_other_spaces {
            return inflated(content_rect, LARGEST_READ_REACH);
        }
        let mut rect = content_rect;
        let mut read_reach_of_filters = 0;
        let mut effect_is_visited = vec![false; tree.effect_nodes.len()];
        for &run_index in run_indices {
            for effect in tree.effect_chain_from(self.list.run(run_index).context.effect) {
                if std::mem::replace(&mut effect_is_visited[effect.0 as usize], true) {
                    break;
                }
                let node = &tree.effect_nodes[effect.0 as usize];
                if !moves_with_space(self.tables.deepest_space_of(node.spatial)) {
                    continue;
                }
                if matches!(&node.data, EffectNodeData::Effects(effects) if effects.backdrop_filter.is_some()) {
                    rect = match backdrop_filter_read_reach(tree, geometry, effect) {
                        Reach::Within(read_rect) => rect.united(read_rect),
                        Reach::Nothing => rect,
                        Reach::Anywhere => return inflated(content_rect, LARGEST_READ_REACH),
                    };
                }
                if let Some(filter) = spreading_filter_of(node) {
                    let effect_to_raster = geometry.world.draw_matrix(node.spatial);
                    read_reach_of_filters +=
                        filter_read_reach_in_device_pixels(filter, &effect_to_raster).unwrap_or(LARGEST_READ_REACH);
                }
            }
        }
        inflated(rect, read_reach_of_filters.min(LARGEST_READ_REACH))
    }

    // Where the runs can show in the raster coordinates of `space` wherever anything moves them within it: within the
    // clips fixed in the space.
    pub(super) fn reach_of_runs_within_clips_fixed_in_space(
        &self,
        space: RasterSpaceIndex,
        run_indices: impl Iterator<Item = usize>,
    ) -> Reach<IntRect> {
        run_indices.fold(Reach::Nothing, |reach, run_index| {
            reach.united(self.reach_within_fixed_clips(space, self.list.run(run_index).context))
        })
    }

    pub(super) fn sweep_animated_rect(&self, space: &RasterSpace, rect: IntRect) -> Option<IntRect> {
        let RasterSpaceAnchorKind::AnimatedTransform {
            raster_scale,
            raster_translation,
        } = space.anchor_kind
        else {
            unreachable!("only animated spaces are swept through a transform");
        };
        let rect_in_anchor_space = FloatRect::new(
            (rect.x as f32 - raster_translation.x) / raster_scale,
            (rect.y as f32 - raster_translation.y) / raster_scale,
            rect.width as f32 / raster_scale,
            rect.height as f32 / raster_scale,
        );
        self.swept_reach_in_space(space.parent_index, space.anchor, rect_in_anchor_space)
    }

    /// Whether the compositor animates a transform of the tree, which can turn a plane to show its back face.
    pub(super) fn tree_has_transform_animations(&self) -> bool {
        roots_of_transform_animations(self.tree, |_| true).next().is_some()
    }

    /// Where content within `rect` of the raster of `space`, the space of a plane, shows in the raster coordinates of
    /// the space it is in, with what antialiasing draws around it. None where part of it lies behind the eye, or where a
    /// transform the compositor animates moves the plane within that space.
    pub(super) fn project_plane_rect(&self, space: &RasterSpace, rect: IntRect) -> Option<IntRect> {
        let raster_scale = match space.anchor_kind {
            RasterSpaceAnchorKind::Plane {
                raster: RasterOfPlane::InOwnCoordinates { raster_scale },
            } => raster_scale,
            RasterSpaceAnchorKind::Plane {
                raster: RasterOfPlane::AsContentOfSpaceAround,
            } => return Some(rect),
            _ => unreachable!("only the space of a plane is projected into the space it is in"),
        };
        let compositor_animates_plane = roots_of_transform_animations(self.tree, |node| node == space.anchor)
            .next()
            .is_some();
        if compositor_animates_plane
            || self
                .tables
                .animation_samples_move_spatial_within_space(space.anchor, space.parent_index)
        {
            return None;
        }
        let rect_in_plane = FloatRect::new(
            rect.x as f32 / raster_scale,
            rect.y as f32 / raster_scale,
            rect.width as f32 / raster_scale,
            rect.height as f32 / raster_scale,
        );
        let plane_to_parent = self.geometries[space.parent_index.0]
            .raster
            .world
            .draw_matrix(space.anchor);
        let bounds = bounds_of_projected_rect_if_corners_in_front_of_eye(plane_to_parent, rect_in_plane)
            .filter(|bounds| is_finite_rect(*bounds))?;
        let margin = ANTIALIASING_MARGIN_IN_DEVICE_PIXELS;
        Some(enclosing_int_rect_within_extent_limit(bounds).inflated_edges(margin, margin, margin, margin))
    }

    /// Where content of `space`, whose anchor the compositor animates, can show in the raster coordinates of the space
    /// it is in wherever the animation takes it, or why the space holds none of it: content that a frame cannot
    /// composite through the anchor's transform, or whose reach nothing bounds, which would cut every tile around it.
    /// `content_reach_in_space` is where the content shows in the space.
    fn swept_reach_of_animated_space_in_parent_space(
        &self,
        space: RasterSpaceIndex,
        run_indices_of_space: &[usize],
        content_reach_in_space: Reach<IntRect>,
    ) -> Result<IntRect, WhyAnimationHasNoLayer> {
        let raster_space = self.tables.spaces()[space.0];
        let content_rect = match content_reach_in_space {
            Reach::Nothing => return Ok(IntRect::default()),
            Reach::Anywhere => return Err(WhyAnimationHasNoLayer::NothingBoundsWhereItMoves),
            Reach::Within(rect) => rect,
        };
        let parent_space = raster_space.parent_index;
        let reach_within_clips_fixed_in_parent_space =
            self.reach_of_runs_within_clips_fixed_in_space(parent_space, run_indices_of_space.iter().copied());
        let swept_reach = match self.sweep_animated_rect(&raster_space, content_rect) {
            Some(swept_rect) => reach_within_clips_fixed_in_parent_space.limited_to(swept_rect),
            None => reach_within_clips_fixed_in_parent_space,
        };
        if swept_reach == Reach::Anywhere {
            return Err(WhyAnimationHasNoLayer::NothingBoundsWhereItMoves);
        }
        Ok(self.geometries[parent_space.0].part_of_extent_reached_by(swept_reach))
    }
}
