/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes that move what is in them while no raster space moves with them, and why they have none. The tiles of the
//! space around such a node hold what it moves, and are rastered again as it does, so the overlay of layers tells of
//! it.

use super::animated_transform_spaces::{
    SubtreesThatKeepNodesFromAnchoringSpaces, roots_of_transform_animations, transform_of_node_stays_in_plane,
};
use super::commands::{SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX};
use super::layers::VisualContextNodeNamer;
use super::placement::{
    compositor_scroll_record_of, nodes_moving_what_is_under_them_without_scrolling_it,
    scrollers_in_use_without_own_space,
};
use crate::visual_context::{SpatialData, VisualContextTree};
use std::cell::LazyCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoverKind {
    StickyBox,
    ScrollerInUse,
    BoxAtAnchor,
    TransformTheCompositorAnimates,
    TransformThePageKeepsChanging,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyMoverHasNoSpace {
    ItMovesWithin(SpatialNodeIndex),
    WhatIsAroundItIsOffWholeDevicePixels(SpatialNodeIndex),
    ItsScrollerHasNone(SpatialNodeIndex),
    ItFollowsWhatItIsAnchoredTo,
    ItLeavesThePlane,
    WhatIsAroundItLeavesThePlane(SpatialNodeIndex),
    ItHoldsOneTheCompositorAnimates(SpatialNodeIndex),
    SortedByDepthInA3DSortingContext,
    ItHoldsAnEffectThatReadsWhatIsBelowIt,
    MoreMoversThanSpacesFor,
}

/// A node that moves what is in it relative to the raster space that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoverWithoutSpace {
    pub node: SpatialNodeIndex,
    pub kind: MoverKind,
    pub why: WhyMoverHasNoSpace,
}

impl MoverWithoutSpace {
    pub fn line(&self, node_namer: &dyn VisualContextNodeNamer) -> String {
        let name = |node: SpatialNodeIndex| node_namer.name_of_spatial_node(node);
        let mover = match self.kind {
            MoverKind::StickyBox => format!("sticky {}", name(self.node)),
            MoverKind::ScrollerInUse => format!("scroller {}", name(self.node)),
            MoverKind::BoxAtAnchor => format!("anchored {}", name(self.node)),
            MoverKind::TransformTheCompositorAnimates => format!("animated {}", name(self.node)),
            MoverKind::TransformThePageKeepsChanging => format!("{}, which the page keeps moving", name(self.node)),
        };
        let why = match self.why {
            WhyMoverHasNoSpace::ItMovesWithin(node) => format!("it moves within {}, which moves too", name(node)),
            WhyMoverHasNoSpace::WhatIsAroundItIsOffWholeDevicePixels(node) => {
                format!("{} around it does not keep to whole device pixels", name(node))
            }
            WhyMoverHasNoSpace::ItsScrollerHasNone(node) => format!("its scroller {} has none", name(node)),
            WhyMoverHasNoSpace::ItFollowsWhatItIsAnchoredTo => "it follows what it is anchored to".into(),
            WhyMoverHasNoSpace::ItLeavesThePlane => "it leaves the plane".into(),
            WhyMoverHasNoSpace::WhatIsAroundItLeavesThePlane(node) => {
                format!("{} around it leaves the plane", name(node))
            }
            WhyMoverHasNoSpace::ItHoldsOneTheCompositorAnimates(node) => {
                format!("it holds {}, which the compositor animates", name(node))
            }
            WhyMoverHasNoSpace::SortedByDepthInA3DSortingContext => "sorted by depth in a 3D sorting context".into(),
            WhyMoverHasNoSpace::ItHoldsAnEffectThatReadsWhatIsBelowIt => {
                "it holds an effect that reads what is below it".into()
            }
            WhyMoverHasNoSpace::MoreMoversThanSpacesFor => "past the most that get layers".into(),
        };
        format!("no layer for {mover}: {why}")
    }
}

