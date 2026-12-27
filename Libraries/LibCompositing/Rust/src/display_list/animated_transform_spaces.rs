/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The raster spaces at spatial nodes whose transform the compositor animates or the page changes: which nodes get one,
//! how their content is rastered, and where that content can show around the node wherever an animation takes it.

use crate::display_list::commands::{EffectNodeIndex, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX};
use crate::display_list::effect_geometry::effect_filters_page_within_mirrored_edge;
use crate::display_list::placement::{EXTENT_LIMIT_IN_DEVICE_PIXELS, ValuesFoldedDownSpatialChains};
use crate::display_list::plane_spaces::raster_scale_in_steps;
use crate::host::{FfiVisualAnimationTargetKind, FfiVisualAnimationTransformOperationKind};
use crate::visual_animation::{
    MAXIMUM_TRANSFORM_OPERATION_VALUE_COUNT, VisualAnimation, VisualAnimationTransformOperation, VisualAnimationValue,
    interpolate_f32,
};
use crate::visual_context::{EffectNodeData, SpatialData, TransformData, TransformDataRole, VisualContextTree};
use libgfx_rust::{FloatMatrix4x4, FloatPoint, FloatRect, IntRect, scale_matrix};
use std::collections::HashMap;

pub const MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT: usize = 32;
const LARGEST_RASTER_SCALE_PAST_PARENT_SCALE: f32 = 4.0;
pub(crate) const SMALLEST_RASTER_SCALE: f32 = 1.0 / 64.0;
const RASTER_SCALE_STEPS_PER_UNIT: f32 = 64.0;
// A step of the scales in steps. Content that its transforms keep in the plane shows about as many pixels of a raster at
// the scale they show it at as the frame has, however large that is.
const LARGEST_RASTER_SCALE_OF_TRANSFORM_THE_PAGE_CHANGES: f32 = 64.0;

/// How far the page can move a box that it keeps moving from where a plan of layers was made for it while the plan still
/// holds, in device pixels along either axis, and how far it can take an edge of a clip that it keeps changing outwards.
/// A plan takes such a box to show anywhere within as far, and such a clip to cut nothing within as far around it, so
/// that a page that changes one with each step of a scroll needs a plan only every so many of them. The farther it is,
/// the more of what is painted after the box is rastered apart from what is painted before it.
pub const LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS: i32 = 256;

/// How content under a transform is rastered in a space of its own: in the coordinates of the node of the transform
/// times `scale`, moved by `translation`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterOfTransform {
    pub scale: f32,
    pub translation: FloatPoint,
}

impl RasterOfTransform {
    pub(crate) fn at_scale(scale: f32) -> Self {
        Self {
            scale,
            translation: FloatPoint::default(),
        }
    }
}

fn transform_animations_of(tree: &VisualContextTree) -> impl Iterator<Item = &VisualAnimation> {
    tree.visual_animations()
        .iter()
        .filter(|animation| animation.target_kind == FfiVisualAnimationTargetKind::Transform)
}

/// The nodes whose transform the compositor animates that `is_root` takes.
pub(crate) fn roots_of_transform_animations(
    tree: &VisualContextTree,
    is_root: impl Fn(SpatialNodeIndex) -> bool,
) -> impl Iterator<Item = SpatialNodeIndex> {
    transform_animations_of(tree)
        .flat_map(|animation| animation.node_indices.iter().map(|&index| SpatialNodeIndex(index)))
        .filter(move |&node| is_root(node))
}

/// Per spatial node, whether it is or is under a node whose transform the compositor animates that `is_root` takes, or
/// empty where it takes none.
pub(crate) fn spatial_nodes_under_transform_animations(
    tree: &VisualContextTree,
    is_root: impl Fn(SpatialNodeIndex) -> bool,
) -> Vec<bool> {
    let roots: Vec<SpatialNodeIndex> = roots_of_transform_animations(tree, is_root).collect();
    if roots.is_empty() {
        return Vec::new();
    }
    tree.spatial_nodes_in_subtrees_of(&roots)
}

fn matrix_of_operations(operations: &[VisualAnimationTransformOperation]) -> FloatMatrix4x4 {
    operations.iter().fold(FloatMatrix4x4::identity(), |matrix, operation| {
        matrix.multiplied(operation.to_matrix())
    })
}

fn transform_keyframe_matrices(animation: &VisualAnimation) -> impl Iterator<Item = FloatMatrix4x4> + '_ {
    animation.keyframes.iter().filter_map(|keyframe| match &keyframe.value {
        VisualAnimationValue::Transform(operations) => Some(matrix_of_operations(operations)),
        _ => None,
    })
}

/// Whether every sample of a transform animation keeps what it transforms in the plane, so that its samples are 2D
/// affine. A sample interpolates the values of each operation of two keyframes, so each operation has to stay in the
/// plane at every keyframe, and a rotation out of the plane has to keep its angle, as one between two angles that stay
/// in the plane can leave it.
pub fn transform_animation_stays_in_plane(animation: &VisualAnimation) -> bool {
    transform_operations_of_keyframes(animation)
        .is_some_and(|operations_of_keyframes| transform_operations_stay_in_plane(&operations_of_keyframes))
}

// None for an animation with a keyframe that holds no transform.
fn transform_operations_of_keyframes(animation: &VisualAnimation) -> Option<Vec<&[VisualAnimationTransformOperation]>> {
    animation
        .keyframes
        .iter()
        .map(|keyframe| match &keyframe.value {
            VisualAnimationValue::Transform(operations) => Some(operations.as_slice()),
            _ => None,
        })
        .collect()
}

