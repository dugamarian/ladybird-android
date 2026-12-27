/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a page changes of a tree without changing which nodes the tree has: the values of single nodes, as a script
//! does that moves boxes, fades them or clips them otherwise with each step of a scroll.

use super::{
    ClipData, ClipNode, ClipNodeData, ClipNodeIndex, EffectNode, EffectNodeData, EffectNodeIndex, EffectsData,
    SpatialData, SpatialNodeIndex, TransformData, VisualContextTree,
};
use crate::display_list::commands::{ClipMode, VISUAL_VIEWPORT_NODE_INDEX};
use libgfx_rust::FloatRect;
use libgfx_rust::path::Path;
use std::sync::Arc;

/// Nodes of CSS transforms, of effects and of clips of a tree, each kind in the order of their indices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodesOfTree {
    pub transforms: Vec<SpatialNodeIndex>,
    pub effects: Vec<EffectNodeIndex>,
    pub clips: Vec<ClipNodeIndex>,
}

/// The nodes of a tree that the page keeps changing from one tree to the next, as the compositor that draws the trees
/// notices, each kind in the order of their indices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodesThePageKeepsChanging {
    /// The nodes of CSS transforms.
    pub transforms: Vec<SpatialNodeIndex>,
    /// Those of `transforms` that the page has left alone for a while, as after a scroll.
    pub transforms_at_rest: Vec<SpatialNodeIndex>,
    /// The nodes of effects whose opacity or filter changes.
    pub effects: Vec<EffectNodeIndex>,
    /// The nodes of clips that change otherwise than by moving with what is inside them.
    pub clips: Vec<ClipNodeIndex>,
}

impl VisualContextTree {
    /// The nodes of CSS transforms that transform their content otherwise than in `earlier`, the nodes of effects whose
    /// opacity or filter is another there, and the nodes of clips that may clip the same content otherwise. `earlier`
    /// has the nodes this tree has.
    pub fn nodes_with_other_values_than(&self, earlier: &Self) -> NodesOfTree {
        debug_assert_eq!(self.structural_epoch, earlier.structural_epoch);
        let has_other_transform = |data: &SpatialData, earlier: &SpatialData| match (data, earlier) {
            (SpatialData::Transform(transform), SpatialData::Transform(earlier)) => {
                transforms_content_otherwise(transform, earlier)
            }
            _ => false,
        };
        let has_other_opacity_or_filter = |data: &EffectNodeData, earlier: &EffectNodeData| match (data, earlier) {
            (EffectNodeData::Effects(effects), EffectNodeData::Effects(earlier)) => {
                effects.opacity != earlier.opacity || effects.filter != earlier.filter
            }
            _ => false,
        };
        NodesOfTree {
            transforms: (0u32..)
                .map(SpatialNodeIndex)
                .zip(self.spatial_nodes.iter().zip(&earlier.spatial_nodes))
                .filter(|(index, (node, earlier))| {
                    self.is_css_transform(*index) && has_other_transform(&node.data, &earlier.data)
                })
                .map(|(index, _)| index)
                .collect(),
            effects: (0u32..)
                .map(EffectNodeIndex)
                .zip(self.effect_nodes.iter().zip(&earlier.effect_nodes))
                .filter(|(_, (node, earlier))| has_other_opacity_or_filter(&node.data, &earlier.data))
                .map(|(index, _)| index)
                .collect(),
            clips: (0u32..)
                .map(ClipNodeIndex)
                .zip(self.clip_nodes.iter().zip(&earlier.clip_nodes))
                .filter(|(_, (node, earlier))| may_clip_same_content_otherwise(&node.data, &earlier.data))
                .map(|(index, _)| index)
                .collect(),
        }
    }