/// The nodes that move what is in them and are none of `anchors`, which `raster_space_anchors` gives for the other
/// arguments, in the order of their indices.
pub fn movers_without_spaces(
    tree: &VisualContextTree,
    scrollers_in_use: &[SpatialNodeIndex],
    transforms_the_page_keeps_changing: &[SpatialNodeIndex],
    anchors: &[SpatialNodeIndex],
) -> Vec<MoverWithoutSpace> {
    let mut movers: Vec<(SpatialNodeIndex, MoverKind)> =
        nodes_moving_what_is_under_them_without_scrolling_it(tree, scrollers_in_use, anchors)
            .into_iter()
            .filter_map(|node| {
                let kind = match tree.spatial_nodes.get(node.0 as usize)?.data {
                    SpatialData::Sticky(_) => MoverKind::StickyBox,
                    SpatialData::AnchorScrollShift(_) => MoverKind::BoxAtAnchor,
                    _ => MoverKind::TransformTheCompositorAnimates,
                };
                Some((node, kind))
            })
            .collect();
    let has_scroll_range = |node: &SpatialNodeIndex| {
        compositor_scroll_record_of(tree, *node)
            .is_some_and(|record| record.min_scroll_offset != record.max_scroll_offset)
    };
    movers.extend(
        scrollers_in_use_without_own_space(tree, scrollers_in_use, anchors)
            .filter(has_scroll_range)
            .map(|node| (node, MoverKind::ScrollerInUse)),
    );
    let compositor_animates = |node: SpatialNodeIndex| {
        roots_of_transform_animations(tree, |root| root == node)
            .next()
            .is_some()
    };
    movers.extend(
        transforms_the_page_keeps_changing
            .iter()
            .filter(|node| tree.is_css_transform(**node) && !anchors.contains(node) && !compositor_animates(**node))
            .map(|&node| (node, MoverKind::TransformThePageKeepsChanging)),
    );
    movers.sort_unstable_by_key(|&(node, _)| node);
    movers.dedup_by_key(|&mut (node, _)| node);
    if movers.is_empty() {
        return Vec::new();
    }
    let ancestors_of = |node: SpatialNodeIndex| {
        std::iter::successors(Some(node), |node| Some(tree.spatial_nodes[node.0 as usize].parent))
            .skip(1)
            .take_while(|&node| node != VISUAL_VIEWPORT_NODE_INDEX)
    };
    let is_moving_transform =
        |node: SpatialNodeIndex| compositor_animates(node) || transforms_the_page_keeps_changing.contains(&node);
    let subtrees_that_keep_nodes_from_anchoring_spaces =
        LazyCell::new(|| SubtreesThatKeepNodesFromAnchoringSpaces::of(tree));
    let why_transform_has_no_space = |node: SpatialNodeIndex| {
        if !transform_of_node_stays_in_plane(tree, node) {
            return WhyMoverHasNoSpace::ItLeavesThePlane;
        }
        for around in ancestors_of(node) {
            if is_moving_transform(around) {
                return WhyMoverHasNoSpace::ItMovesWithin(around);
            }
            if !tree.local_transform(around, &[]).matrix.is_2d_affine() {
                return WhyMoverHasNoSpace::WhatIsAroundItLeavesThePlane(around);
            }
        }
        let is_around = |inside: SpatialNodeIndex| ancestors_of(inside).any(|around| around == node);
        if let Some(inside) = roots_of_transform_animations(tree, is_around).next() {
            return WhyMoverHasNoSpace::ItHoldsOneTheCompositorAnimates(inside);
        }
        let subtrees = &*subtrees_that_keep_nodes_from_anchoring_spaces;
        if subtrees.touch_sorting_context_by_spatial_index[node.0 as usize] {
            WhyMoverHasNoSpace::SortedByDepthInA3DSortingContext
        } else if subtrees.hold_effect_reading_root_group_by_spatial_index[node.0 as usize] {
            WhyMoverHasNoSpace::ItHoldsAnEffectThatReadsWhatIsBelowIt
        } else {
            WhyMoverHasNoSpace::MoreMoversThanSpacesFor
        }
    };
    let why_scrolled_node_has_no_space = |node: SpatialNodeIndex| {
        for around in ancestors_of(node) {
            if movers.binary_search_by_key(&around, |&(node, _)| node).is_ok() || compositor_animates(around) {
                return WhyMoverHasNoSpace::ItMovesWithin(around);
            }
            if !tree.local_transform(around, &[]).keeps_content_on_whole_device_pixels() {
                return WhyMoverHasNoSpace::WhatIsAroundItIsOffWholeDevicePixels(around);
            }
        }
        match &tree.spatial_nodes[node.0 as usize].data {
            SpatialData::Sticky(sticky) if !anchors.contains(&sticky.scroller) => {
                WhyMoverHasNoSpace::ItsScrollerHasNone(sticky.scroller)
            }
            _ => WhyMoverHasNoSpace::MoreMoversThanSpacesFor,
        }
    };
    movers
        .iter()
        .map(|&(node, kind)| MoverWithoutSpace {
            node,
            kind,
            why: match kind {
                MoverKind::BoxAtAnchor => WhyMoverHasNoSpace::ItFollowsWhatItIsAnchoredTo,
                MoverKind::StickyBox | MoverKind::ScrollerInUse => why_scrolled_node_has_no_space(node),
                MoverKind::TransformTheCompositorAnimates | MoverKind::TransformThePageKeepsChanging => {
                    why_transform_has_no_space(node)
                }
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::animated_transform_spaces::MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT;
    use crate::display_list::commands::ContextRef;
    use crate::display_list::layers::NodeNamesFromIndices;
    use crate::display_list::placement::{MAXIMUM_SCROLLER_SPACE_COUNT, raster_space_anchors};
    use crate::display_list::test_fixtures::{
        box_sticking_to_top_of_document, effects, spinning, transform, tree_with_document_scroll,
        tree_with_document_scroller,
    };
    use crate::visual_context::{PerspectiveData, TransformData};
    use libgfx_rust::{
        CompositingAndBlendingOperator, FloatMatrix4x4, FloatRect, IntRect, perspective_matrix, rotation_matrix,
        scale_matrix, translation_matrix,
    };

    fn lines_of(
        tree: &VisualContextTree,
        scrollers_in_use: &[SpatialNodeIndex],
        transforms_the_page_keeps_changing: &[SpatialNodeIndex],
    ) -> Vec<String> {
        let anchors = raster_space_anchors(tree, scrollers_in_use, transforms_the_page_keeps_changing);
        movers_without_spaces(tree, scrollers_in_use, transforms_the_page_keeps_changing, &anchors)
            .iter()
            .map(|mover| mover.line(&NodeNamesFromIndices))
            .collect()
    }

    fn transformed(tree: &mut VisualContextTree, parent: SpatialNodeIndex, matrix: FloatMatrix4x4) -> SpatialNodeIndex {
        let transform = TransformData {
            matrix,
            ..transform(FloatRect::new(0.0, 0.0, 100.0, 100.0))
        };
        tree.append_spatial(SpatialData::Transform(transform), parent)
    }

    fn moved_by(tree: &mut VisualContextTree, parent: SpatialNodeIndex, x: f32) -> SpatialNodeIndex {
        transformed(tree, parent, translation_matrix(x, 0.0, 0.0))
    }

    fn sticky_box(tree: &mut VisualContextTree, document: ContextRef, parent: SpatialNodeIndex) -> SpatialNodeIndex {
        let sticky = box_sticking_to_top_of_document(document.spatial, 700.0, 50.0);
        tree.append_spatial(SpatialData::Sticky(sticky), parent)
    }

    #[test]
    fn a_mover_with_a_space_is_not_told_of() {
        let (mut tree, _, document) = tree_with_document_scroll();
        sticky_box(&mut tree, document, document.spatial);
        let animated = moved_by(&mut tree, document.spatial, 10.0);
        let moved_by_page = moved_by(&mut tree, document.spatial, 20.0);
        // The page moved this one long ago.
        moved_by(&mut tree, document.spatial, 30.0);
        tree.set_visual_animations(vec![spinning(animated)]);
        assert!(lines_of(&tree, &[], &[moved_by_page]).is_empty());
    }

    #[test]
    fn a_sticky_box_tells_what_around_it_keeps_a_space_from_it() {
        let (mut tree, _, document) = tree_with_document_scroll();
        let scaled = transformed(&mut tree, document.spatial, scale_matrix(1.5, 1.5, 1.0));
        let in_scaled = sticky_box(&mut tree, document, scaled);
        let halfway_between_pixels = moved_by(&mut tree, document.spatial, 0.5);
        let in_halfway = sticky_box(&mut tree, document, halfway_between_pixels);
        let animated = moved_by(&mut tree, document.spatial, 10.0);
        let in_animated = sticky_box(&mut tree, document, animated);
        tree.set_visual_animations(vec![spinning(animated)]);
        assert_eq!(
            lines_of(&tree, &[], &[]),
            [
                format!(
                    "no layer for sticky s{}: s{} around it does not keep to whole device pixels",
                    in_scaled.0, scaled.0
                ),
                format!(
                    "no layer for sticky s{}: s{} around it does not keep to whole device pixels",
                    in_halfway.0, halfway_between_pixels.0
                ),
                format!(
                    "no layer for sticky s{}: it moves within s{}, which moves too",
                    in_animated.0, animated.0
                ),
            ]
        );
    }

    #[test]
    fn scrollers_past_the_most_that_get_spaces_are_told_of_with_the_sticky_boxes_in_them() {
        let scrollports: Vec<IntRect> = (0..MAXIMUM_SCROLLER_SPACE_COUNT as i32)
            .map(|index| IntRect::new(0, 100 * index, 400, 80))
            .collect();
        let (mut tree, _, scrollers) = tree_with_document_scroller(&scrollports);
        let in_use: Vec<SpatialNodeIndex> = scrollers.iter().map(|scroller| scroller.spatial).collect();
        // The document has one of the spaces.
        let past_the_most = *in_use.last().unwrap();
        assert_eq!(
            lines_of(&tree, &in_use, &[]),
            [format!(
                "no layer for scroller s{}: past the most that get layers",
                past_the_most.0
            )]
        );
        assert!(lines_of(&tree, &in_use[..in_use.len() - 1], &[]).is_empty());

        let sticky = box_sticking_to_top_of_document(past_the_most, 700.0, 50.0);
        let in_scroller = tree.append_spatial(SpatialData::Sticky(sticky), past_the_most);
        assert_eq!(
            lines_of(&tree, &in_use, &[])[1],
            format!(
                "no layer for sticky s{}: it moves within s{}, which moves too",
                in_scroller.0, past_the_most.0
            )
        );
    }

    #[test]
    fn a_transform_the_page_keeps_changing_tells_why_it_has_no_space() {
        let (mut tree, _, document) = tree_with_document_scroll();
        let stage = moved_by(&mut tree, document.spatial, 10.0);
        let in_stage = moved_by(&mut tree, stage, 20.0);
        let turned = transformed(&mut tree, document.spatial, rotation_matrix([0.0, 1.0, 0.0], 1.0));
        let perspective = tree.append_spatial(
            SpatialData::Perspective(PerspectiveData {
                matrix: perspective_matrix(1000.0),
                flattens_inherited_transform: false,
            }),
            document.spatial,
        );
        let in_perspective = moved_by(&mut tree, perspective, 30.0);
        let holds_animated = moved_by(&mut tree, document.spatial, 40.0);
        let animated = moved_by(&mut tree, holds_animated, 50.0);
        let holds_blending = moved_by(&mut tree, document.spatial, 60.0);
        tree.append_effect_node_under(
            ContextRef {
                spatial: holds_blending,
                ..document
            },
            effects(1.0, CompositingAndBlendingOperator::Multiply),
        );
        tree.set_visual_animations(vec![spinning(animated)]);
        let moving = [stage, in_stage, turned, in_perspective, holds_animated, holds_blending];
        let line = |node: SpatialNodeIndex, why: String| {
            format!("no layer for s{}, which the page keeps moving: {why}", node.0)
        };
        assert_eq!(
            lines_of(&tree, &[], &moving),
            [
                line(in_stage, format!("it moves within s{}, which moves too", stage.0)),
                line(turned, "it leaves the plane".into()),
                line(in_perspective, format!("s{} around it leaves the plane", perspective.0)),
                line(
                    holds_animated,
                    format!("it holds s{}, which the compositor animates", animated.0)
                ),
                line(holds_blending, "it holds an effect that reads what is below it".into()),
            ]
        );
    }

    #[test]
    fn transforms_past_the_most_that_get_spaces_are_told_of() {
        let (mut tree, _, document) = tree_with_document_scroll();
        let moving: Vec<SpatialNodeIndex> = (0..=MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT)
            .map(|index| moved_by(&mut tree, document.spatial, index as f32))
            .collect();
        assert_eq!(
            lines_of(&tree, &[], &moving),
            [format!(
                "no layer for s{}, which the page keeps moving: past the most that get layers",
                moving.last().unwrap().0
            )]
        );
    }
}