fn transform_operations_stay_in_plane(operations_of_keyframes: &[&[VisualAnimationTransformOperation]]) -> bool {
    use FfiVisualAnimationTransformOperationKind as Kind;
    let each_operation_stays_in_plane = operations_of_keyframes
        .iter()
        .flat_map(|operations| operations.iter())
        .all(|operation| operation.to_matrix().is_2d_affine());
    let each_rotation_out_of_plane_keeps_its_angle = operations_of_keyframes.windows(2).all(|pair| {
        pair[0]
            .iter()
            .zip(pair[1])
            .all(|(from, to)| !matches!(from.kind, Kind::RotateX | Kind::RotateY) || from.values() == to.values())
    });
    each_operation_stays_in_plane && each_rotation_out_of_plane_keeps_its_angle
}

/// The largest factor a 2D affine matrix scales lengths along either axis by.
fn largest_axis_scale(matrix: FloatMatrix4x4) -> f32 {
    let affine = matrix.extract_2d_affine();
    let x_axis_scale = (affine.a() * affine.a() + affine.b() * affine.b()).sqrt();
    let y_axis_scale = (affine.c() * affine.c() + affine.d() * affine.d()).sqrt();
    x_axis_scale.max(y_axis_scale)
}

/// Per spatial node of the tree, how many times at most the transforms from the node's space to the viewport scale
/// lengths along either axis at the keyframes of the transform animations that the compositor runs above it, as
/// `raster_scale_of` takes them, or none for a node under no such animation. Empty for a tree without transform
/// animations. `to_viewport_matrix` gives a node's matrix as the tree has it now. Each transform below the topmost
/// animation multiplies the bound by the most it scales, so the bound is infinite where one of them or an animation
/// leaves the plane.
pub fn largest_scales_under_transform_animations(
    tree: &VisualContextTree,
    to_viewport_matrix: impl Fn(SpatialNodeIndex) -> FloatMatrix4x4,
) -> Vec<Option<f32>> {
    let mut largest_scale_of_samples_at_node: Vec<Option<f32>> = Vec::new();
    for animation in transform_animations_of(tree) {
        let largest_scale = if transform_animation_stays_in_plane(animation) {
            transform_keyframe_matrices(animation)
                .map(largest_axis_scale)
                .fold(0.0f32, f32::max)
        } else {
            f32::INFINITY
        };
        for &node_index in &animation.node_indices {
            let Some(node) = tree.spatial_nodes.get(node_index as usize) else {
                continue;
            };
            if !matches!(node.data, SpatialData::Transform(_)) {
                continue;
            }
            if largest_scale_of_samples_at_node.is_empty() {
                largest_scale_of_samples_at_node = vec![None; tree.spatial_nodes.len()];
            }
            let slot = &mut largest_scale_of_samples_at_node[node_index as usize];
            *slot = Some(slot.map_or(largest_scale, |other| other.max(largest_scale)));
        }
    }
    if largest_scale_of_samples_at_node.is_empty() {
        return largest_scale_of_samples_at_node;
    }
    let mut largest_scales: Vec<Option<f32>> = vec![None; tree.spatial_nodes.len()];
    for index in tree.spatial_dependency_order() {
        if index == VISUAL_VIEWPORT_NODE_INDEX.0 {
            continue;
        }
        let node = SpatialNodeIndex(index);
        let parent = tree.spatial_nodes[index as usize].parent;
        let largest_scale_above = largest_scales[parent.0 as usize];
        largest_scales[index as usize] = match (largest_scale_of_samples_at_node[index as usize], largest_scale_above) {
            (Some(largest_scale_of_samples), Some(largest_scale_above)) => {
                Some(largest_scale_above * largest_scale_of_samples)
            }
            (Some(largest_scale_of_samples), None) => {
                let matrix_above = to_viewport_matrix(parent).flattened();
                Some(if matrix_above.is_2d_affine() {
                    largest_axis_scale(matrix_above) * largest_scale_of_samples
                } else {
                    f32::INFINITY
                })
            }
            (None, Some(largest_scale_above)) => {
                let local_matrix = tree.local_transform(node, &[]).matrix;
                Some(if local_matrix.is_2d_affine() {
                    largest_scale_above * largest_axis_scale(local_matrix)
                } else {
                    f32::INFINITY
                })
            }
            (None, None) => None,
        };
    }
    largest_scales
}

// `matrix_to_top` with the transforms of the nodes below `top`, or of all nodes where that is none, down to `node`.
fn matrix_down_to_node_space(
    tree: &VisualContextTree,
    top: Option<SpatialNodeIndex>,
    matrix_to_top: FloatMatrix4x4,
    node: SpatialNodeIndex,
) -> FloatMatrix4x4 {
    let mut chain = Vec::new();
    let mut index = node;
    while Some(index) != top {
        chain.push(index);
        if index == VISUAL_VIEWPORT_NODE_INDEX {
            break;
        }
        index = tree.spatial_nodes[index.0 as usize].parent;
    }
    chain.iter().rev().fold(matrix_to_top, |matrix, &index| {
        tree.local_transform(index, &[]).applied_to(matrix)
    })
}

pub(crate) fn matrix_from_root_to_node_space(tree: &VisualContextTree, node: SpatialNodeIndex) -> FloatMatrix4x4 {
    matrix_down_to_node_space(tree, None, FloatMatrix4x4::identity(), node)
}

// The largest factor the transforms from the root down to `anchor` scale lengths by, or none where that is not finite.
// An animation of the anchor counts at the largest scale any of its keyframes reach, up to a few times that of what is
// around the anchor.
fn largest_scale_under(tree: &VisualContextTree, anchor: SpatialNodeIndex) -> Option<f32> {
    let mut keyframe_matrices = transform_animations_of(tree)
        .filter(|animation| animation.node_indices.contains(&anchor.0))
        .flat_map(transform_keyframe_matrices)
        .peekable();
    let scale = if keyframe_matrices.peek().is_none() {
        largest_axis_scale(matrix_from_root_to_node_space(tree, anchor))
    } else {
        let parent_scale = largest_axis_scale(matrix_from_root_to_node_space(
            tree,
            tree.spatial_nodes[anchor.0 as usize].parent,
        ));
        let largest_keyframe_scale = keyframe_matrices.map(largest_axis_scale).fold(0.0f32, f32::max);
        let scale_at_largest_keyframe = parent_scale * largest_keyframe_scale;
        if scale_at_largest_keyframe.is_nan() {
            return None;
        }
        scale_at_largest_keyframe.min(parent_scale * LARGEST_RASTER_SCALE_PAST_PARENT_SCALE)
    };
    scale.is_finite().then_some(scale)
}

