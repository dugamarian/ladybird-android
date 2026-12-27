/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Pack paint-ordered siblings against their draw and backdrop-read bounds in their lowest common raster space.

use super::raster_spaces_for_placing::rect_swept_over_translations;
use crate::display_list::layers::LayerPlacement;
use crate::display_list::placement::{RasterSpace, RasterSpaceAnchorKind, RasterSpaceIndex};
use crate::display_list::reach::Reach;
use libgfx_rust::IntRect;

pub(super) struct SpaceGraph<'a> {
    pub(super) spaces: &'a [RasterSpace],
    pub(super) sweep_animated_rect: &'a dyn Fn(&RasterSpace, IntRect) -> Option<IntRect>,
    pub(super) project_plane_rect: &'a dyn Fn(&RasterSpace, IntRect) -> Option<IntRect>,
}

impl LayerPlacement {
    pub(super) fn in_parent_space(&self, parent: RasterSpaceIndex) -> Self {
        let composite_clips = if self
            .composite_clips
            .iter()
            .any(|clip| clip.raster_space_index == parent)
        {
            self.composite_clips
                .iter()
                .filter(|clip| clip.raster_space_index != parent)
                .cloned()
                .collect()
        } else {
            self.composite_clips.clone()
        };
        Self {
            raster_space_index: parent,
            composite_clips,
        }
    }
}

impl SpaceGraph<'_> {
    /// Where what reaches `reach` in `space` reaches in the space around that one, which `space` is set to, for something
    /// at `placement` with `spreading_filters_around` it. What the filters read of it the clips around them don't cut,
    /// so it reaches as far as the clips inside all of the filters leave it.
    pub(super) fn lift(
        &self,
        space: &mut RasterSpaceIndex,
        reach: Reach<IntRect>,
        placement: &LayerPlacement,
        spreading_filters_around: u32,
    ) -> Reach<IntRect> {
        let raster = &self.spaces[space.0];
        let reach = match (raster.anchor_kind, reach) {
            (_, Reach::Nothing) => Reach::Nothing,
            (_, Reach::Within(rect)) if rect.is_empty() => Reach::Nothing,
            (RasterSpaceAnchorKind::AnimatedTransform { .. }, Reach::Within(rect)) => {
                // A backdrop read can extend outside the swept ink of this space.
                (self.sweep_animated_rect)(raster, rect).map_or(Reach::Anywhere, Reach::Within)
            }
            (RasterSpaceAnchorKind::Plane { .. }, Reach::Within(rect)) => {
                (self.project_plane_rect)(raster, rect).map_or(Reach::Anywhere, Reach::Within)
            }
            // It is in the coordinates of the space around it.
            (RasterSpaceAnchorKind::InsideClip { .. }, reach) => reach,
            (_, Reach::Within(rect)) => Reach::Within(rect_swept_over_translations(
                rect,
                raster.lowest_anchor_translation,
                raster.highest_anchor_translation,
            )),
            (_, Reach::Anywhere) => Reach::Anywhere,
        };
        *space = raster.parent_index;
        placement
            .composite_clips
            .iter()
            .filter(|clip| {
                clip.raster_space_index == *space && clip.spreading_filters_around >= spreading_filters_around
            })
            .fold(reach, |reach, clip| reach.limited_to(clip.rect))
    }

    /// Where what reaches `reach` at `placement` reaches in `space`, which is around the space it is in, and its
    /// placement once the rasters of that space hold it.
    pub(super) fn lifted_into(
        &self,
        space: RasterSpaceIndex,
        mut reach: Reach<IntRect>,
        placement: &LayerPlacement,
        spreading_filters_around: u32,
    ) -> (Reach<IntRect>, LayerPlacement) {
        let mut placement = placement.clone();
        while placement.raster_space_index != space {
            let mut lifted_into = placement.raster_space_index;
            reach = self.lift(&mut lifted_into, reach, &placement, spreading_filters_around);
            placement = placement.in_parent_space(lifted_into);
        }
        (reach, placement)
    }

    pub(super) fn swept_overlap(
        &self,
        first: &LayerPlacement,
        mut first_reach: Reach<IntRect>,
        second: &LayerPlacement,
        mut second_reach: Reach<IntRect>,
        spreading_filters_around: u32,
    ) -> bool {
        let (mut first_space, mut second_space) = (first.raster_space_index, second.raster_space_index);
        // Space indices are topologically ordered, so lifting the larger one meets at the lowest common ancestor.
        while first_space != second_space {
            if first_space.0 > second_space.0 {
                first_reach = self.lift(&mut first_space, first_reach, first, spreading_filters_around);
            } else {
                second_reach = self.lift(&mut second_space, second_reach, second, spreading_filters_around);
            }
        }
        first_reach.meets(second_reach)
    }
}

pub(super) struct SiblingBounds {
    pub location: LayerPlacement,
    pub ordering: Reach<IntRect>,
    pub backdrop: Reach<IntRect>,
    pub painted: bool,
}

// Prefer the lowest reachable compatible layer. In particular a disjoint run can pass a painted overlay
// with the same placement and rejoin the base, even after an earlier run needed that overlay.
pub(super) fn merge_target(
    graph: &SpaceGraph,
    siblings: &[SiblingBounds],
    placement: &LayerPlacement,
    reach: Reach<IntRect>,
    spreading_filters_around: u32,
) -> Option<usize> {
    let mut target = None;
    for (index, sibling) in siblings.iter().enumerate().rev() {
        if sibling.painted && &sibling.location == placement {
            target = Some(index);
        }
        if graph.swept_overlap(
            placement,
            reach,
            &sibling.location,
            sibling.ordering,
            spreading_filters_around,
        ) {
            break;
        }
    }
    target
}