    /// The nodes of CSS transforms that transform their content otherwise than in `earlier`, the nodes of effects of
    /// another opacity than there, and the nodes of clips of other values, where nothing else that plans of layers and
    /// tiles read differs between the trees, and a plan reads the same of both opacities of each effect. None where more
    /// differs, or where one of the clips clips everything in one tree alone.
    pub fn nodes_that_alone_differ_from(&self, earlier: &Self) -> Option<NodesOfTree> {
        if !self.differs_only_in_values_of_nodes_from(earlier) {
            return None;
        }
        let mut differing = NodesOfTree::default();
        for (index, (node, earlier_node)) in (0u32..).zip(self.spatial_nodes.iter().zip(&earlier.spatial_nodes)) {
            let index = SpatialNodeIndex(index);
            if node.parent != earlier_node.parent {
                return None;
            }
            if index == VISUAL_VIEWPORT_NODE_INDEX || node.data.has_same_content_as(&earlier_node.data) {
                continue;
            }
            let (SpatialData::Transform(transform), SpatialData::Transform(earlier)) = (&node.data, &earlier_node.data)
            else {
                return None;
            };
            let differs_only_in_how_it_transforms = TransformData {
                matrix: transform.matrix,
                origin: transform.origin,
                ..*earlier
            } == *transform;
            if !transform.role.is_css_transform() || !differs_only_in_how_it_transforms {
                return None;
            }
            differing.transforms.push(index);
        }
        for (index, (node, earlier_node)) in (0u32..).zip(self.clip_nodes.iter().zip(&earlier.clip_nodes)) {
            let place_of = |node: &ClipNode| (node.parent, node.spatial, node.clips_everything);
            if place_of(node) != place_of(earlier_node) {
                return None;
            }
            if node.data != earlier_node.data {
                differing.clips.push(ClipNodeIndex(index));
            }
        }
        for (index, (node, earlier_node)) in (0u32..).zip(self.effect_nodes.iter().zip(&earlier.effect_nodes)) {
            if node == earlier_node {
                continue;
            }
            if !effects_plan_layers_alike(node, earlier_node) {
                return None;
            }
            differing.effects.push(EffectNodeIndex(index));
        }
        Some(differing)
    }

    /// The tree with the bounds of each of `clips` farther out by `leeway` on every side, and a clip to a path as one to
    /// those bounds, for what is worked out of the tree to hold as the page changes the clips by no more than that. Clips
    /// that clip everything, and those that leave what is outside them, stay as they are. None where all do.
    pub fn with_leeway_around_clips(
        &self,
        clips: impl Iterator<Item = ClipNodeIndex>,
        leeway: i32,
    ) -> Option<VisualContextTree> {
        let mut clips = clips
            .filter(|clip| {
                let node = &self.clip_nodes[clip.0 as usize];
                !node.clips_everything && node.data.bounds().is_some()
            })
            .peekable();
        clips.peek()?;
        let mut tree = self.clone();
        for clip in clips {
            match &mut tree.clip_nodes[clip.0 as usize].data {
                ClipNodeData::Rect(clip) => clip.rect = clip.rect.inflated(2.0 * leeway as f32, 2.0 * leeway as f32),
                ClipNodeData::Path(clip) => {
                    clip.bounding_rect = clip.bounding_rect.inflated_edges(leeway, leeway, leeway, leeway);
                    clip.path = Arc::new(path_around(clip.bounding_rect.to_float()));
                }
                ClipNodeData::Dead => {}
            }
        }
        Some(tree)
    }

    /// Whether the node is one of a CSS transform, which the zoom of the visual viewport is not.
    pub fn is_css_transform(&self, node: SpatialNodeIndex) -> bool {
        node != VISUAL_VIEWPORT_NODE_INDEX
            && matches!(
                self.spatial_nodes.get(node.0 as usize).map(|node| &node.data),
                Some(SpatialData::Transform(transform)) if transform.role.is_css_transform()
            )
    }

    /// Whether the node is one of effects that a page can change the opacity or the filter of.
    pub fn is_effects_node(&self, node: EffectNodeIndex) -> bool {
        matches!(
            self.effect_nodes.get(node.0 as usize).map(|node| &node.data),
            Some(EffectNodeData::Effects(_))
        )
    }

    /// Whether `earlier`, a tree of another structure that this one came after, has the CSS transform that this tree has
    /// at `node`, as far as the place of the transform tells.
    pub fn has_transform_of_earlier_tree_at(&self, earlier: &Self, node: SpatialNodeIndex) -> bool {
        self.is_css_transform(node)
            && earlier.is_css_transform(node)
            && self.spatial_nodes[node.0 as usize].parent == earlier.spatial_nodes[node.0 as usize].parent
    }