/// The scale content under `anchor` is rastered at: as far as its parent scales it times the largest scale any of its
/// keyframes reach, so that the content stays as sharp as a direct raster at the largest, rounded so that samples
/// of one animation share it. An anchor without keyframes is rastered as a transform that the page changes is.
pub(crate) fn raster_scale_of(tree: &VisualContextTree, anchor: SpatialNodeIndex) -> f32 {
    if anchors_space_of_transform_the_page_changes(tree, anchor) {
        return raster_of_transform_the_page_changes(tree, anchor, None).scale;
    }
    let Some(scale) = largest_scale_under(tree, anchor) else {
        return 1.0;
    };
    ((scale * RASTER_SCALE_STEPS_PER_UNIT).round() / RASTER_SCALE_STEPS_PER_UNIT).max(SMALLEST_RASTER_SCALE)
}

/// Whether `anchor` gets its raster space as a transform that only the page changes, as the page says that it will or
/// has kept doing, rather than as one that the compositor animates.
pub(crate) fn anchors_space_of_transform_the_page_changes(tree: &VisualContextTree, anchor: SpatialNodeIndex) -> bool {
    matches!(
        &tree.spatial_nodes[anchor.0 as usize].data,
        SpatialData::Transform(transform) if transform.role.is_css_transform()
    ) && roots_of_transform_animations(tree, |node| node == anchor)
        .next()
        .is_none()
}

/// How content under `anchor` is rastered where the page changes its transform, or one around it: at the scale the tree
/// shows it at now, or at most where the compositor animates it, in steps of a half octave, or as in `earlier`, the
/// raster it had before, while the scale of that suits it, so that a page that changes the transform from frame to
/// frame does not have the content rastered again at each of them. A transform that scales the content to nothing has
/// it rastered at the smallest step.
pub(crate) fn raster_of_transform_the_page_changes(
    tree: &VisualContextTree,
    anchor: SpatialNodeIndex,
    earlier: Option<RasterOfTransform>,
) -> RasterOfTransform {
    let earlier_scale = earlier.map(|earlier| earlier.scale);
    let raster_scale = largest_scale_under(tree, anchor).map_or_else(
        || earlier_scale.unwrap_or(1.0),
        |scale| raster_scale_in_steps(scale, LARGEST_RASTER_SCALE_OF_TRANSFORM_THE_PAGE_CHANGES, earlier_scale),
    );
    earlier
        .filter(|earlier| earlier.scale == raster_scale)
        .unwrap_or_else(|| RasterOfTransform::at_scale(raster_scale))
}

/// The raster of the content under `anchor` that a frame moves by whole pixels alone to show the content as the tree
/// has it now, just as a raster of the page around it holds it there. None where the tree does more to the content than
/// to move it and scale it alike along both axes.
pub(crate) fn raster_shown_pixel_for_pixel(
    tree: &VisualContextTree,
    anchor: SpatialNodeIndex,
) -> Option<RasterOfTransform> {
    let matrix = matrix_from_root_to_node_space(tree, anchor);
    if !matrix.is_2d_affine() {
        return None;
    }
    let matrix = matrix.extract_2d_affine();
    let scale = matrix.a();
    let scales_alike_along_both_axes = matrix.d() == scale && matrix.b() == 0.0 && matrix.c() == 0.0;
    if !scales_alike_along_both_axes
        || !(SMALLEST_RASTER_SCALE..=LARGEST_RASTER_SCALE_OF_TRANSFORM_THE_PAGE_CHANGES).contains(&scale)
        || !matrix.e().is_finite()
        || !matrix.f().is_finite()
    {
        return None;
    }
    let past_whole_pixel = |translation: f32| translation - translation.floor();
    Some(RasterOfTransform {
        scale,
        translation: FloatPoint {
            x: past_whole_pixel(matrix.e()),
            y: past_whole_pixel(matrix.f()),
        },
    })
}

/// The raster space of a transform: the node the transform is of, and how what is under it is rastered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpaceOfTransform {
    pub anchor: SpatialNodeIndex,
    pub raster: RasterOfTransform,
}

impl SpaceOfTransform {
    // What takes content under the anchor to the raster of the space `around` it, or to device pixels where that is
    // none, but for the translation of that raster, which is the same under every tree.
    fn matrix_of_content_in(self, around: Option<SpaceOfTransform>, tree: &VisualContextTree) -> FloatMatrix4x4 {
        let Some(around) = around else {
            return matrix_from_root_to_node_space(tree, self.anchor);
        };
        let scale = around.raster.scale;
        matrix_down_to_node_space(tree, Some(around.anchor), scale_matrix(scale, scale, 1.0), self.anchor)
    }

    /// Whether the raster suits `tree` still, where the page changed the transform or one around it: a plan for `tree`
    /// that comes after the one that chose the raster keeps it.
    pub(crate) fn raster_suits(self, tree: &VisualContextTree) -> bool {
        raster_of_transform_the_page_changes(tree, self.anchor, Some(self.raster)) == self.raster
    }
}

/// How far the page moves what the raster of `space` holds within `rect_in_raster` from where `earlier` shows it to
/// where `tree` does, along either axis, in the pixels of the raster of the space `around` it, or in device pixels
/// where that is none. The trees differ above the space in nothing but transforms the page changes. None where one of
/// them takes the content out of the plane.
pub(crate) fn distance_page_moves_content(
    earlier: &VisualContextTree,
    tree: &VisualContextTree,
    space: SpaceOfTransform,
    around: Option<SpaceOfTransform>,
    rect_in_raster: FloatRect,
) -> Option<f32> {
    let raster = space.raster;
    let (matrix_before, matrix) = (
        space.matrix_of_content_in(around, earlier),
        space.matrix_of_content_in(around, tree),
    );
    if !matrix_before.is_2d_affine() || !matrix.is_2d_affine() {
        return None;
    }
    let (before, now) = (matrix_before.extract_2d_affine(), matrix.extract_2d_affine());
    let only_translates = [
        (before.a(), now.a()),
        (before.b(), now.b()),
        (before.c(), now.c()),
        (before.d(), now.d()),
    ]
    .iter()
    .all(|(before, now)| before == now);
    // How far a filter that an animation gives an effect reads is worked out for the scale that the plan was made at.
    if !only_translates && tree.has_visual_animations() {
        return None;
    }
    let raster_to_anchor = |x: f32, y: f32| FloatPoint {
        x: (x - raster.translation.x) / raster.scale,
        y: (y - raster.translation.y) / raster.scale,
    };
    // Both transforms are affine, so what lies between the corners moves no farther than one of them does.
    let distance = [
        (rect_in_raster.x, rect_in_raster.y),
        (rect_in_raster.right(), rect_in_raster.y),
        (rect_in_raster.x, rect_in_raster.bottom()),
        (rect_in_raster.right(), rect_in_raster.bottom()),
    ]
    .iter()
    .map(|&(x, y)| {
        let corner = if only_translates {
            FloatPoint::default()
        } else {
            raster_to_anchor(x, y)
        };
        let (before, now) = (before.map_point(corner), now.map_point(corner));
        (now.x - before.x).abs().max((now.y - before.y).abs())
    })
    .fold(0.0f32, |farthest, distance| {
        if farthest.is_nan() || distance.is_nan() {
            f32::NAN
        } else {
            farthest.max(distance)
        }
    });
    distance.is_finite().then_some(distance)
}

fn effect_reads_what_is_below_it(data: &EffectNodeData) -> bool {
    match data {
        EffectNodeData::Effects(effects) => {
            effects.backdrop_filter.is_some()
                || effects.blend_mode != libgfx_rust::CompositingAndBlendingOperator::Normal
        }
        EffectNodeData::Mask(mask) => mask.masks_backdrop,
        _ => false,
    }
}

/// Why the transform of a node gets a raster space of its own, from the reason that takes one last to the one that takes
/// one first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum WhyTransformMoves {
    /// The page says that the transform will change, as `will-change` or an animation of it does.
    PageSaysItWillChange,
    PageKeepsChangingIt,
    CompositorAnimatesIt,
}

fn hint_of_page_that_transform_will_change(data: &SpatialData) -> Option<WhyTransformMoves> {
    matches!(data, SpatialData::Transform(transform)
        if transform.role == TransformDataRole::CssTransformThatWillChange)
    .then_some(WhyTransformMoves::PageSaysItWillChange)
}

/// Whether the transform keeps what it transforms in the plane, so that a raster of that content can be moved for a
/// change of the transform.
fn transform_stays_in_plane(data: &SpatialData) -> bool {
    matches!(data, SpatialData::Transform(transform) if transform.matrix.is_2d_affine())
}

/// Whether the transform of `node` keeps what it transforms in the plane, at every sample where the compositor animates
/// it.
pub(super) fn transform_of_node_stays_in_plane(tree: &VisualContextTree, node: SpatialNodeIndex) -> bool {
    let mut animations = transform_animations_of(tree)
        .filter(|animation| animation.node_indices.contains(&node.0))
        .peekable();
    if animations.peek().is_none() {
        return transform_stays_in_plane(&tree.spatial_nodes[node.0 as usize].data);
    }
    animations.all(transform_animation_stays_in_plane)
}