    /// Whether `earlier`, a tree of another structure that this one came after, has the effects that this tree has at
    /// `node`, as far as the place of the effects tells.
    pub fn has_effects_of_earlier_tree_at(&self, earlier: &Self, node: EffectNodeIndex) -> bool {
        if !self.is_effects_node(node) || !earlier.is_effects_node(node) {
            return false;
        }
        let (effects, earlier_effects) = (
            &self.effect_nodes[node.0 as usize],
            &earlier.effect_nodes[node.0 as usize],
        );
        (effects.parent, effects.spatial) == (earlier_effects.parent, earlier_effects.spatial)
    }

    /// Whether `earlier`, a tree of another structure that this one came after, has the clip that this tree has at
    /// `node`, as far as the place of the clip tells.
    pub fn has_clip_of_earlier_tree_at(&self, earlier: &Self, node: ClipNodeIndex) -> bool {
        let clip_at_node = |tree: &Self| {
            let clip = tree.clip_nodes.get(node.0 as usize)?;
            (!matches!(clip.data, ClipNodeData::Dead)).then_some((clip.parent, clip.spatial))
        };
        clip_at_node(self).is_some_and(|clip| Some(clip) == clip_at_node(earlier))
    }

    /// Whether the node is one of effects that leave their content as it is, which a tree has where the page says that
    /// they will change.
    pub fn is_effects_node_without_effect(&self, node: EffectNodeIndex) -> bool {
        matches!(
            self.effect_nodes.get(node.0 as usize).map(|node| &node.data),
            Some(EffectNodeData::Effects(effects)) if !effects.needs_layer()
        )
    }
}

fn path_around(rect: FloatRect) -> Path {
    let mut path = Path::new();
    path.move_to(rect.top_left());
    for corner in [rect.top_right(), rect.bottom_right(), rect.bottom_left()] {
        path.line_to(corner);
    }
    path.close();
    path
}

/// Whether a transform transforms what is in its box otherwise than it did in `earlier`. A layout that moves the box, as
/// it does with all that is below a header that folds, moves the origin along.
fn transforms_content_otherwise(transform: &TransformData, earlier: &TransformData) -> bool {
    // Far down a long page, places are only known to about this many pixels.
    const PRECISION: f32 = 0.125;
    if transform.matrix != earlier.matrix {
        return true;
    }
    let origin_moved_by = transform.origin - earlier.origin;
    let box_moved_by = transform.bounds.top_left() - earlier.bounds.top_left();
    let origin_moved_in_box_by = origin_moved_by - box_moved_by;
    let origin_moved_in_box = origin_moved_in_box_by.x.abs().max(origin_moved_in_box_by.y.abs()) > PRECISION;
    origin_moved_in_box && transform.matrix_including_origin() != earlier.matrix_including_origin()
}

/// Whether a clip that intersects differs from what it was in `earlier` otherwise than as it moves with what is inside
/// it. The rect of a box that clips its content to itself does so as the page is laid out anew.
fn may_clip_same_content_otherwise(data: &ClipNodeData, earlier: &ClipNodeData) -> bool {
    match (data, earlier) {
        (ClipNodeData::Rect(clip), ClipNodeData::Rect(earlier)) => {
            let ClipData {
                rect,
                corner_radii,
                mode,
            } = clip;
            *mode == ClipMode::Intersect
                && clip != earlier
                && (*corner_radii != earlier.corner_radii || !is_moved_as_a_whole(*rect, earlier.rect))
        }
        (ClipNodeData::Path(clip), ClipNodeData::Path(earlier)) => clip != earlier,
        _ => false,
    }
}

/// Whether `rect` is `earlier` at another place, which rounding to whole device pixels can make a pixel larger or
/// smaller there.
fn is_moved_as_a_whole(rect: FloatRect, earlier: FloatRect) -> bool {
    // How far both edges move along an axis, where they move together.
    let moved_by = |[edge, opposite_edge]: [f32; 2], [earlier_edge, earlier_opposite_edge]: [f32; 2]| {
        let (moved_by, opposite_moved_by) = (edge - earlier_edge, opposite_edge - earlier_opposite_edge);
        ((moved_by - opposite_moved_by).abs() <= 1.0).then_some(if moved_by * opposite_moved_by > 0.0 {
            moved_by.abs().min(opposite_moved_by.abs())
        } else {
            0.0
        })
    };
    let moved_by_x = moved_by([rect.x, rect.right()], [earlier.x, earlier.right()]);
    let moved_by_y = moved_by([rect.y, rect.bottom()], [earlier.y, earlier.bottom()]);
    matches!((moved_by_x, moved_by_y), (Some(x), Some(y)) if x.max(y) >= 1.0)
}