/// The spatial nodes whose transform the compositor animates or the page changes that get raster spaces of their own,
/// as the tree and `transforms_the_page_keeps_changing` decide, in tree order up to as many as get one: first the
/// outermost of the nodes the compositor animates whose animations stay in the plane, then the nodes whose transform
/// the page keeps changing that are under none the compositor animates, and last the outermost of the nodes whose
/// transform the page says will change, where the transform stays in the plane. A node that the page keeps moving can
/// be inside another, as a card that moves in a stage that moves too, and around one that the compositor animates, and
/// comes before those inside it. None of the last is under a node that takes a space before it or holds one, so that a
/// hint never takes a space from what does move. Each is under 2D affine transforms and holds no part of a 3D sorting
/// context, and no effect that reads the root group but for those that filter the page as the frame draws it.
pub fn animated_transform_anchors(
    tree: &VisualContextTree,
    transforms_the_page_keeps_changing: &[SpatialNodeIndex],
) -> Vec<SpatialNodeIndex> {
    let mut why_by_spatial_index: Vec<Option<WhyTransformMoves>> = tree
        .spatial_nodes
        .iter()
        .map(|node| hint_of_page_that_transform_will_change(&node.data))
        .collect();
    let mut stays_in_plane_by_spatial_index: Vec<bool> = tree
        .spatial_nodes
        .iter()
        .map(|node| transform_stays_in_plane(&node.data))
        .collect();
    for &node in transforms_the_page_keeps_changing {
        if tree.is_css_transform(node) && stays_in_plane_by_spatial_index[node.0 as usize] {
            why_by_spatial_index[node.0 as usize] = Some(WhyTransformMoves::PageKeepsChangingIt);
        }
    }
    for animation in transform_animations_of(tree) {
        let stays_in_plane = transform_animation_stays_in_plane(animation);
        for &node_index in &animation.node_indices {
            let Some(why) = why_by_spatial_index.get_mut(node_index as usize) else {
                continue;
            };
            let is_first_animation_of_node =
                why.replace(WhyTransformMoves::CompositorAnimatesIt) != Some(WhyTransformMoves::CompositorAnimatesIt);
            let stays_in_plane_so_far = &mut stays_in_plane_by_spatial_index[node_index as usize];
            *stays_in_plane_so_far = stays_in_plane && (is_first_animation_of_node || *stays_in_plane_so_far);
        }
    }
    if why_by_spatial_index.iter().all(Option::is_none) {
        return Vec::new();
    }
    let mut matrices_from_root_to_node_spaces = ValuesFoldedDownSpatialChains::<FloatMatrix4x4>::new();
    let matrix_from_root_to_viewport_node_space = tree
        .local_transform(VISUAL_VIEWPORT_NODE_INDEX, &[])
        .applied_to(FloatMatrix4x4::identity());
    let mut subtrees_that_keep_nodes_from_anchoring_spaces = None;
    let mut may_anchor_space = |index: usize, parent: SpatialNodeIndex| {
        let is_under_2d_affine_transforms = matrices_from_root_to_node_spaces
            .value_of(
                tree,
                parent,
                matrix_from_root_to_viewport_node_space,
                |node, matrix_from_root_to_parent_space| {
                    tree.local_transform(node, &[])
                        .applied_to(matrix_from_root_to_parent_space)
                },
            )
            .is_some_and(|matrix| matrix.is_2d_affine());
        if !is_under_2d_affine_transforms {
            return false;
        }
        let subtrees = subtrees_that_keep_nodes_from_anchoring_spaces
            .get_or_insert_with(|| SubtreesThatKeepNodesFromAnchoringSpaces::of(tree));
        !subtrees.touch_sorting_context_by_spatial_index[index]
            && !subtrees.hold_effect_reading_root_group_by_spatial_index[index]
    };
    let mut holds_node_that_takes_space_before = vec![false; tree.spatial_nodes.len()];
    let mut anchors: Vec<SpatialNodeIndex> = Vec::new();
    for why in [
        WhyTransformMoves::CompositorAnimatesIt,
        WhyTransformMoves::PageKeepsChangingIt,
        WhyTransformMoves::PageSaysItWillChange,
    ] {
        let nodes_that_move: Vec<SpatialNodeIndex> = (0u32..)
            .map(SpatialNodeIndex)
            .zip(&why_by_spatial_index)
            .filter(|(_, why_of_node)| **why_of_node == Some(why))
            .map(|(node, _)| node)
            .collect();
        // Only what the page moves is shown wherever it is now, so that how sharp what is inside it has to be is known.
        let why_node_around_keeps_node_from_space = match why {
            WhyTransformMoves::PageKeepsChangingIt => WhyTransformMoves::CompositorAnimatesIt,
            why => why,
        };
        let anchor_count_before = anchors.len();
        let mut chain_below_viewport_holds_such_a_node = ValuesFoldedDownSpatialChains::<bool>::new();
        for &node in &nodes_that_move {
            if anchors.len() == MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT {
                break;
            }
            let (index, parent) = (node.0 as usize, tree.spatial_nodes[node.0 as usize].parent);
            if !matches!(tree.spatial_nodes[index].data, SpatialData::Transform(_))
                || !stays_in_plane_by_spatial_index[index]
                || (why == WhyTransformMoves::PageSaysItWillChange && holds_node_that_takes_space_before[index])
            {
                continue;
            }
            let no_node_around_keeps_it_from_space = parent == VISUAL_VIEWPORT_NODE_INDEX
                || chain_below_viewport_holds_such_a_node.value_of(tree, parent, false, |node, chain_above_holds| {
                    chain_above_holds
                        || why_by_spatial_index[node.0 as usize] >= Some(why_node_around_keeps_node_from_space)
                }) == Some(false);
            if no_node_around_keeps_it_from_space && may_anchor_space(index, parent) {
                anchors.push(node);
            }
        }
        let nodes_that_take_space_before = match why {
            WhyTransformMoves::CompositorAnimatesIt => nodes_that_move,
            WhyTransformMoves::PageKeepsChangingIt => {
                // One that gets no space takes none from a node that the page only says something of.
                for node in nodes_that_move {
                    if !anchors[anchor_count_before..].contains(&node) {
                        why_by_spatial_index[node.0 as usize] =
                            hint_of_page_that_transform_will_change(&tree.spatial_nodes[node.0 as usize].data);
                    }
                }
                anchors[anchor_count_before..].to_vec()
            }
            WhyTransformMoves::PageSaysItWillChange => break,
        };
        for node in nodes_that_take_space_before {
            let mut holder = tree.spatial_nodes[node.0 as usize].parent;
            while holder != VISUAL_VIEWPORT_NODE_INDEX
                && !std::mem::replace(&mut holds_node_that_takes_space_before[holder.0 as usize], true)
            {
                holder = tree.spatial_nodes[holder.0 as usize].parent;
            }
        }
    }
    with_anchors_around_others_first(tree, &anchors)
}

// `anchors` in their order, but for those that are around one before them, which come right before it.
fn with_anchors_around_others_first(tree: &VisualContextTree, anchors: &[SpatialNodeIndex]) -> Vec<SpatialNodeIndex> {
    let mut nearest_anchor_at_or_above = ValuesFoldedDownSpatialChains::<Option<SpatialNodeIndex>>::new();
    let mut anchors_around_others_first: Vec<SpatialNodeIndex> = Vec::with_capacity(anchors.len());
    let mut chain_innermost_first = Vec::new();
    for &anchor in anchors {
        let mut next = Some(anchor);
        while let Some(node) = next
            && !anchors_around_others_first.contains(&node)
        {
            chain_innermost_first.push(node);
            next = nearest_anchor_at_or_above
                .value_of(
                    tree,
                    tree.spatial_nodes[node.0 as usize].parent,
                    None,
                    |node, nearest_anchor_above| {
                        if anchors.contains(&node) {
                            Some(node)
                        } else {
                            nearest_anchor_above
                        }
                    },
                )
                .flatten();
        }
        anchors_around_others_first.extend(chain_innermost_first.drain(..).rev());
    }
    anchors_around_others_first
}

// Per spatial node, whether its subtree holds part of a 3D sorting context, and whether it holds an effect that reads
// the root group, which rasters of a space of its own would not hold. An effect that reads a group isolated inside the
// subtree reads only what moves with it, and one that filters the page reads the frame rather than a raster.
pub(super) struct SubtreesThatKeepNodesFromAnchoringSpaces {
    pub(super) touch_sorting_context_by_spatial_index: Vec<bool>,
    pub(super) hold_effect_reading_root_group_by_spatial_index: Vec<bool>,
}

impl SubtreesThatKeepNodesFromAnchoringSpaces {
    pub(super) fn of(tree: &VisualContextTree) -> Self {
        let mut touch_sorting_context_by_spatial_index: Vec<bool> = tree
            .roots_of_contexts_sorting_planes_by_depth()
            .iter()
            .map(Option::is_some)
            .collect();
        let mut hold_effect_reading_root_group_by_spatial_index = vec![false; tree.spatial_nodes.len()];
        for (index, effect_node) in tree.effect_nodes.iter().enumerate() {
            let reads_root_group = effect_reads_what_is_below_it(&effect_node.data)
                && tree.content_under_effect_composites_into_root_group(effect_node.parent)
                && !effect_filters_page_within_mirrored_edge(tree, EffectNodeIndex(index as u32));
            if reads_root_group
                && let Some(holds) =
                    hold_effect_reading_root_group_by_spatial_index.get_mut(effect_node.spatial.0 as usize)
            {
                *holds = true;
            }
        }
        let mut live_nodes_parents_first = Vec::with_capacity(tree.spatial_nodes.len());
        tree.visit_spatial_nodes_parents_first(|index| live_nodes_parents_first.push(index));
        for &index in live_nodes_parents_first.iter().rev() {
            if index == VISUAL_VIEWPORT_NODE_INDEX.0 as usize {
                continue;
            }
            let parent = tree.spatial_nodes[index].parent.0 as usize;
            touch_sorting_context_by_spatial_index[parent] |= touch_sorting_context_by_spatial_index[index];
            hold_effect_reading_root_group_by_spatial_index[parent] |=
                hold_effect_reading_root_group_by_spatial_index[index];
        }
        Self {
            touch_sorting_context_by_spatial_index,
            hold_effect_reading_root_group_by_spatial_index,
        }
    }
}

/// Whether an effect reads what is below it: it blends with it, or filters it as its backdrop.
pub fn effect_reads_below_it(tree: &VisualContextTree, effect: EffectNodeIndex) -> bool {
    effect_reads_what_is_below_it(&tree.effect_nodes[effect.0 as usize].data)
}

#[derive(Clone, Copy)]
struct ValueRange {
    lowest: f64,
    highest: f64,
}

impl ValueRange {
    fn of(value: f32) -> Self {
        Self {
            lowest: f64::from(value),
            highest: f64::from(value),
        }
    }

    fn widened_to(self, value: f32) -> Self {
        self.united(Self::of(value))
    }

    fn united(self, other: Self) -> Self {
        Self {
            lowest: self.lowest.min(other.lowest),
            highest: self.highest.max(other.highest),
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            lowest: self.lowest + other.lowest,
            highest: self.highest + other.highest,
        }
    }

    fn times(self, other: Self) -> Self {
        let products = [
            self.lowest * other.lowest,
            self.lowest * other.highest,
            self.highest * other.lowest,
            self.highest * other.highest,
        ];
        Self {
            lowest: products.iter().copied().fold(f64::INFINITY, f64::min),
            highest: products.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        }
    }

    /// The tangents of the angles of the range, or none where the tangent has no bound over it.
    fn tangents(self) -> Option<Self> {
        let half_turns_before = |angle: f64| ((angle - std::f64::consts::FRAC_PI_2) / std::f64::consts::PI).floor();
        if half_turns_before(self.lowest) != half_turns_before(self.highest) {
            return None;
        }
        let tangents = Self {
            lowest: ak::math::tan(self.lowest),
            highest: ak::math::tan(self.highest),
        };
        (tangents.lowest <= tangents.highest).then_some(tangents)
    }
}

/// What a 2D operation can do to points, over the values the samples of its animation give it.
#[derive(Clone, Copy)]
enum SweptOperation {
    Translate {
        x: ValueRange,
        y: ValueRange,
    },
    Scale {
        x: ValueRange,
        y: ValueRange,
    },
    Rotate,
    Skew {
        tangent_of_x_angle: ValueRange,
        tangent_of_y_angle: ValueRange,
    },
    KeepsPointsInPlace,
}

type ValueRangesOfOperation = [ValueRange; MAXIMUM_TRANSFORM_OPERATION_VALUE_COUNT];

// The lowest and highest value each value of each operation takes at a sample. A sample takes the keyframes around the
// progress the easing of the animation gives, where progress before the first keyframe goes on from the first two and
// progress past the last one from the last two, and takes each value as far from the first of the two towards the
// second as the easing of the first says, which can be before the first or past the second.
fn value_ranges_of_operations(
    animation: &VisualAnimation,
    operations_of_keyframes: &[&[VisualAnimationTransformOperation]],
) -> Option<Vec<ValueRangesOfOperation>> {
    let operation_count = operations_of_keyframes.first()?.len();
    if operations_of_keyframes
        .iter()
        .any(|operations| operations.len() != operation_count)
    {
        return None;
    }
    let mut value_ranges: Vec<ValueRangesOfOperation> = operations_of_keyframes[0]
        .iter()
        .map(|operation| operation.values_padded_with_zeros().map(ValueRange::of))
        .collect();
    let (lowest_progress, highest_progress) = animation.easing.output_range_over(0.0, 1.0);
    let last_interval = animation.keyframes.len().checked_sub(2)?;
    for (interval, keyframes) in animation.keyframes.windows(2).enumerate() {
        let (from, to) = (&keyframes[0], &keyframes[1]);
        let interval_width = to.offset - from.offset;
        let lowest_progress_in_interval = if interval == 0 {
            ((lowest_progress - from.offset) / interval_width).min(0.0)
        } else {
            0.0
        };
        let highest_progress_in_interval = if interval == last_interval {
            ((highest_progress - from.offset) / interval_width).max(1.0)
        } else {
            1.0
        };
        let (lowest_eased_progress, highest_eased_progress) = from
            .easing
            .output_range_over(lowest_progress_in_interval, highest_progress_in_interval);
        if !lowest_eased_progress.is_finite() || !highest_eased_progress.is_finite() {
            return None;
        }
        for (value_ranges_of_operation, (from, to)) in value_ranges.iter_mut().zip(
            operations_of_keyframes[interval]
                .iter()
                .zip(operations_of_keyframes[interval + 1]),
        ) {
            if from.kind != to.kind {
                return None;
            }
            for ((value_range, from), to) in value_ranges_of_operation
                .iter_mut()
                .zip(from.values_padded_with_zeros())
                .zip(to.values_padded_with_zeros())
            {
                for progress in [0.0, 1.0, lowest_eased_progress, highest_eased_progress] {
                    *value_range = value_range.widened_to(interpolate_f32(from, to, progress));
                }
            }
        }
    }
    Some(value_ranges)
}