/// Whether a plan of layers reads the same of both opacities: whether what is inside the effect shows, and whether the
/// effect composites it as a group.
fn opacities_plan_layers_alike(opacity: f32, other: f32) -> bool {
    let is_between = |opacity: f32| opacity > 0.0 && opacity < 1.0;
    opacity == other || (is_between(opacity) && is_between(other))
}

/// Whether plans of layers read the same of both nodes.
pub(super) fn effects_plan_layers_alike(node: &EffectNode, other: &EffectNode) -> bool {
    if (node.parent, node.spatial, node.output_clip) != (other.parent, other.spatial, other.output_clip) {
        return false;
    }
    let (EffectNodeData::Effects(effects), EffectNodeData::Effects(other)) = (&node.data, &other.data) else {
        return node.data == other.data;
    };
    let EffectsData {
        opacity,
        blend_mode,
        filter,
        backdrop_filter,
        isolation,
    } = effects;
    opacities_plan_layers_alike(*opacity, other.opacity)
        && *blend_mode == other.blend_mode
        && *filter == other.filter
        && *backdrop_filter == other.backdrop_filter
        && *isolation == other.isolation
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visual_context::ClipPathData;
    use crate::visual_context::test_nodes::{clip, effects, scroll, transform};
    use libgfx_rust::path::Path;
    use libgfx_rust::{
        CornerRadii, FloatMatrix4x4, FloatPoint, IntRect, WindingRule, scale_matrix, translation_matrix,
    };
    use std::sync::Arc;

    struct TreeWithBoxes {
        tree: VisualContextTree,
        scroller: SpatialNodeIndex,
        boxes: [SpatialNodeIndex; 2],
        groups: [EffectNodeIndex; 2],
        clips: [ClipNodeIndex; 2],
    }

    fn clip_of_height(height: f32) -> ClipNodeData {
        clip(FloatRect::new(0.0, 0.0, 100.0, height), ClipMode::Intersect)
    }

    fn tree_with_boxes() -> TreeWithBoxes {
        let mut tree = VisualContextTree::create_identity();
        let scroller = tree.append_spatial(scroll(), VISUAL_VIEWPORT_NODE_INDEX);
        let boxes = [0.0, 100.0].map(|y| {
            tree.append_spatial(
                SpatialData::Transform(transform(translation_matrix(0.0, y, 0.0))),
                scroller,
            )
        });
        let groups = [1.0, 0.5]
            .map(|opacity| tree.append_effect(effects(opacity), EffectNodeIndex::NONE, scroller, ClipNodeIndex::NONE));
        let clips =
            [100.0, 200.0].map(|height| tree.append_clip(clip_of_height(height), ClipNodeIndex::NONE, scroller));
        TreeWithBoxes {
            tree,
            scroller,
            boxes,
            groups,
            clips,
        }
    }

    fn transform_of(tree: &mut VisualContextTree, node: SpatialNodeIndex) -> &mut TransformData {
        let SpatialData::Transform(transform) = &mut tree.spatial_nodes[node.0 as usize].data else {
            unreachable!("the node holds a transform")
        };
        transform
    }

    fn effects_of(tree: &mut VisualContextTree, node: EffectNodeIndex) -> &mut EffectsData {
        let EffectNodeData::Effects(effects) = &mut tree.effect_nodes[node.0 as usize].data else {
            unreachable!("the node holds effects")
        };
        effects
    }

    #[test]
    fn the_nodes_with_other_values_are_those_the_page_changed() {
        let TreeWithBoxes {
            tree: earlier,
            boxes,
            groups,
            clips,
            ..
        } = tree_with_boxes();
        let mut tree = earlier.clone();
        assert_eq!(tree.nodes_with_other_values_than(&earlier), NodesOfTree::default());
        transform_of(&mut tree, boxes[1]).matrix = translation_matrix(0.0, 101.0, 0.0);
        effects_of(&mut tree, groups[0]).opacity = 0.9;
        tree.clip_nodes[clips[1].0 as usize].data = clip_of_height(201.0);
        assert_eq!(
            tree.nodes_with_other_values_than(&earlier),
            NodesOfTree {
                transforms: vec![boxes[1]],
                effects: vec![groups[0]],
                clips: vec![clips[1]],
            }
        );
    }

    #[test]
    fn a_transform_whose_origin_moves_with_its_box_does_not_transform_its_content_otherwise() {
        let bounds = FloatRect::new(10.0, 400.0, 100.0, 50.0);
        let center_of = |rect: FloatRect| FloatPoint {
            x: rect.x + rect.width / 2.0,
            y: rect.y + rect.height / 2.0,
        };
        let transformed_otherwise = |matrix: FloatMatrix4x4, change: &dyn Fn(&mut TransformData)| {
            let mut tree = VisualContextTree::create_identity();
            let of_box = TransformData {
                origin: center_of(bounds),
                bounds,
                ..transform(matrix)
            };
            let node = tree.append_spatial(SpatialData::Transform(of_box), VISUAL_VIEWPORT_NODE_INDEX);
            let earlier = tree.clone();
            change(transform_of(&mut tree, node));
            !tree.nodes_with_other_values_than(&earlier).transforms.is_empty()
        };
        let lay_out_at = |rect: FloatRect| {
            move |transform: &mut TransformData| {
                transform.bounds = rect;
                transform.origin = center_of(rect);
            }
        };
        let scale = scale_matrix(0.5, 0.5, 1.0);
        let translation = translation_matrix(0.0, -25.0, 0.0);
        for moved in [
            FloatRect::new(10.0, 391.0, 100.0, 50.0),
            FloatRect::new(-30.5, 400.0, 100.0, 50.0),
            // The place of a box is rounded before its middle is worked out.
            FloatRect::new(10.0, 391.0, 100.0, 50.1),
        ] {
            assert!(!transformed_otherwise(scale, &lay_out_at(moved)), "{moved:?}");
            assert!(!transformed_otherwise(translation, &lay_out_at(moved)), "{moved:?}");
        }

        let resized = lay_out_at(FloatRect::new(10.0, 400.0, 100.0, 60.0));
        assert!(transformed_otherwise(scale, &resized));
        assert!(transformed_otherwise(scale, &|transform| transform.origin.x += 9.0));
        assert!(transformed_otherwise(scale, &|transform| transform.origin.y += 9.0));
        // A translation moves content alike around every origin.
        assert!(!transformed_otherwise(translation, &resized));

        let moved = lay_out_at(FloatRect::new(10.0, 391.0, 100.0, 50.0));
        assert!(transformed_otherwise(scale, &|transform| {
            moved(transform);
            transform.matrix = scale_matrix(0.6, 0.6, 1.0);
        }));
    }

    #[test]
    fn a_clip_that_moves_with_its_box_does_not_clip_the_same_content_otherwise() {
        let clips_otherwise = |data: ClipNodeData, earlier: ClipNodeData| {
            let tree_of = |data: ClipNodeData| {
                let mut tree = VisualContextTree::create_identity();
                tree.append_clip(data, ClipNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
                tree
            };
            let earlier = tree_of(earlier);
            let mut tree = earlier.clone();
            tree.clip_nodes[0].data = data;
            !tree.nodes_with_other_values_than(&earlier).clips.is_empty()
        };
        let to_rect = |rect: FloatRect| clip(rect, ClipMode::Intersect);
        let earlier = FloatRect::new(10.0, 20.0, 100.0, 50.0);
        assert!(!clips_otherwise(to_rect(earlier), to_rect(earlier)));
        for moved in [
            FloatRect::new(10.0, 26.0, 100.0, 50.0),
            FloatRect::new(10.0, 14.0, 100.0, 51.0),
            FloatRect::new(-30.0, 14.0, 99.0, 51.0),
        ] {
            assert!(!clips_otherwise(to_rect(moved), to_rect(earlier)), "{moved:?}");
        }
        for resized in [
            FloatRect::new(10.0, 20.0, 100.0, 51.0),
            FloatRect::new(11.0, 20.0, 99.0, 50.0),
            FloatRect::new(10.5, 20.5, 99.0, 49.0),
            FloatRect::new(10.0, 26.0, 100.0, 44.0),
            FloatRect::new(10.0, 26.0, 80.0, 50.0),
        ] {
            assert!(clips_otherwise(to_rect(resized), to_rect(earlier)), "{resized:?}");
        }
        let rounded = ClipNodeData::Rect(ClipData {
            rect: FloatRect::new(10.0, 26.0, 100.0, 50.0),
            corner_radii: CornerRadii::uniform(8),
            mode: ClipMode::Intersect,
        });
        assert!(clips_otherwise(rounded, to_rect(earlier)));
        let cut_out = |rect: FloatRect| clip(rect, ClipMode::Difference);
        assert!(!clips_otherwise(
            cut_out(FloatRect::new(10.0, 20.0, 80.0, 50.0)),
            cut_out(earlier)
        ));

        // What a page clips to a shape can stay where it is while the shape moves over it.
        let to_triangle_at = |x: f32| {
            let mut path = Path::new();
            path.move_to(FloatPoint { x, y: 0.0 });
            path.line_to(FloatPoint { x: x + 40.0, y: 0.0 });
            path.line_to(FloatPoint { x, y: 40.0 });
            path.close();
            ClipNodeData::Path(ClipPathData {
                path: Arc::new(path),
                bounding_rect: IntRect::new(x as i32, 0, 40, 40),
                fill_rule: WindingRule::Nonzero,
            })
        };
        assert!(clips_otherwise(to_triangle_at(60.0), to_triangle_at(50.0)));
        assert!(!clips_otherwise(to_triangle_at(50.0), to_triangle_at(50.0)));
    }

    #[test]
    fn nodes_alone_differ_only_where_a_plan_reads_the_same_of_all_the_rest() {
        let TreeWithBoxes {
            tree: earlier,
            scroller,
            boxes,
            groups,
            clips,
        } = tree_with_boxes();
        let differing_after = |change: &dyn Fn(&mut VisualContextTree)| {
            let mut tree = earlier.clone();
            change(&mut tree);
            tree.nodes_that_alone_differ_from(&earlier)
        };
        let transforms_alone = |transforms: Vec<SpatialNodeIndex>| {
            Some(NodesOfTree {
                transforms,
                ..Default::default()
            })
        };
        assert_eq!(differing_after(&|_| ()), transforms_alone(vec![]));
        assert_eq!(
            differing_after(&|tree| {
                transform_of(tree, boxes[0]).matrix = translation_matrix(0.0, 1.0, 0.0);
                transform_of(tree, boxes[1]).origin = FloatPoint { x: 5.0, y: 5.0 };
                effects_of(tree, groups[1]).opacity = 0.25;
                tree.clip_nodes[clips[1].0 as usize].data = clip_of_height(201.0);
            }),
            Some(NodesOfTree {
                transforms: boxes.to_vec(),
                effects: vec![groups[1]],
                clips: vec![clips[1]],
            })
        );
        // A plan takes all of what a page clips anew to be clipped otherwise, though it moves with its box.
        assert_eq!(
            differing_after(&|tree| {
                tree.clip_nodes[clips[0].0 as usize].data =
                    clip(FloatRect::new(0.0, 50.0, 100.0, 100.0), ClipMode::Intersect);
            }),
            Some(NodesOfTree {
                clips: vec![clips[0]],
                ..Default::default()
            })
        );
        // No plan reads the zoom, which frames show plans through.
        assert_eq!(
            differing_after(&|tree| {
                transform_of(tree, VISUAL_VIEWPORT_NODE_INDEX).matrix = libgfx_rust::scale_matrix(2.0, 2.0, 1.0);
            }),
            transforms_alone(vec![])
        );

        let clip_node_of_height = |height: f32| ClipNode::new(clip_of_height(height), ClipNodeIndex::NONE, scroller);
        let changes_plans_read: [&dyn Fn(&mut VisualContextTree); 10] = [
            &|tree| tree.clip_nodes[clips[0].0 as usize] = clip_node_of_height(0.0),
            &|tree| tree.clip_nodes[clips[0].0 as usize].spatial = boxes[0],
            &|tree| tree.clip_nodes[clips[1].0 as usize].parent = clips[0],
            &|tree| effects_of(tree, groups[1]).opacity = 1.0,
            &|tree| effects_of(tree, groups[1]).isolation = true,
            &|tree| tree.effect_nodes[groups[1].0 as usize].spatial = boxes[0],
            &|tree| transform_of(tree, boxes[0]).flattens_inherited_transform = true,
            &|tree| tree.spatial_nodes[boxes[0].0 as usize].parent = VISUAL_VIEWPORT_NODE_INDEX,
            &|tree| tree.spatial_nodes[boxes[0].0 as usize].data = scroll(),
            &|tree| {
                tree.append_spatial(scroll(), scroller);
            },
        ];
        for (index, change) in changes_plans_read.into_iter().enumerate() {
            assert_eq!(differing_after(change), None, "change {index}");
        }
    }

    #[test]
    fn leeway_around_clips_takes_the_bounds_of_those_that_cut_something_farther_out() {
        let mut tree = VisualContextTree::create_identity();
        let mut append = |data: ClipNodeData| tree.append_clip(data, ClipNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
        let rounded = ClipData {
            rect: FloatRect::new(10.0, 20.5, 100.0, 50.0),
            corner_radii: CornerRadii::uniform(8),
            mode: ClipMode::Intersect,
        };
        let of_rounded_rect = append(ClipNodeData::Rect(rounded));
        let mut triangle = Path::new();
        triangle.move_to(FloatPoint { x: 0.5, y: 0.0 });
        triangle.line_to(FloatPoint { x: 40.5, y: 0.0 });
        triangle.line_to(FloatPoint { x: 0.5, y: 40.0 });
        triangle.close();
        let to_triangle = ClipPathData {
            path: Arc::new(triangle),
            bounding_rect: IntRect::new(0, 0, 41, 40),
            fill_rule: WindingRule::EvenOdd,
        };
        let of_triangle = append(ClipNodeData::Path(to_triangle));
        let of_no_leeway = [
            clip(FloatRect::new(10.0, 20.0, 100.0, 50.0), ClipMode::Difference),
            clip_of_height(0.0),
        ]
        .map(&mut append);
        let not_named = append(clip_of_height(100.0));

        let clips = [of_rounded_rect, of_triangle].into_iter().chain(of_no_leeway);
        let with_leeway = tree.with_leeway_around_clips(clips, 7).expect("two clips have leeway");
        let data_of = |tree: &VisualContextTree, clip: ClipNodeIndex| tree.clip_nodes[clip.0 as usize].data.clone();
        assert!(
            data_of(&with_leeway, of_rounded_rect)
                == ClipNodeData::Rect(ClipData {
                    rect: FloatRect::new(3.0, 13.5, 114.0, 64.0),
                    ..rounded
                })
        );
        let ClipNodeData::Path(with_leeway_around_triangle) = data_of(&with_leeway, of_triangle) else {
            unreachable!("a clip to a path stays one")
        };
        let around_triangle = IntRect::new(-7, -7, 55, 54);
        assert_eq!(with_leeway_around_triangle.bounding_rect, around_triangle);
        assert_eq!(with_leeway_around_triangle.fill_rule, WindingRule::EvenOdd);
        assert!(
            with_leeway_around_triangle
                .path
                .surely_covers_rect(around_triangle.to_float(), WindingRule::EvenOdd)
        );
        for clip in of_no_leeway.into_iter().chain([not_named]) {
            assert!(data_of(&with_leeway, clip) == data_of(&tree, clip), "clip {}", clip.0);
        }

        assert!(tree.with_leeway_around_clips(of_no_leeway.into_iter(), 7).is_none());
        assert!(tree.with_leeway_around_clips(std::iter::empty(), 7).is_none());
    }

    #[test]
    fn a_pinch_zoom_is_no_change_of_a_transform_of_the_page() {
        let earlier = tree_with_boxes().tree;
        let mut tree = earlier.clone();
        transform_of(&mut tree, VISUAL_VIEWPORT_NODE_INDEX).matrix = libgfx_rust::scale_matrix(2.0, 2.0, 1.0);
        assert_eq!(tree.nodes_with_other_values_than(&earlier), NodesOfTree::default());
        assert!(!tree.is_css_transform(VISUAL_VIEWPORT_NODE_INDEX));
    }

    #[test]
    fn only_transforms_of_the_page_and_groups_of_effects_are_nodes_the_page_can_keep_changing() {
        let TreeWithBoxes {
            tree,
            scroller,
            boxes,
            groups,
            ..
        } = tree_with_boxes();
        assert!(tree.is_css_transform(boxes[0]));
        assert!(!tree.is_css_transform(scroller));
        assert!(!tree.is_css_transform(SpatialNodeIndex(tree.spatial_nodes.len() as u32)));
        assert!(tree.is_effects_node(groups[0]));
        assert!(!tree.is_effects_node(EffectNodeIndex::NONE));
        assert!(tree.is_effects_node_without_effect(groups[0]));
        assert!(!tree.is_effects_node_without_effect(groups[1]));
    }

    #[test]
    fn a_node_of_a_tree_of_another_structure_is_told_by_its_index_and_its_parent() {
        let TreeWithBoxes {
            tree: earlier,
            scroller,
            boxes,
            groups,
            clips,
        } = tree_with_boxes();
        let mut tree = earlier.clone();
        let box_in_box = tree.append_spatial(
            SpatialData::Transform(transform(translation_matrix(1.0, 0.0, 0.0))),
            boxes[0],
        );
        let group_in_group = tree.append_effect(effects(0.5), groups[0], scroller, ClipNodeIndex::NONE);
        let clip_in_clip = tree.append_clip(clip_of_height(50.0), clips[0], scroller);
        tree.clip_nodes[clips[1].0 as usize].spatial = boxes[0];
        tree.spatial_nodes[boxes[1].0 as usize].parent = boxes[0];
        assert!(tree.has_transform_of_earlier_tree_at(&earlier, boxes[0]));
        assert!(!tree.has_transform_of_earlier_tree_at(&earlier, boxes[1]));
        assert!(!tree.has_transform_of_earlier_tree_at(&earlier, box_in_box));
        assert!(!earlier.has_transform_of_earlier_tree_at(&tree, box_in_box));
        assert!(tree.has_effects_of_earlier_tree_at(&earlier, groups[1]));
        assert!(!tree.has_effects_of_earlier_tree_at(&earlier, group_in_group));
        assert!(tree.has_clip_of_earlier_tree_at(&earlier, clips[0]));
        assert!(!tree.has_clip_of_earlier_tree_at(&earlier, clips[1]));
        assert!(!tree.has_clip_of_earlier_tree_at(&earlier, clip_in_clip));
        assert!(!earlier.has_clip_of_earlier_tree_at(&tree, clip_in_clip));
        let mut without_clip = earlier.clone();
        without_clip.clip_nodes[clips[0].0 as usize].data = ClipNodeData::Dead;
        assert!(!without_clip.has_clip_of_earlier_tree_at(&earlier, clips[0]));
        assert!(!without_clip.has_clip_of_earlier_tree_at(&without_clip, clips[0]));
    }

    #[test]
    fn plans_of_layers_read_only_whether_an_opacity_hides_or_groups_its_content() {
        assert!(opacities_plan_layers_alike(0.25, 0.75));
        assert!(opacities_plan_layers_alike(0.0, 0.0));
        assert!(opacities_plan_layers_alike(1.0, 1.0));
        assert!(!opacities_plan_layers_alike(0.0, 0.25));
        assert!(!opacities_plan_layers_alike(0.75, 1.0));
        assert!(!opacities_plan_layers_alike(0.0, 1.0));

        let TreeWithBoxes {
            tree,
            boxes,
            groups,
            clips,
            ..
        } = tree_with_boxes();
        let mut faded = tree.clone();
        effects_of(&mut faded, groups[1]).opacity = 0.25;
        assert!(tree.plans_layers_alike_as(&faded));
        let mut grouped = tree.clone();
        effects_of(&mut grouped, groups[0]).opacity = 0.25;
        assert!(!tree.plans_layers_alike_as(&grouped));
        let mut moved = tree.clone();
        transform_of(&mut moved, boxes[0]).matrix = translation_matrix(0.0, 1.0, 0.0);
        assert!(!tree.plans_layers_alike_as(&moved));
        let mut clipped_otherwise = tree.clone();
        clipped_otherwise.clip_nodes[clips[0].0 as usize].data = clip_of_height(101.0);
        assert!(!tree.plans_layers_alike_as(&clipped_otherwise));
    }
}