// None for an animation that can turn what it transforms out of the plane, or skew it without bound.
fn swept_operations_of(animation: &VisualAnimation) -> Option<Vec<SweptOperation>> {
    use FfiVisualAnimationTransformOperationKind as Kind;
    let operations_of_keyframes = transform_operations_of_keyframes(animation)?;
    if !transform_operations_stay_in_plane(&operations_of_keyframes) {
        return None;
    }
    let (unmoved, unscaled) = (ValueRange::of(0.0), ValueRange::of(1.0));
    value_ranges_of_operations(animation, &operations_of_keyframes)?
        .into_iter()
        .zip(*operations_of_keyframes.first()?)
        .map(|([first, second, _], operation)| {
            let takes_one_value = operation.values().len() == 1;
            Some(match operation.kind {
                Kind::Translate | Kind::Translate3d => SweptOperation::Translate { x: first, y: second },
                Kind::TranslateX => SweptOperation::Translate { x: first, y: unmoved },
                Kind::TranslateY => SweptOperation::Translate { x: unmoved, y: first },
                Kind::Scale if takes_one_value => SweptOperation::Scale { x: first, y: first },
                Kind::Scale | Kind::Scale3d => SweptOperation::Scale { x: first, y: second },
                Kind::ScaleX => SweptOperation::Scale { x: first, y: unscaled },
                Kind::ScaleY => SweptOperation::Scale { x: unscaled, y: first },
                Kind::Rotate | Kind::RotateZ => SweptOperation::Rotate,
                Kind::Skew => SweptOperation::Skew {
                    tangent_of_x_angle: first.tangents()?,
                    tangent_of_y_angle: second.tangents()?,
                },
                Kind::SkewX => SweptOperation::Skew {
                    tangent_of_x_angle: first.tangents()?,
                    tangent_of_y_angle: unmoved,
                },
                Kind::SkewY => SweptOperation::Skew {
                    tangent_of_x_angle: unmoved,
                    tangent_of_y_angle: first.tangents()?,
                },
                // An animation that stays in the plane keeps these at the values that leave every point in place.
                Kind::TranslateZ | Kind::ScaleZ | Kind::RotateX | Kind::RotateY => SweptOperation::KeepsPointsInPlace,
            })
        })
        .collect()
}

/// Where content can show, as the lowest and highest coordinate on each axis. A sweep that takes content very far from
/// where it ends has one edge near the viewport and one far from it, which a rect cannot hold: adding its width to its
/// far edge loses the near one.
#[derive(Clone, Copy)]
pub struct SweptBounds {
    x: ValueRange,
    y: ValueRange,
}

impl SweptBounds {
    fn of(rect: FloatRect) -> Self {
        let from_start_over = |start: f32, length: f32| ValueRange {
            lowest: f64::from(start),
            highest: f64::from(start) + f64::from(length),
        };
        Self {
            x: from_start_over(rect.x, rect.width),
            y: from_start_over(rect.y, rect.height),
        }
    }

    fn if_finite(self) -> Option<Self> {
        [self.x.lowest, self.x.highest, self.y.lowest, self.y.highest]
            .iter()
            .all(|edge| edge.is_finite())
            .then_some(self)
    }

    fn translated(self, x: f32, y: f32) -> Self {
        Self {
            x: self.x.plus(ValueRange::of(x)),
            y: self.y.plus(ValueRange::of(y)),
        }
    }

    fn united(self, other: Self) -> Self {
        Self {
            x: self.x.united(other.x),
            y: self.y.united(other.y),
        }
    }

    /// The bounds of where `matrix` puts the content, or none where it takes the content out of the plane or the bounds
    /// are not finite.
    pub fn mapped_through(self, matrix: FloatMatrix4x4) -> Option<Self> {
        if !matrix.is_2d_affine() {
            return None;
        }
        let transform = matrix.extract_2d_affine();
        let times = |range: ValueRange, factor: f32| range.times(ValueRange::of(factor));
        Self {
            x: times(self.x, transform.a())
                .plus(times(self.y, transform.c()))
                .plus(ValueRange::of(transform.e())),
            y: times(self.x, transform.b())
                .plus(times(self.y, transform.d()))
                .plus(ValueRange::of(transform.f())),
        }
        .if_finite()
    }

    /// The device pixels the bounds touch, of those within the limit of extents.
    pub fn enclosing_int_rect_within_extent_limit(self) -> IntRect {
        let limit = f64::from(EXTENT_LIMIT_IN_DEVICE_PIXELS);
        let within_limit = |edge: f64| edge.clamp(-limit, limit) as i32;
        let (left, right) = (within_limit(self.x.lowest.floor()), within_limit(self.x.highest.ceil()));
        let (top, bottom) = (within_limit(self.y.lowest.floor()), within_limit(self.y.highest.ceil()));
        IntRect::new(left, top, right - left, bottom - top)
    }
}

fn swept_through(operation: SweptOperation, SweptBounds { x, y }: SweptBounds) -> SweptBounds {
    let (x, y) = match operation {
        SweptOperation::Translate {
            x: translation_x,
            y: translation_y,
        } => (x.plus(translation_x), y.plus(translation_y)),
        SweptOperation::Scale { x: scale_x, y: scale_y } => (x.times(scale_x), y.times(scale_y)),
        SweptOperation::Rotate => {
            let radius = [
                (x.lowest, y.lowest),
                (x.highest, y.lowest),
                (x.lowest, y.highest),
                (x.highest, y.highest),
            ]
            .iter()
            .map(|&(corner_x, corner_y)| (corner_x * corner_x + corner_y * corner_y).sqrt())
            .fold(0.0f64, f64::max);
            let within_radius = ValueRange {
                lowest: -radius,
                highest: radius,
            };
            (within_radius, within_radius)
        }
        SweptOperation::Skew {
            tangent_of_x_angle,
            tangent_of_y_angle,
        } => (x.plus(y.times(tangent_of_x_angle)), y.plus(x.times(tangent_of_y_angle))),
        SweptOperation::KeepsPointsInPlace => (x, y),
    };
    SweptBounds { x, y }
}

/// How far the transform animations of a tree can take the content of each node they animate, worked out once for the
/// questions a plan asks.
pub struct SweepsOfTransformAnimations {
    // Per animated node, the operations of each of its animations, or none for an animation that can take content
    // anywhere.
    swept_operations_of_animations_by_spatial_index: HashMap<u32, Vec<Option<Vec<SweptOperation>>>>,
}

// The nearest node at or above `node` that `takes_node` takes, where nothing but transforms and backface visibility
// nodes lies below it, as a sweep passes no other node.
fn nearest_node_taken_above_nothing_but_transforms(
    tree: &VisualContextTree,
    mut node: SpatialNodeIndex,
    takes_node: impl Fn(SpatialNodeIndex) -> bool,
) -> Option<SpatialNodeIndex> {
    let mut nodes_left_to_pass = tree.spatial_nodes.len();
    while !takes_node(node) {
        if node == VISUAL_VIEWPORT_NODE_INDEX || nodes_left_to_pass == 0 {
            return None;
        }
        nodes_left_to_pass -= 1;
        let spatial_node = tree.spatial_nodes.get(node.0 as usize)?;
        if !matches!(
            spatial_node.data,
            SpatialData::Transform(_) | SpatialData::BackfaceVisibility(_)
        ) {
            return None;
        }
        node = spatial_node.parent;
    }
    Some(node)
}

impl SweepsOfTransformAnimations {
    pub fn of(tree: &VisualContextTree) -> Self {
        let mut swept_operations_of_animations_by_spatial_index: HashMap<u32, Vec<Option<Vec<SweptOperation>>>> =
            HashMap::new();
        for animation in transform_animations_of(tree) {
            let swept_operations = swept_operations_of(animation);
            for &node_index in &animation.node_indices {
                swept_operations_of_animations_by_spatial_index
                    .entry(node_index)
                    .or_default()
                    .push(swept_operations.clone());
            }
        }
        Self {
            swept_operations_of_animations_by_spatial_index,
        }
    }

    // Where content within `content_bounds`, in the coordinates of the content of the node of `transform`, can show in
    // those of the node's parent: where the tree holds it, and wherever a sample of an animation of the node takes it.
    // None where that cannot be bounded.
    fn swept_bounds_in_parent(
        &self,
        node: SpatialNodeIndex,
        transform: &TransformData,
        content_bounds: SweptBounds,
    ) -> Option<SweptBounds> {
        let mut bounds = content_bounds.mapped_through(transform.matrix_including_origin())?;
        let Some(swept_operations_of_animations) = self.swept_operations_of_animations_by_spatial_index.get(&node.0)
        else {
            return Some(bounds);
        };
        let origin = transform.origin;
        let content_bounds_around_origin = content_bounds.translated(-origin.x, -origin.y);
        for swept_operations in swept_operations_of_animations {
            let swept_around_origin = swept_operations
                .as_ref()?
                .iter()
                .rev()
                .try_fold(content_bounds_around_origin, |swept, &operation| {
                    swept_through(operation, swept).if_finite()
                })?;
            bounds = bounds.united(swept_around_origin.translated(origin.x, origin.y));
        }
        Some(bounds)
    }

    /// Where content within `content_rect`, in the coordinates of the content of `node`, can show in the coordinates of
    /// the content of the nearest node at or above `node` that `takes_node` takes, with that node, wherever the samples
    /// of the transform animations of the nodes below it take the content. None where that cannot be bounded: an
    /// animation turns the content out of the plane or skews it without bound, or something other than 2D affine
    /// transforms lies below the node taken.
    pub fn swept_bounds_at_nearest_node(
        &self,
        tree: &VisualContextTree,
        node: SpatialNodeIndex,
        content_rect: FloatRect,
        takes_node: impl Fn(SpatialNodeIndex) -> bool,
    ) -> Option<(SpatialNodeIndex, SweptBounds)> {
        // Most content that moves is moved by something a sweep does not pass, so nothing is mapped before that is
        // known.
        let node_taken = nearest_node_taken_above_nothing_but_transforms(tree, node, takes_node)?;
        let mut bounds = SweptBounds::of(content_rect).if_finite()?;
        let mut node_below_node_taken = node;
        while node_below_node_taken != node_taken {
            let spatial_node = &tree.spatial_nodes[node_below_node_taken.0 as usize];
            if let SpatialData::Transform(transform) = &spatial_node.data {
                bounds = self.swept_bounds_in_parent(node_below_node_taken, transform, bounds)?;
            }
            node_below_node_taken = spatial_node.parent;
        }
        Some((node_taken, bounds))
    }
}
