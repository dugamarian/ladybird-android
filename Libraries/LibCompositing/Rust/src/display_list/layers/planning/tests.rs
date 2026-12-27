/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::lines_of_plan::{MAXIMUM_NOTE_COUNT_OF_PLAN, MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN, notes_a_plan_holds};
use super::placing::{MAXIMUM_ANIMATED_NODES_WITH_LAYERS, MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN};
use super::*;
use crate::display_list::animated_transform_spaces::{
    LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS, MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT, animated_transform_anchors,
};
use crate::display_list::builder::DisplayListBuilder;
use crate::display_list::commands::{
    CanvasId, ClipNodeIndex, CompositorContextId, ContextRef, EffectNodeIndex, FillRoundedRectRing, SpatialNodeIndex,
    VISUAL_VIEWPORT_NODE_INDEX,
};
use crate::display_list::effect_geometry::composited_filter_read_reach_in_device_pixels;
use crate::display_list::layers::{
    AnimatedContentReach, ChangeWithinPlan, LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS,
    LayerContent, LayerIdentity, LayerIndex, LayerPresentation,
    MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD, MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS,
    MAXIMUM_REACH_OF_NESTED_CONTEXT_SHOWN_FROM_OWN_SURFACE_IN_VIEWPORTS, NamedVisualContextNode, NodeNamesFromIndices,
    NoteOnStack, SpaceToFrame, WhatWindowServerShowsOfFrame, WhyCompositorCannotCompositeEffect, WhyFrameHoldsLayer,
    WindowServerCompositing, WindowServerPresentationOfMedia, media_name,
};
use crate::display_list::placement::{
    CompositeClip, MAXIMUM_ROUNDED_OR_PATH_COMPOSITE_CLIP_COUNT_OF_NODE, RasterSpaceAnchorKind, RasterSpaceIndex,
    RasterSpaces, raster_space_anchors,
};
use crate::display_list::reach::Reach;
use crate::display_list::summary::LiveContent;
use crate::display_list::test_fixtures::{
    GREEN, ListOfOneChunk, VIEWPORT, animation_of, box_sticking_to_top_of_document, canvas, caret, chunk_of, effects,
    effects_filtering_backdrop, element_with_filter, fill, frosted_glass, nested_context, opacity_animation_of,
    scroll_bar, scroll_node, scroll_record, spinner_in, spinning, transform, transform_animation_of,
    transform_that_will_change, tree_with_document_scroll, tree_with_document_scroller,
    tree_with_root_isolation_effect,
};
use crate::display_list::tiles::{CellRange, TILE_HEIGHT_IN_DEVICE_PIXELS};
use crate::node_slot_id::NodeSlotId;
use crate::visual_context::{
    ClipNode, ClipNodeData, ClipPathData, CompositorScrollNodeRecord, CompositorScrollTable, EffectNodeData,
    EffectsData, SpatialData, SpatialNodeTransforms, StickyData, TransformData, WorldTransformsWorkedOutAsRead,
};
use libgfx_rust::path::Path;
use libgfx_rust::{
    AffineTransform, Color, CompositingAndBlendingOperator, CornerRadii, FloatMatrix4x4, FloatRect, IntPoint,
    WindingRule,
};

fn layer_kinds(stack: &LayerStack) -> Vec<String> {
    stack
        .layers()
        .enumerate()
        .map(|(index, layer)| {
            let space = stack.name_of_space(layer.placement.raster_space_index, &NodeNamesFromIndices);
            match layer.identity {
                LayerIdentity::Painted { .. } => {
                    let kind = if index == stack.base_layer.0 { "base" } else { "painted" };
                    format!("{kind} {space}")
                }
                LayerIdentity::Media { content, ordinal } => format!("{} #{ordinal} {space}", media_name(content)),
            }
        })
        .collect()
}

#[test]
fn samples_of_a_transform_animation_leave_the_placement_alike() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let moving = transformed_context(&mut tree, document, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![transform_animation_of(
        moving.spatial,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        400.0,
    )]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(500, 300, 200, 100), 1), document)
        .with(fill(IntRect::new(100, 300, 50, 50), GREEN), moving);
    let at_start = list.planned(&tree.with_visual_animation_samples(0), &[]);
    let halfway = list.planned(&tree.with_visual_animation_samples(500_000_000), &[]);
    assert_eq!(at_start.placement, halfway.placement);
    assert_eq!(
        at_start.stack.swept_reach_in_parent_space_by_space_index,
        halfway.stack.swept_reach_in_parent_space_by_space_index
    );
    assert_eq!(
        at_start.stack.tiles_hold_content_moving_within_space_by_space_index,
        halfway.stack.tiles_hold_content_moving_within_space_by_space_index
    );
    // The animation can take the box over the canvas, so the layer of the box is above the layer of the canvas.
    assert_eq!(
        layer_kinds(&halfway.stack),
        ["base document", "canvas #0 document", "painted animated@s2 in document"]
    );
}

#[test]
fn a_fixed_header_painted_after_a_scrolling_document_leaves_the_base_layer_in_the_document() {
    let (tree, viewport, document) = tree_with_document_scroll();
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 800, 50), GREEN), viewport);
    let planned = list.planned(&tree, &[]);
    assert_eq!(layer_kinds(&planned.stack), ["base document", "painted viewport"]);
    assert!(planned.stack.layer_of_run(1).is_some());
}

#[test]
fn a_large_run_stays_above_an_overlapping_animated_layer() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let taller_than_the_cells_followed_one_by_one = IntRect::new(0, 0, 800, 4100 * TILE_HEIGHT_IN_DEVICE_PIXELS);
    let mut scroll_table = tree.compositor_scroll_table().clone();
    let mut document_scrolling_past_the_cells_followed_one_by_one = scroll_table.nodes.to_vec();
    document_scrolling_past_the_cells_followed_one_by_one[0]
        .max_scroll_offset
        .y = taller_than_the_cells_followed_one_by_one.height as f32;
    scroll_table.nodes = document_scrolling_past_the_cells_followed_one_by_one.into();
    assert!(tree.set_compositor_scroll_table(scroll_table));
    let sliding_panel = transformed_context(
        &mut tree,
        document,
        taller_than_the_cells_followed_one_by_one.to_float(),
    );
    tree.set_visual_animations(vec![sliding(sliding_panel.spatial)]);
    let list = ListOfOneChunk::default()
        .with(fill(taller_than_the_cells_followed_one_by_one, GREEN), sliding_panel)
        .with(fill(taller_than_the_cells_followed_one_by_one, GREEN), document);
    let planned = list.planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s2 in document", "painted document"]
    );
}

fn sliding(node: SpatialNodeIndex) -> crate::visual_animation::VisualAnimation {
    transform_animation_of(
        node,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        300.0,
    )
}

fn transformed_context(tree: &mut VisualContextTree, parent: ContextRef, bounds: FloatRect) -> ContextRef {
    let spatial = tree.append_spatial(SpatialData::Transform(transform(bounds)), parent.spatial);
    ContextRef { spatial, ..parent }
}

fn clipped_context(
    tree: &mut VisualContextTree,
    parent: ContextRef,
    rect: IntRect,
    corner_radii: libgfx_rust::CornerRadii,
) -> ContextRef {
    let clip = tree.append_clip(
        crate::visual_context::ClipNodeData::Rect(crate::visual_context::ClipData {
            rect: rect.to_float(),
            corner_radii,
            mode: crate::display_list::commands::ClipMode::Intersect,
        }),
        parent.clip,
        parent.spatial,
    );
    ContextRef { clip, ..parent }
}

// LibWeb appends an element's effects node at the spatial node of its parent, above the element's transform.
fn element_with_own_effect(
    tree: &mut VisualContextTree,
    transformed: ContextRef,
    parent: ContextRef,
    opacity: f32,
) -> ContextRef {
    let effect = tree.append_effect(
        effects(opacity, CompositingAndBlendingOperator::Normal),
        parent.effect,
        parent.spatial,
        parent.clip,
    );
    ContextRef { effect, ..transformed }
}

fn layer_lines_without_window_server(planned: &PlannedLayers) -> Vec<String> {
    planned
        .layer_lines(
            &WindowServerPresentationOfMedia::default(),
            &NodeNamesFromIndices,
            |_| None,
        )
        .into_iter()
        .map(|(_, line)| line)
        .collect()
}

fn lines_of_notes(planned: &PlannedLayers) -> Vec<String> {
    planned
        .notes_for_layers_overlay()
        .into_iter()
        .map(|note| note.line)
        .collect()
}

fn space_names(stack: &LayerStack) -> Vec<String> {
    (0..stack.spaces.len())
        .map(|index| stack.name_of_space(RasterSpaceIndex(index), &NodeNamesFromIndices))
        .collect()
}

#[test]
fn a_spinner_is_rastered_in_its_own_space_and_reaches_the_circle_it_turns_in() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .with(fill(IntRect::new(0, 100, 100, 100), GREEN), viewport)
        .stack(&tree, &[]);
    assert_eq!(space_names(&stack), ["viewport", "animated@s1 in viewport"]);
    assert_eq!(
        layer_kinds(&stack),
        ["base viewport", "painted animated@s1 in viewport", "painted viewport"]
    );
    assert_eq!(
        stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(34, 34, 72, 72))
    );
}

// A page inside an isolated wrapper, with a fixed box and a spinner in it.
#[test]
fn a_group_holding_content_of_several_spaces_keeps_them_around_a_spinner_inside_it() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let wrapper = tree.append_effect_node_under(document, effects(0.99, CompositingAndBlendingOperator::Normal));
    let fixed_box = ContextRef {
        effect: wrapper.effect,
        ..viewport
    };
    let spinner = spinner_in(&mut tree, wrapper, FloatRect::new(300.0, 300.0, 40.0, 40.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), wrapper)
        .with(fill(IntRect::new(300, 300, 40, 40), GREEN), spinner)
        .with(fill(IntRect::new(0, 0, 800, 50), GREEN), fixed_box);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert!(
        whys_of_composited_effects(&planned)
            .contains(&(wrapper.effect, WhyEffectIsComposited::ItHoldsContentInAnotherSpace))
    );
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=document inside e1",
            "[L2] painted space=animated@s2 in document inside e1",
            "[L3] painted space=viewport inside e1",
            "composited e1 space=viewport: it holds content in another raster space"
        ]
    );
}

#[test]
fn a_nested_scroller_holding_all_the_root_content_needs_no_effect_group() {
    let (tree, _, scrollers) = tree_with_document_scroller(&[VIEWPORT]);
    let planned = ListOfOneChunk::default()
        .with(fill(ELEMENT, GREEN), scrollers[1])
        .planned(&tree, &[]);
    assert_eq!(
        layer_lines_without_window_server(&planned),
        ["[L0] base space=viewport", "[L1] painted space=scroller@s2 in document"]
    );
}

#[test]
fn an_effect_keeps_its_only_child_in_a_different_scrolling_space() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let wrapper = tree.append_effect_node_under(viewport, effects(0.5, CompositingAndBlendingOperator::Normal));
    let scrolled = ContextRef {
        effect: wrapper.effect,
        ..document
    };
    let planned = ListOfOneChunk::default()
        .with(fill(ELEMENT, GREEN), scrolled)
        .planned(&tree, &[]);
    let group = planned
        .stack
        .groups()
        .find(|group| group.effect == wrapper.effect)
        .unwrap();
    assert_eq!(group.placement.raster_space_index, RasterSpaceIndex::VIEWPORT);
    assert_eq!(
        planned.stack.layer(group.first_layer).placement.raster_space_index,
        RasterSpaceIndex(1)
    );
}

#[test]
fn a_raster_only_filter_flattens_its_children_and_keeps_a_sibling_canvas() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let filter = libgfx_rust::filter::Filter::Offset {
        dx: 32.0,
        dy: 0.0,
        input: None,
    };
    let filtered = element_with_filter(&mut tree, viewport, Some(Arc::new(filter.serialize())));
    let scrolled = ContextRef {
        effect: filtered.effect,
        ..document
    };
    let glass = frosted_glass(&mut tree, scrolled, ELEMENT);
    let list = ListOfOneChunk::default()
        .with(fill(ELEMENT, GREEN), filtered)
        .with(canvas(ELEMENT, 1), scrolled)
        .with(fill(ELEMENT, GREEN), glass)
        .with(canvas(ELEMENT, 2), document);
    let planned = list.planned(&tree, &[]);
    assert_eq!(planned.stack.why_list_is_one_layer, None);
    assert_eq!(media_with_layers(&planned), [LiveContent::Canvas(CanvasId(2))]);
    assert!(planned.stack.groups().len() == 0);
    for run in 0..3 {
        assert_eq!(
            planned.placement.runs[run].location.raster_space_index,
            RasterSpaceIndex::VIEWPORT
        );
        assert_eq!(planned.stack.layer_of_run(run), Some(planned.stack.base_layer));
    }
    assert_eq!(
        planned.placement.runs[3].location.raster_space_index,
        RasterSpaceIndex(1)
    );
}

#[test]
fn demoting_a_reader_preserves_an_independent_animated_space() {
    let (mut tree, list, _, slide) = page_with_blending_element_in_slide_in_group(true);
    let root = ContextRef {
        effect: tree.root_isolation_effect.unwrap(),
        ..Default::default()
    };
    let spinner = transformed_context(&mut tree, root, ELEMENT.to_float());
    tree.set_visual_animations(vec![
        slide_played_once_after_a_delay(slide.spatial),
        spinning(spinner.spatial),
    ]);
    let planned = list.with(fill(ELEMENT, GREEN), spinner).planned(&tree, &[]);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Transform(slide.spatial),
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt
        )]
    );
    assert_eq!(planned.stack.swept_reach_in_parent_space_by_space_index[1], None);
    assert!(planned.stack.swept_reach_in_parent_space_by_space_index[2].is_some());
    assert_eq!(
        planned.placement.runs.last().unwrap().location.raster_space_index,
        RasterSpaceIndex(2)
    );
}

#[test]
fn a_spinner_under_a_scale_far_below_the_smallest_raster_scale_is_rastered_at_the_smallest() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let shrunk = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 100.0, 100.0));
    let SpatialData::Transform(shrinking) = &mut tree.spatial_nodes[shrunk.spatial.0 as usize].data else {
        unreachable!()
    };
    shrinking.matrix = libgfx_rust::scale_matrix(0.001, 0.001, 1.0);
    let spinner = spinner_in(&mut tree, shrunk, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .stack(&tree, &[]);
    let raster_scales: Vec<f32> = stack
        .spaces
        .iter()
        .filter_map(|space| match space.anchor_kind {
            RasterSpaceAnchorKind::AnimatedTransform { raster_scale, .. } => Some(raster_scale),
            _ => None,
        })
        .collect();
    assert_eq!(raster_scales, [1.0 / 64.0]);
}

#[test]
fn samples_of_a_spinner_leave_its_space_and_raster_geometry_alike() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner);
    let geometry_of_spinner_space_at = |time_ns: i64| {
        let sample = tree.with_visual_animation_samples(time_ns);
        let anchors = RasterSpaceAnchorsOfTree::of(&sample, Arc::default(), &Default::default(), None);
        let spaces = RasterSpacesForPlacing::at_anchors(&sample, &anchors, VIEWPORT);
        let geometries = geometries_of_spaces(&sample, &spaces, &[], VIEWPORT);
        geometries[1].raster.world.draw_matrix(spinner.spatial)
    };
    assert_eq!(
        geometry_of_spinner_space_at(0),
        geometry_of_spinner_space_at(250_000_000)
    );
    let at_start = list.planned(&tree.with_visual_animation_samples(0), &[]);
    let a_quarter_in = list.planned(&tree.with_visual_animation_samples(250_000_000), &[]);
    assert_eq!(at_start, a_quarter_in);
}

#[test]
fn an_unclipped_slide_reaches_where_its_keyframes_take_it() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let slider = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![sliding(slider.spatial)]);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), slider)
        .with(fill(IntRect::new(0, 50, 100, 100), GREEN), viewport)
        .stack(&tree, &[]);
    assert_eq!(space_names(&stack), ["viewport", "animated@s1 in viewport"]);
    assert_eq!(
        stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(0, 0, 356, 56))
    );
}

#[test]
fn a_slide_within_a_rounded_clip_is_composited_within_it() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let track = clipped_context(
        &mut tree,
        viewport,
        IntRect::new(0, 0, 200, 50),
        libgfx_rust::CornerRadii::uniform(10),
    );
    let slider = transformed_context(&mut tree, track, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![sliding(slider.spatial)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 50), GREEN), track)
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), slider)
        .planned(&tree, &[]);
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=animated@s1 in viewport composited within [0,0 200x50] radii=(10,10,10,10) of viewport"
        ]
    );
}

#[test]
fn a_slide_within_a_rounded_clip_and_another_clip_is_composited_within_those_that_cut_what_the_other_leaves() {
    const ROUNDED: (IntRect, i32) = (IntRect::new(0, 0, 200, 50), 10);
    const OF_THE_SAME_RECT: (IntRect, i32) = (IntRect::new(0, 0, 200, 50), 0);
    const BETWEEN_THE_CORNERS: (IntRect, i32) = (IntRect::new(10, 0, 180, 50), 0);
    const OVER_TWO_CORNERS: (IntRect, i32) = (IntRect::new(5, 0, 100, 50), 0);
    const ROUNDED_OVER_TWO_CORNERS: (IntRect, i32) = (IntRect::new(5, 0, 100, 50), 10);
    const WITHIN_ROUNDED: &str = " composited within [0,0 200x50] radii=(10,10,10,10) of viewport";
    const WITHIN_BETWEEN_THE_CORNERS: &str = " composited within [10,0 180x50] of viewport";
    const WITHIN_OVER_TWO_CORNERS: &str = " composited within [5,0 100x50] of viewport";
    const WITHIN_ROUNDED_OVER_TWO_CORNERS: &str = " composited within [5,0 100x50] radii=(10,10,10,10) of viewport";
    for (clips_from_outermost_in, composite_clips_of_layer) in [
        ([ROUNDED, OF_THE_SAME_RECT], [WITHIN_ROUNDED, ""]),
        ([OF_THE_SAME_RECT, ROUNDED], [WITHIN_ROUNDED, ""]),
        ([ROUNDED, BETWEEN_THE_CORNERS], [WITHIN_BETWEEN_THE_CORNERS, ""]),
        ([ROUNDED, OVER_TWO_CORNERS], [WITHIN_OVER_TWO_CORNERS, WITHIN_ROUNDED]),
        ([OVER_TWO_CORNERS, ROUNDED], [WITHIN_OVER_TWO_CORNERS, WITHIN_ROUNDED]),
        (
            [ROUNDED, ROUNDED_OVER_TWO_CORNERS],
            [WITHIN_ROUNDED_OVER_TWO_CORNERS, WITHIN_ROUNDED],
        ),
    ] {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let mut track = viewport;
        for (rect, radius) in clips_from_outermost_in {
            track = clipped_context(&mut tree, track, rect, libgfx_rust::CornerRadii::uniform(radius));
        }
        let slider = transformed_context(&mut tree, track, FloatRect::new(0.0, 0.0, 50.0, 50.0));
        tree.set_visual_animations(vec![sliding(slider.spatial)]);
        let planned = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 50), GREEN), track)
            .with(fill(IntRect::new(0, 0, 50, 50), GREEN), slider)
            .planned(&tree, &[]);
        assert_eq!(
            layer_lines_without_window_server(&planned),
            [
                "[L0] base space=viewport".to_string(),
                format!(
                    "[L1] painted space=animated@s1 in viewport{}",
                    composite_clips_of_layer.concat()
                )
            ]
        );
    }
}

#[test]
fn a_fixed_slide_under_a_clip_of_the_scrolled_document_stays_in_the_tiles_of_the_viewport() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let clipped = clipped_context(
        &mut tree,
        document,
        IntRect::new(0, 0, 150, 150),
        libgfx_rust::CornerRadii::uniform(0),
    );
    let fixed_slider = ContextRef {
        clip: clipped.clip,
        ..transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 100.0, 100.0))
    };
    tree.set_visual_animations(vec![sliding(fixed_slider.spatial)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), fixed_slider)
        .planned(&tree, &[]);
    assert_eq!(
        layer_lines_without_window_server(&planned),
        ["[L0] base space=document", "[L1] painted space=viewport"]
    );
}

fn overshooting(mut animation: crate::visual_animation::VisualAnimation) -> crate::visual_animation::VisualAnimation {
    animation.keyframes[0].easing = crate::easing::Easing::CubicBezier {
        x1: 0.3,
        y1: 1.6,
        x2: 0.6,
        y2: 1.0,
    };
    animation
}

// Where the node of `context` puts content within `content_rect` at each of many samples of the animations of the tree.
fn where_samples_of_animations_put_content(
    tree: &VisualContextTree,
    context: ContextRef,
    content_rect: IntRect,
) -> Vec<FloatRect> {
    (0..=100)
        .map(|hundredth_of_duration| {
            let sampled = tree.with_visual_animation_samples(hundredth_of_duration * 10_000_000);
            let SpatialData::Transform(transform) = &sampled.spatial_nodes[context.spatial.0 as usize].data else {
                unreachable!("the context is that of a transform");
            };
            transform
                .matrix_including_origin()
                .extract_2d_affine()
                .map_rect(content_rect.to_float())
        })
        .collect()
}

#[test]
fn a_skew_or_an_overshooting_slide_gets_a_layer_reaching_wherever_it_takes_its_content() {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let skewed_box = IntRect::new(100, 0, 50, 50);
    let sliding_box = IntRect::new(0, 100, 50, 50);
    let skewed = transformed_context(&mut tree, viewport, skewed_box.to_float());
    let slid_past_its_end = transformed_context(&mut tree, viewport, sliding_box.to_float());
    tree.set_visual_animations(vec![
        transform_animation_of(skewed.spatial, Kind::SkewX, -0.3, 0.3),
        overshooting(sliding(slid_past_its_end.spatial)),
    ]);
    let list = ListOfOneChunk::default()
        .with(fill(skewed_box, GREEN), skewed)
        .with(fill(sliding_box, GREEN), slid_past_its_end);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base viewport",
            "painted animated@s1 in viewport",
            "painted animated@s2 in viewport"
        ]
    );
    assert!(planned.placement.animations_without_layers.is_empty());
    let swept_reaches = &planned.stack.swept_reach_in_parent_space_by_space_index;
    // The skew leans the box by the tangent of its angle times half its height to either side, and the easing takes
    // the slide a ninth of its length past its end.
    assert_eq!(swept_reaches[1], Some(IntRect::new(84, 0, 82, 57)));
    assert_eq!(swept_reaches[2], Some(IntRect::new(0, 94, 390, 62)));
    for (context, content_rect, swept_reach) in [
        (skewed, skewed_box, swept_reaches[1]),
        (slid_past_its_end, sliding_box, swept_reaches[2]),
    ] {
        let within_antialiasing_margin_of_viewport = VIEWPORT.inflated_edges(3, 3, 3, 3).to_float();
        for shown_at in where_samples_of_animations_put_content(&tree, context, content_rect) {
            assert!(
                swept_reach
                    .unwrap()
                    .to_float()
                    .contains_rect(shown_at.intersected(within_antialiasing_margin_of_viewport)),
                "{shown_at:?} is outside {swept_reach:?}"
            );
        }
    }
}

#[test]
fn a_skew_through_a_right_angle_stays_in_the_tiles_around_it() {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let skewed = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![transform_animation_of(skewed.spatial, Kind::SkewX, 0.0, 2.0)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), skewed)
        .planned(&tree, &[]);
    assert_eq!(layer_kinds(&planned.stack), ["base viewport"]);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Transform(skewed.spatial),
            WhyAnimationHasNoLayer::NothingBoundsWhereItMoves
        )]
    );
}

#[test]
fn two_animations_of_one_transform_reach_wherever_either_takes_its_content() {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let moving = transformed_context(&mut tree, viewport, ELEMENT.to_float());
    tree.set_visual_animations(vec![
        transform_animation_of(moving.spatial, Kind::TranslateX, 0.0, 300.0),
        transform_animation_of(moving.spatial, Kind::TranslateY, 0.0, 200.0),
    ]);
    let list = ListOfOneChunk::default().with(fill(ELEMENT, GREEN), moving);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        planned.stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(44, 44, 352, 252))
    );
}

#[test]
fn a_spinner_inside_a_slide_leaves_the_slide_its_layer() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let slide = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 200.0, 200.0));
    let spinner = transformed_context(&mut tree, slide, ELEMENT.to_float());
    tree.set_visual_animations(vec![sliding(slide.spatial), spinning(spinner.spatial)]);
    let list = ListOfOneChunk::default()
        .with(fill(VIEWPORT, GREEN), viewport)
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), slide)
        .with(fill(ELEMENT, GREEN), spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s1 in viewport"]
    );
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        planned.stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(0, 0, 506, 206))
    );
}

#[test]
fn a_spinner_whose_corners_pass_the_edge_of_the_slide_it_is_in_widens_the_reach_of_the_slide() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let slide = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 100.0, 100.0, 100.0));
    let box_at_bottom_edge_of_slide = IntRect::new(30, 160, 40, 40);
    let spinner = transformed_context(&mut tree, slide, box_at_bottom_edge_of_slide.to_float());
    tree.set_visual_animations(vec![sliding(slide.spatial), spinning(spinner.spatial)]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 100, 100, 100), GREEN), slide)
        .with(fill(box_at_bottom_edge_of_slide, GREEN), spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    // A corner of the spinning box comes as far below the middle of the box as half of its diagonal.
    assert_eq!(
        planned.stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(0, 94, 406, 121))
    );
}

#[test]
fn a_spinner_with_its_own_opacity_is_composited_inside_it() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = transformed_context(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let translucent_spinner = element_with_own_effect(&mut tree, spinner, viewport, 0.5);
    tree.set_visual_animations(vec![spinning(spinner.spatial)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), translucent_spinner)
        .planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s1 in viewport"]
    );
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(
            translucent_spinner.effect,
            WhyEffectIsComposited::ItHoldsContentInAnotherSpace
        )]
    );
}

#[test]
fn a_spinner_left_running_in_a_transparent_element_is_in_no_layer_and_reaches_nowhere() {
    let spinner_in_element_of_opacity = |opacity: f32| {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let element = tree.append_effect_node_under(viewport, effects(opacity, CompositingAndBlendingOperator::Normal));
        let spinner = spinner_in(&mut tree, element, ELEMENT.to_float());
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(fill(ELEMENT, GREEN), spinner)
            .with(fill(IntRect::new(0, 150, 200, 50), GREEN), viewport);
        layers_planned_alike_for_every_sample(&list, &tree)
    };

    let shown = spinner_in_element_of_opacity(0.01);
    assert_eq!(
        layer_kinds(&shown.stack),
        ["base viewport", "painted animated@s1 in viewport"]
    );
    assert_eq!(shown.stack.reach_of_animated_content.map(|reach| reach.len()), Some(1));

    let hidden = spinner_in_element_of_opacity(0.0);
    assert_eq!(layer_kinds(&hidden.stack), ["base viewport"]);
    assert_eq!(hidden.stack.groups().len(), 0);
    assert_eq!(hidden.stack.reach_of_animated_content, Some(Vec::new()));
    assert_eq!(hidden.placement.runs[1].reach, IntRect::default());
}

#[test]
fn a_spinner_in_a_transparent_element_that_can_fade_in_keeps_its_layer() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let element = tree.append_effect_node_under(viewport, effects(0.0, CompositingAndBlendingOperator::Normal));
    let spinner = spinner_in(&mut tree, element, ELEMENT.to_float());
    tree.set_visual_animations(vec![
        spinning(spinner.spatial),
        played_once_after_a_delay(opacity_animation_of(element.effect, 0.0, 1.0)),
    ]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
        .with(fill(ELEMENT, GREEN), spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s1 in viewport"]
    );
    assert_eq!(
        planned.stack.reach_of_animated_content.map(|reach| reach.len()),
        Some(2)
    );
}

#[test]
fn transparent_frosted_glass_over_a_spinner_it_holds_reaches_nowhere() {
    let spinner_in_glass_of_opacity = |opacity: f32| {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let glass = frosted_glass(&mut tree, viewport, ELEMENT);
        let EffectNodeData::Effects(effects_of_glass) = &mut tree.effect_nodes[glass.effect.0 as usize].data else {
            unreachable!("frosted glass is an effects node");
        };
        effects_of_glass.opacity = opacity;
        let spinner = spinner_in(&mut tree, glass, ELEMENT.to_float());
        ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(fill(ELEMENT, GREEN), glass)
            .with(fill(ELEMENT, GREEN), spinner)
            .stack(&tree, &[])
    };
    assert_ne!(
        spinner_in_glass_of_opacity(0.5).reach_of_animated_content,
        Some(Vec::new())
    );
    let hidden = spinner_in_glass_of_opacity(0.0);
    assert_eq!(layer_kinds(&hidden), ["base viewport"]);
    assert_eq!(hidden.reach_of_animated_content, Some(Vec::new()));
}

#[test]
fn a_canvas_in_a_transparent_element_has_no_layer() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let element = tree.append_effect_node_under(viewport, effects(0.0, CompositingAndBlendingOperator::Normal));
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
        .with(canvas(ELEMENT, 1), element)
        .with(fill(ELEMENT, GREEN), viewport)
        .planned(&tree, &[]);
    assert_eq!(layer_kinds(&planned.stack), ["base viewport"]);
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::Canvas(CanvasId(1)),
            WhyMediaHasNoLayer::DrawsNothingVisible
        )]
    );
}

#[test]
fn an_element_that_fades_and_spins_is_composited_through_both() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = transformed_context(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let fading_spinner = element_with_own_effect(&mut tree, spinner, viewport, 1.0);
    tree.set_visual_animations(vec![
        spinning(spinner.spatial),
        opacity_animation_of(fading_spinner.effect, 0.2, 1.0),
    ]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), fading_spinner)
        .planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "painted animated@s1 in viewport"]
    );
    assert_eq!(
        whys_of_composited_effects(&planned),
        // The fading effect pushes a layer at every sample, so it applies over the spinner at every sample.
        [(
            fading_spinner.effect,
            WhyEffectIsComposited::ItHoldsContentInAnotherSpace
        )]
    );
}

#[test]
fn a_spinner_in_a_translucent_group_with_siblings_gets_a_layer_inside_the_group() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(viewport, effects(0.5, CompositingAndBlendingOperator::Normal));
    let spinner = spinner_in(&mut tree, group, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), group)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=viewport inside e1",
            "[L2] painted space=animated@s1 in viewport inside e1",
            "composited e1 space=viewport: it holds content in another raster space"
        ]
    );
}

// A translucent wall of columns, each of which the compositor moves.
#[test]
fn a_translucent_group_around_several_spinners_is_composited_around_their_layers() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(viewport, effects(0.5, CompositingAndBlendingOperator::Normal));
    let first_spinner = transformed_context(&mut tree, group, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let second_spinner = transformed_context(&mut tree, group, FloatRect::new(250.0, 50.0, 40.0, 40.0));
    tree.set_visual_animations(vec![spinning(first_spinner.spatial), spinning(second_spinner.spatial)]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), first_spinner)
        .with(fill(IntRect::new(250, 50, 40, 40), GREEN), second_spinner);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=animated@s1 in viewport inside e1",
            "[L2] painted space=animated@s2 in viewport inside e1",
            "composited e1 space=viewport: it holds content in another raster space"
        ]
    );
}

#[test]
fn a_spinner_holding_a_canvas_gives_the_canvas_a_layer_in_its_space() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), viewport)
        .with(canvas(IntRect::new(50, 50, 40, 40), 1), spinner)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base viewport", "canvas #0 animated@s1 in viewport"]
    );
}

#[test]
fn a_caret_gets_a_layer_of_its_own() {
    let (tree, _, document) = tree_with_document_scroll();
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), document)
        .planned(&tree, &[]);
    assert!(planned.placement.media_without_layers.is_empty());
    assert_eq!(layer_kinds(&planned.stack), ["base document", "caret #0 document"]);
}

#[test]
fn only_overlapping_runs_painted_after_a_caret_go_above_it() {
    let (tree, _, document) = tree_with_document_scroll();
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), document)
        .with(fill(IntRect::new(10, 10, 100, 40), GREEN), document)
        .with(fill(IntRect::new(10, 1500, 100, 40), GREEN), document)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base document", "caret #0 document", "painted document"]
    );
    let layer_above_caret = &stack.layer(LayerIndex(2));
    assert!(
        crate::display_list::tiles::TileCoord::new(0, 0)
            .cell_rect()
            .contains_rect(layer_above_caret.reach),
        "only the records in the tiles the caret touches go above it"
    );
}

// Text painted after a caret that it does not overlap stays in the base layer, where it takes LCD antialiasing.
#[test]
fn records_painted_after_a_caret_that_cannot_show_where_it_can_stay_below_it() {
    let (tree, _, document) = tree_with_document_scroll();
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), document)
        .with(fill(IntRect::new(10, 100, 100, 40), GREEN), document)
        .stack(&tree, &[]);
    assert_eq!(layer_kinds(&stack), ["base document", "caret #0 document"]);
}

// A focused text field draws its focus ring after its caret, around it.
#[test]
fn a_focus_ring_is_placed_by_its_outer_bounds() {
    let (tree, _, document) = tree_with_document_scroll();
    let focus_ring = FillRoundedRectRing {
        rect: IntRect::new(-2, -2, 74, 24),
        corner_radii: libgfx_rust::CornerRadii::uniform(4),
        top_width: 2,
        right_width: 2,
        bottom_width: 2,
        left_width: 2,
        color: GREEN,
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(19, 3, 1, 14)), document)
        .with(focus_ring, document)
        .with(fill(IntRect::new(0, 23, 24, 16), GREEN), document)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base document", "caret #0 document", "painted document"]
    );
}

#[test]
fn a_focus_ring_whose_rounded_corner_can_show_over_a_caret_goes_above_it() {
    let (tree, _, document) = tree_with_document_scroll();
    let focus_ring = FillRoundedRectRing {
        rect: IntRect::new(-2, -2, 74, 24),
        corner_radii: libgfx_rust::CornerRadii::uniform(12),
        top_width: 2,
        right_width: 2,
        bottom_width: 2,
        left_width: 2,
        color: GREEN,
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(4, 3, 1, 14)), document)
        .with(focus_ring, document)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base document", "caret #0 document", "painted document"]
    );
}

#[test]
fn carets_are_numbered_by_the_carets_painted_before_them() {
    let (tree, _, document) = tree_with_document_scroll();
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), document)
        .with(caret(IntRect::new(20, 1000, 2, 16)), document)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        ["base document", "caret #0 document", "caret #1 document"]
    );
}

// Unlike a canvas, a caret does not get the effects around it composited.
#[test]
fn a_caret_inside_an_opacity_group_stays_in_the_tiles_around_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let faded = tree.append_effect_node_under(document, effects(0.5, CompositingAndBlendingOperator::Normal));
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 20, 2, 16)), faded)
        .planned(&tree, &[]);
    assert!(planned.placement.placed_media.is_empty());
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::Caret,
            WhyMediaHasNoLayer::InsideAnEffectThatPushesALayerAtReplay
        )]
    );
    assert!(planned.stack.groups().len() == 0);
}

#[test]
fn a_scroll_bar_gets_a_layer_of_its_own() {
    let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 300, 700), GREEN), scroller)
        .with(scroll_bar(scroller.spatial, IntRect::new(390, 100, 10, 200)), document)
        .planned(&tree, &[]);
    assert!(planned.placement.media_without_layers.is_empty());
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document",
            "painted scroller@s2 in document",
            "vertical scroll bar #0 document"
        ]
    );
}

// Carets and scroll bars get layers however many canvases do, and past the most carets and scroll bars that get
// layers, carets keep theirs.
#[test]
fn carets_and_scroll_bars_count_against_a_limit_of_their_own() {
    let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let canvas_count = 10;
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    for index in 0..canvas_count {
        list = list.with(
            canvas(IntRect::new(10 + index as i32 * 60, 1000, 50, 50), index as u64 + 1),
            document,
        );
    }
    for index in 0..MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD as i32 {
        list = list.with(
            scroll_bar(scroller.spatial, IntRect::new(10 + index * 12, 100, 10, 200)),
            document,
        );
    }
    let planned = list
        .with(caret(IntRect::new(20, 400, 2, 16)), document)
        .planned(&tree, &[]);
    let placed_count = |is_of_kind: fn(&LiveContent) -> bool| {
        planned
            .placement
            .placed_media
            .iter()
            .filter(|media| is_of_kind(&media.content))
            .count()
    };
    assert_eq!(
        placed_count(|content| matches!(content, LiveContent::Canvas(_))),
        canvas_count
    );
    assert_eq!(placed_count(|content| *content == LiveContent::Caret), 1);
    assert_eq!(
        placed_count(|content| matches!(content, LiveContent::ScrollBar { .. })),
        MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD - 1
    );
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::ScrollBar {
                scroll_node: scroller.spatial,
                vertical: true
            },
            WhyMediaHasNoLayer::MoreMediaThanLayersFor
        )]
    );
}

// Canvases and nested contexts in turn, in rows, the first a canvas.
fn page_of_canvases_and_nested_contexts_in_rows(media_count: usize) -> (VisualContextTree, ListOfOneChunk) {
    let (tree, _, document) = tree_with_document_scroll();
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    for (index, content) in canvases_and_nested_contexts_in_turn(media_count)
        .into_iter()
        .enumerate()
    {
        let rect = IntRect::new((index % 20) as i32 * 40, (index / 20) as i32 * 40, 30, 30);
        list = match content {
            LiveContent::Canvas(CanvasId(id)) => list.with(canvas(rect, id), document),
            LiveContent::CompositedContext(CompositorContextId(id)) => {
                list.with(nested_context(rect, id, document), document)
            }
            _ => unreachable!(),
        };
    }
    (tree, list)
}

fn canvases_and_nested_contexts_in_turn(media_count: usize) -> Vec<LiveContent> {
    (1..=media_count as u64)
        .map(|id| {
            if id % 2 == 1 {
                LiveContent::Canvas(CanvasId(id))
            } else {
                LiveContent::CompositedContext(CompositorContextId(id))
            }
        })
        .collect()
}

fn media_with_layers(planned: &PlannedLayers) -> Vec<LiveContent> {
    planned
        .placement
        .placed_media
        .iter()
        .map(|media| media.content)
        .collect()
}

#[test]
fn every_canvas_and_nested_context_gets_a_layer_however_many_a_page_paints() {
    let (tree, list) = page_of_canvases_and_nested_contexts_in_rows(400);
    let planned = list.planned(&tree, &[]);
    assert_eq!(planned.stack.why_list_is_one_layer, None);
    assert!(planned.placement.media_without_layers.is_empty());
    assert_eq!(media_with_layers(&planned), canvases_and_nested_contexts_in_turn(400));
}

// A scroll bar of the viewport is drawn over the document in the space of the viewport, and does not scroll with
// the document.
#[test]
fn a_scroll_bar_of_the_viewport_gets_a_layer_of_its_own() {
    let (tree, viewport, document) = tree_with_document_scroll();
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(scroll_bar(document.spatial, IntRect::new(790, 0, 10, 600)), viewport)
        .planned(&tree, &[]);
    assert!(planned.placement.media_without_layers.is_empty());
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base document", "vertical scroll bar #0 viewport"]
    );
}

// The scroll bars of the viewport are recorded after all else, and past the most carets and scroll bars that get
// layers, they keep theirs before the scroll bars of other scrollers.
#[test]
fn the_scroll_bars_of_the_viewport_keep_their_layers_before_those_of_other_scrollers() {
    let (tree, viewport, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    for index in 0..MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD as i32 {
        list = list.with(
            scroll_bar(scroller.spatial, IntRect::new(10 + index * 12, 100, 10, 200)),
            document,
        );
    }
    let planned = list
        .with(scroll_bar(document.spatial, IntRect::new(790, 0, 10, 600)), viewport)
        .planned(&tree, &[]);
    let scroll_bar_of_viewport = LiveContent::ScrollBar {
        scroll_node: document.spatial,
        vertical: true,
    };
    assert!(
        planned
            .placement
            .placed_media
            .iter()
            .any(|media| media.content == scroll_bar_of_viewport)
    );
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::ScrollBar {
                scroll_node: scroller.spatial,
                vertical: true
            },
            WhyMediaHasNoLayer::MoreMediaThanLayersFor
        )]
    );
}

#[test]
fn a_disjoint_run_after_a_canvas_returns_to_the_base_layer() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let fade = tree.append_effect_node_under(document, effects(0.9, CompositingAndBlendingOperator::Normal));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(20, 20, 100, 100), 1), document)
        .with(fill(IntRect::new(20, 200, 100, 40), GREEN), document)
        .with(fill(IntRect::new(20, 250, 100, 40), GREEN), fade);
    let stack = list.stack(&tree, &[]);
    assert_eq!(layer_kinds(&stack), ["base document", "canvas #0 document"]);
    assert_eq!(
        stack.layer(stack.base_layer).content,
        LayerContent::Painted(&[0..1, 2..4])
    );
}

#[test]
fn a_still_canvas_gets_no_layer_and_does_not_split_the_content_around_it() {
    let (tree, _, document) = tree_with_document_scroll();
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(20, 20, 100, 100), 1), document)
        .with(fill(IntRect::new(40, 40, 100, 100), GREEN), document)
        .with(canvas(IntRect::new(20, 300, 100, 100), 2), document)
        .with(fill(IntRect::new(40, 320, 100, 100), GREEN), document);
    let (storage, tree) = (list.storage(), Arc::new(tree));
    let inputs = InputsOfLayerPlan::new(storage.clone(), tree.clone(), Arc::default(), &[], VIEWPORT);
    assert_eq!(
        layer_kinds(&inputs.plan().stack),
        [
            "base document",
            "canvas #0 document",
            "painted document",
            "canvas #0 document",
            "painted document"
        ]
    );

    let inputs_with_still_canvas = InputsOfLayerPlan::new(storage.clone(), tree.clone(), Arc::default(), &[], VIEWPORT)
        .with_still_canvases([CanvasId(1)].into());
    assert!(!inputs.plan_alike_as(&inputs_with_still_canvas));
    let planned = inputs_with_still_canvas.plan();
    assert_eq!(
        planned.placement.media_without_layers,
        [(LiveContent::Canvas(CanvasId(1)), WhyMediaHasNoLayer::CanvasIsStill)]
    );
    assert_eq!(media_with_layers(&planned), [LiveContent::Canvas(CanvasId(2))]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base document", "canvas #0 document", "painted document"]
    );
    assert!(matches!(
        planned.stack.layer(planned.stack.base_layer).content,
        LayerContent::Painted([runs]) if *runs == (0..3)
    ));

    let inputs_with_every_canvas_still = InputsOfLayerPlan::new(storage, tree, Arc::default(), &[], VIEWPORT)
        .with_still_canvases([CanvasId(1), CanvasId(2)].into());
    assert_eq!(
        layer_kinds(&inputs_with_every_canvas_still.plan().stack),
        ["base document"]
    );
}

#[test]
fn a_fade_over_an_earlier_canvas_gets_layers_above_the_canvas() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let controls = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![opacity_animation_of(controls.effect, 0.2, 1.0)]);
    let planned = ListOfOneChunk::default()
        .with(canvas(IntRect::new(0, 0, 200, 120), 1), viewport)
        .with(fill(IntRect::new(0, 80, 200, 40), GREEN), controls)
        .planned(&tree, &[]);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] canvas #0 space=viewport region=[0,0 203x123]",
            "[L2] painted space=viewport inside e1",
            "composited e1 space=viewport: the compositor animates it"
        ]
    );
}

#[test]
fn a_spinner_over_an_earlier_canvas_is_rastered_in_its_own_space_above_the_canvas() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let planned = ListOfOneChunk::default()
        .with(canvas(IntRect::new(0, 0, 200, 120), 1), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .planned(&tree, &[]);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] canvas #0 space=viewport region=[0,0 203x123]",
            "[L2] painted space=animated@s1 in viewport"
        ]
    );
}

// Before the animation starts, at its first keyframe, between its keyframes, at its last keyframe and after its
// end, for an animation that `played_once_after_a_delay` gives.
const SAMPLE_TIMES_NS: [i64; 6] = [0, 200_000_000, 450_000_000, 700_000_000, 1_200_000_000, 2_000_000_000];

fn played_once_after_a_delay(
    animation: crate::visual_animation::VisualAnimation,
) -> crate::visual_animation::VisualAnimation {
    crate::visual_animation::VisualAnimation {
        timing: crate::animation_timing::AnimationEffectTiming {
            start_delay: crate::animation_timing::TimeValue::milliseconds(200.0),
            iteration_count: 1.0,
            ..animation.timing
        },
        ..animation
    }
}

fn layers_planned_alike_for_every_sample(list: &ListOfOneChunk, tree: &VisualContextTree) -> PlannedLayers {
    let planned = list.planned(tree, &[]);
    for time_ns in SAMPLE_TIMES_NS {
        assert!(
            list.planned(&tree.with_visual_animation_samples(time_ns), &[]) == planned,
            "the plan of the sample at {time_ns} ns differs from the plan of the tree"
        );
    }
    planned
}

fn filter_function(
    kind: crate::filter_bytes::FfiFilterFunctionKind,
    amount: f32,
) -> crate::filter_bytes::FfiFilterFunction {
    crate::filter_bytes::FfiFilterFunction {
        kind,
        amount,
        offset_x: 0.0,
        offset_y: 0.0,
        color: Color::TRANSPARENT,
        color_operation: libgfx_rust::ColorFilterType::Grayscale,
    }
}

fn grayscale(amount: f32) -> crate::filter_bytes::FfiFilterFunction {
    filter_function(crate::filter_bytes::FfiFilterFunctionKind::Color, amount)
}

fn blur(radius: f32) -> crate::filter_bytes::FfiFilterFunction {
    filter_function(crate::filter_bytes::FfiFilterFunctionKind::Blur, radius)
}

fn filter_bytes_of(functions: &[crate::filter_bytes::FfiFilterFunction]) -> Option<std::sync::Arc<Vec<u8>>> {
    crate::filter_bytes::filter_functions_graph(functions.iter().copied().map(libgfx_rust::filter::Filter::from))
        .map(|graph| std::sync::Arc::new(graph.serialize()))
}

fn filter_animation_of(
    effect: EffectNodeIndex,
    from: Vec<crate::filter_bytes::FfiFilterFunction>,
    to: Vec<crate::filter_bytes::FfiFilterFunction>,
) -> crate::visual_animation::VisualAnimation {
    let keyframe = |offset: f64, functions| crate::visual_animation::VisualAnimationKeyframe {
        offset,
        easing: crate::easing::Easing::default(),
        value: crate::visual_animation::VisualAnimationValue::Filter(functions),
    };
    animation_of(
        crate::host::FfiVisualAnimationTargetKind::Filter,
        effect.0,
        vec![keyframe(0.0, from), keyframe(1.0, to)],
    )
}

#[derive(Clone, Copy, Debug)]
enum Animated {
    OpacityFromOne,
    ColorFilter,
    BlurFilter,
    BlurFilterFromNone,
    Translation,
    Rotation,
    Scale,
    RotationOutOfPlane,
}

#[derive(Clone, Copy, Debug)]
enum UnderAnimatedNode {
    Fill,
    Canvas,
    BackdropFilter,
    /// A group of its own opacity, holding a fill under an element that blends with what is below it.
    BlendModeInIsolatedGroup,
    /// A group of its own opacity, holding a fill under frosted glass.
    BackdropFilterInIsolatedGroup,
    /// A group of its own opacity, holding a canvas under an element that blends with what is below it.
    BlendModeOverCanvasInIsolatedGroup,
}

const ELEMENT: IntRect = IntRect::new(50, 50, 40, 40);
const WRAPPER_AROUND_ELEMENT: IntRect = IntRect::new(0, 0, 800, 600);
const BLENDING_ELEMENT_IN_ANOTHER_CELL: IntRect = IntRect::new(600, TILE_HEIGHT_IN_DEVICE_PIXELS + 10, 150, 60);

// An element whose own value equals that of the first keyframe of its animation, between two fills of the page.
fn page_with_animated_element(
    animated: Animated,
    under_animated_node: UnderAnimatedNode,
) -> (VisualContextTree, ListOfOneChunk, ContextRef) {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let (element, animation) = match animated {
        Animated::OpacityFromOne => {
            let element = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Normal));
            (element, opacity_animation_of(element.effect, 1.0, 0.0))
        }
        Animated::ColorFilter => {
            let element = element_with_filter(&mut tree, viewport, filter_bytes_of(&[grayscale(0.0)]));
            let animation = filter_animation_of(element.effect, vec![grayscale(0.0)], vec![grayscale(1.0)]);
            (element, animation)
        }
        Animated::BlurFilter => {
            let element = element_with_filter(&mut tree, viewport, filter_bytes_of(&[blur(0.0)]));
            let animation = filter_animation_of(element.effect, vec![blur(0.0)], vec![blur(4.0)]);
            (element, animation)
        }
        Animated::BlurFilterFromNone => {
            let element = element_with_filter(&mut tree, viewport, None);
            let animation = filter_animation_of(element.effect, Vec::new(), vec![blur(4.0)]);
            (element, animation)
        }
        Animated::Translation | Animated::Rotation | Animated::Scale | Animated::RotationOutOfPlane => {
            let element = transformed_context(&mut tree, viewport, ELEMENT.to_float());
            let (kind, from, to) = match animated {
                Animated::Translation => (Kind::TranslateX, 0.0, 100.0),
                Animated::Rotation => (Kind::Rotate, 0.0, 360.0),
                Animated::Scale => (Kind::Scale, 1.0, 2.0),
                _ => (Kind::RotateX, 0.0, 180.0),
            };
            (element, transform_animation_of(element.spatial, kind, from, to))
        }
    };
    tree.set_visual_animations(vec![played_once_after_a_delay(animation)]);
    let list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport);
    let list = match under_animated_node {
        UnderAnimatedNode::Fill => list.with(fill(ELEMENT, GREEN), element),
        UnderAnimatedNode::Canvas => list.with(canvas(ELEMENT, 1), element),
        UnderAnimatedNode::BackdropFilter => {
            let glass = frosted_glass(&mut tree, element, ELEMENT);
            list.with(fill(ELEMENT, GREEN), glass)
        }
        UnderAnimatedNode::BlendModeInIsolatedGroup
        | UnderAnimatedNode::BackdropFilterInIsolatedGroup
        | UnderAnimatedNode::BlendModeOverCanvasInIsolatedGroup => {
            let group = tree.append_effect_node_under(element, effects(0.9, CompositingAndBlendingOperator::Normal));
            let reader = match under_animated_node {
                UnderAnimatedNode::BackdropFilterInIsolatedGroup => frosted_glass(&mut tree, group, ELEMENT),
                _ => tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Multiply)),
            };
            let list = match under_animated_node {
                UnderAnimatedNode::BlendModeOverCanvasInIsolatedGroup => list.with(canvas(ELEMENT, 1), group),
                _ => list.with(fill(ELEMENT, GREEN), group),
            };
            list.with(fill(ELEMENT, GREEN), reader)
        }
    };
    let list = list.with(fill(IntRect::new(0, 150, 200, 50), GREEN), viewport);
    (tree, list, element)
}

#[test]
fn every_sample_of_an_animation_starting_at_the_value_of_the_tree_is_planned_as_the_tree_is() {
    for animated in [
        Animated::OpacityFromOne,
        Animated::ColorFilter,
        Animated::BlurFilter,
        Animated::BlurFilterFromNone,
        Animated::Translation,
        Animated::Rotation,
        Animated::Scale,
        Animated::RotationOutOfPlane,
    ] {
        for under_animated_node in [
            UnderAnimatedNode::Fill,
            UnderAnimatedNode::Canvas,
            UnderAnimatedNode::BackdropFilter,
            UnderAnimatedNode::BlendModeInIsolatedGroup,
            UnderAnimatedNode::BackdropFilterInIsolatedGroup,
            UnderAnimatedNode::BlendModeOverCanvasInIsolatedGroup,
        ] {
            let (tree, list, _) = page_with_animated_element(animated, under_animated_node);
            let stack = layers_planned_alike_for_every_sample(&list, &tree).stack;
            assert!(
                stack.why_list_is_one_layer.is_none(),
                "{animated:?} over {under_animated_node:?} is one layer: {:?}",
                stack.why_list_is_one_layer
            );
        }
    }
}

fn whys_of_composited_effects(planned: &PlannedLayers) -> Vec<(EffectNodeIndex, WhyEffectIsComposited)> {
    planned
        .composited_effects_with_why_and_backdrop_read_reach()
        .map(|(composited, why, _)| (composited.effect, why))
        .collect()
}

#[test]
fn an_opacity_animation_starting_opaque_is_composited_at_every_sample() {
    let (tree, list, element) = page_with_animated_element(Animated::OpacityFromOne, UnderAnimatedNode::Fill);
    assert!(
        tree.with_visual_animation_samples(0)
            .effect_pushes_layer_at_replay(element.effect)
    );
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)]
    );
}

#[test]
fn an_effect_reading_what_is_below_it_in_an_element_whose_opacity_is_animated_reads_the_layer_of_the_element() {
    for under_animated_node in [
        UnderAnimatedNode::BackdropFilter,
        UnderAnimatedNode::BlendModeInIsolatedGroup,
        UnderAnimatedNode::BackdropFilterInIsolatedGroup,
    ] {
        let (tree, list, element) = page_with_animated_element(Animated::OpacityFromOne, under_animated_node);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        assert!(planned.placement.animations_without_layers.is_empty());
        assert_eq!(
            whys_of_composited_effects(&planned),
            [(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)],
            "{under_animated_node:?}"
        );
    }
}

#[test]
fn an_element_whose_opacity_is_animated_and_which_reads_what_is_below_it_has_no_layer() {
    for reads_through_backdrop_filter in [false, true] {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let element = if reads_through_backdrop_filter {
            frosted_glass(&mut tree, viewport, ELEMENT)
        } else {
            tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Multiply))
        };
        tree.set_visual_animations(vec![played_once_after_a_delay(opacity_animation_of(
            element.effect,
            1.0,
            0.0,
        ))]);
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(fill(ELEMENT, GREEN), element);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        assert_eq!(
            planned.placement.animations_without_layers,
            [(
                AnimatedNode::Effect(element.effect),
                WhyAnimationHasNoLayer::ItReadsWhatIsBelowIt
            )]
        );
    }
}

// An element whose opacity is animated in a group, inside a wrapper of `wrapper_opacity` where there is one, under a
// later element of the group that blends with what is below it and draws `drawn_by_blending_element`.
fn group_with_animated_element_under_blending_element(
    wrapper_opacity: Option<f32>,
    drawn_by_blending_element: impl crate::display_list::commands::DisplayListCommand,
) -> (VisualContextTree, ListOfOneChunk, ContextRef, ContextRef) {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(viewport, effects(0.99, CompositingAndBlendingOperator::Normal));
    let wrapper = wrapper_opacity
        .map(|opacity| tree.append_effect_node_under(group, effects(opacity, CompositingAndBlendingOperator::Normal)));
    let element = tree.append_effect_node_under(
        wrapper.unwrap_or(group),
        effects(1.0, CompositingAndBlendingOperator::Normal),
    );
    let blending_element = tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Overlay));
    tree.set_visual_animations(vec![played_once_after_a_delay(opacity_animation_of(
        element.effect,
        1.0,
        0.0,
    ))]);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport);
    if let Some(wrapper) = wrapper {
        list = list.with(fill(WRAPPER_AROUND_ELEMENT, GREEN), wrapper);
    }
    let list = list
        .with(fill(ELEMENT, GREEN), element)
        .with(drawn_by_blending_element, blending_element);
    (tree, list, element, blending_element)
}

#[test]
fn root_and_isolated_readers_are_promoted_only_where_their_backdrop_crosses_layers() {
    for isolated in [false, true] {
        let (mut tree, root) = tree_with_root_isolation_effect(1.0);
        let group = if isolated {
            tree.append_effect_node_under(root, effects(0.9, CompositingAndBlendingOperator::Normal))
        } else {
            root
        };
        let reader = tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Multiply));
        for (top, overlaps) in [(50, true), (150, false)] {
            let plan = ListOfOneChunk::default()
                .with(fill(VIEWPORT, GREEN), group)
                .with(canvas(IntRect::new(10, 10, 100, 100), 1), group)
                .with(fill(IntRect::new(10, top, 600, 30), GREEN), reader)
                .planned(&tree, &[]);
            assert_eq!(plan.stack.why_list_is_one_layer, None);
            let promoted = plan.stack.groups().find(|node| node.effect == reader.effect);
            assert_eq!(promoted.is_some(), overlaps);
            if let Some(promoted) = promoted {
                assert_eq!(
                    promoted.parent.map(|parent| plan.stack.group(parent).effect),
                    isolated.then_some(group.effect)
                );
            }
        }
    }
}

#[test]
fn an_animated_backdrop_read_sweeps_its_blur_margin_in_the_parent_space() {
    let (mut tree, root) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(root, effects(0.9, CompositingAndBlendingOperator::Normal));
    let rect = IntRect::new(110, 20, 20, 20);
    let slide = transformed_context(&mut tree, group, rect.to_float());
    let glass = frosted_glass(&mut tree, slide, rect);
    tree.set_visual_animations(vec![transform_animation_of(
        slide.spatial,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        100.0,
    )]);
    let list = ListOfOneChunk::default()
        .with(canvas(IntRect::new(0, 0, 100, 100), 1), group)
        .with(fill(rect, GREEN), glass);
    let planned = list.planned(&tree, &[]);
    assert!(planned.stack.groups().any(|g| g.effect == glass.effect));
    assert_transform_animation_has_no_layer_as_it_holds_a_reader(&planned, slide.spatial);
}

#[test]
fn a_list_that_enters_an_effect_twice_is_one_layer() {
    let (mut tree, root) = tree_with_root_isolation_effect(1.0);
    let translucent = tree.append_effect_node_under(root, effects(0.5, CompositingAndBlendingOperator::Normal));
    let rect = IntRect::new(10, 10, 100, 100);
    let planned = ListOfOneChunk::default()
        .with(fill(rect, GREEN), translucent)
        .with(fill(rect, GREEN), root)
        .with(canvas(rect, 1), translucent)
        .planned(&tree, &[]);
    assert_eq!(
        planned.stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::EffectIsEnteredTwice)
    );
}

#[test]
fn a_reader_of_an_earlier_animated_layer_is_composited() {
    let (tree, list, element, reader) =
        group_with_animated_element_under_blending_element(None, fill(IntRect::new(0, 0, 200, 200), GREEN));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let reasons = whys_of_composited_effects(&planned);
    assert!(reasons.contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)));
    assert!(reasons.contains(&(reader.effect, WhyEffectIsComposited::ItReadsWhatItsOwnLayerDoesNotHold)));

    // Where the blending element reads nothing where the animated element reaches, the animation keeps its layer.
    let (tree, list, element, _) =
        group_with_animated_element_under_blending_element(None, fill(IntRect::new(0, 2000, 200, 200), GREEN));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert!(
        whys_of_composited_effects(&planned)
            .contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt))
    );
}

#[test]
fn a_reader_of_the_wrapper_of_an_animated_layer_is_composited() {
    // The blending element reads nothing where the animated element reaches, but it reads where the wrapper around
    // it reaches, which a layer of the animation would composite.
    let (tree, list, element, reader) =
        group_with_animated_element_under_blending_element(Some(0.99), fill(BLENDING_ELEMENT_IN_ANOTHER_CELL, GREEN));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let reasons = whys_of_composited_effects(&planned);
    assert!(reasons.contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)));
    assert!(reasons.contains(&(reader.effect, WhyEffectIsComposited::ItReadsWhatItsOwnLayerDoesNotHold)));
}

#[test]
fn an_animation_in_a_wrapper_that_pushes_no_layer_keeps_its_layer() {
    // The wrapper replays straight into its group, so a layer of the animation composites only the animated element,
    // which the blending element reads nothing of.
    let (tree, list, element, _) =
        group_with_animated_element_under_blending_element(Some(1.0), fill(BLENDING_ELEMENT_IN_ANOTHER_CELL, GREEN));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert!(
        whys_of_composited_effects(&planned)
            .contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt))
    );
}

#[test]
fn an_animation_under_a_blending_element_composited_for_its_canvas_keeps_its_layer() {
    let (tree, list, element, blending_element) =
        group_with_animated_element_under_blending_element(None, canvas(IntRect::new(0, 0, 200, 200), 1));
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    let whys = whys_of_composited_effects(&planned);
    assert!(whys.contains(&(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)));
    assert!(whys.iter().any(|&(effect, _)| effect == blending_element.effect));
}

#[test]
fn a_color_filter_animation_is_composited_and_a_blur_animation_is_not() {
    let (tree, list, element) = page_with_animated_element(Animated::ColorFilter, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(element.effect, WhyEffectIsComposited::TheCompositorAnimatesIt)]
    );

    let (tree, list, element) = page_with_animated_element(Animated::BlurFilter, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.stack.groups().len() == 0);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Effect(element.effect),
            WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters
        )]
    );

    // Also where the tree holds no filter, as the first keyframe gives none.
    let (tree, list, element) = page_with_animated_element(Animated::BlurFilterFromNone, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Effect(element.effect),
            WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters
        )]
    );
}

#[test]
fn an_element_with_its_own_blur_animated_between_color_filters_is_planned_for_its_blur() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let element = element_with_filter(&mut tree, viewport, filter_bytes_of(&[blur(5.0)]));
    tree.set_visual_animations(vec![filter_animation_of(
        element.effect,
        vec![grayscale(0.0)],
        vec![grayscale(1.0)],
    )]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
        .with(fill(ELEMENT, GREEN), element)
        .planned(&tree, &[]);
    assert!(planned.stack.groups().len() == 0);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Effect(element.effect),
            WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters
        )]
    );
}

#[test]
fn a_blur_animation_whose_easing_overshoots_reads_farther_than_is_known() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let element = element_with_filter(&mut tree, viewport, filter_bytes_of(&[blur(0.0)]));
    let mut animation = filter_animation_of(element.effect, vec![blur(0.0)], vec![blur(4.0)]);
    animation.keyframes[0].easing = crate::easing::Easing::CubicBezier {
        x1: 0.3,
        y1: 1.6,
        x2: 0.6,
        y2: 1.0,
    };
    tree.set_visual_animations(vec![animation]);
    assert_eq!(
        ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(canvas(ELEMENT, 1), element)
            .planned(&tree, &[])
            .placement
            .media_without_layers,
        [(
            LiveContent::Canvas(CanvasId(1)),
            WhyMediaHasNoLayer::InsideAnEffectTheCompositorCannotComposite(
                WhyCompositorCannotCompositeEffect::FilterReadsFartherThanTilesAreFollowed
            )
        )]
    );
}

#[test]
fn transforms_that_stay_in_the_plane_get_spaces_and_one_that_leaves_it_keeps_its_canvas_from_a_layer() {
    for animated in [Animated::Translation, Animated::Rotation, Animated::Scale] {
        let (tree, list, element) = page_with_animated_element(animated, UnderAnimatedNode::Canvas);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        assert_eq!(
            space_names(&planned.stack),
            ["viewport", &format!("animated@s{} in viewport", element.spatial.0)]
        );
        assert!(planned.placement.media_without_layers.is_empty());
    }
    let (tree, list, _) = page_with_animated_element(Animated::RotationOutOfPlane, UnderAnimatedNode::Canvas);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_eq!(space_names(&planned.stack), ["viewport"]);
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::Canvas(CanvasId(1)),
            WhyMediaHasNoLayer::UnderTransformThatIsNot2DAffine
        )]
    );
}

#[test]
fn a_backdrop_filter_of_the_page_moves_in_the_space_of_a_transform_animation() {
    for animated in [Animated::Translation, Animated::Rotation, Animated::Scale] {
        let (tree, list, element) = page_with_animated_element(animated, UnderAnimatedNode::BackdropFilter);
        let viewport = ContextRef {
            effect: tree.root_isolation_effect.unwrap(),
            ..ContextRef::default()
        };
        let below_what_the_filter_reads = IntRect::new(0, 590, 10, 10);
        let list = list
            .with(fill(below_what_the_filter_reads, GREEN), viewport)
            .with(fill(ELEMENT, GREEN), viewport);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        assert!(planned.placement.animations_without_layers.is_empty());
        assert_eq!(
            space_names(&planned.stack),
            ["viewport", &format!("animated@s{} in viewport", element.spatial.0)]
        );
        let glass = planned.stack.groups().next().expect("the frame draws the filter");
        assert_eq!(glass.placement.raster_space_index, RasterSpaceIndex(1));
        assert_eq!(
            planned.placement.composited_effects_by_group_index[glass.group_index.0].map(|(why, _)| why),
            Some(WhyEffectIsComposited::ItFiltersThePageBelowIt)
        );
        assert_eq!(
            planned.stack.layer(glass.first_layer).placement.raster_space_index,
            RasterSpaceIndex(1)
        );
        // What is painted after the filter is composited above it only where the animation can take what it reads.
        let base_layer = Some(planned.stack.base_layer);
        assert_eq!(planned.stack.layer_of_run(0), base_layer, "{animated:?}");
        assert_eq!(planned.stack.layer_of_run(3), base_layer, "{animated:?}");
        assert_ne!(planned.stack.layer_of_run(4), base_layer, "{animated:?}");
    }
}

#[test]
fn a_transform_animation_reaches_where_it_takes_what_a_backdrop_filter_of_the_page_reads() {
    let (tree, list, _) = page_with_animated_element(Animated::Translation, UnderAnimatedNode::BackdropFilter);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let glass = planned.stack.groups().next().unwrap();
    let Reach::Within(read) = planned.placement.composited_effects_by_group_index[glass.group_index.0]
        .unwrap()
        .1
    else {
        panic!("the filter reads within its reach");
    };
    let read_at_the_end = read.translated(100, 0);
    let reach = planned.stack.reach_of_animated_content.as_deref().unwrap();
    let [animated_content] = reach else {
        panic!("the animation reaches one space: {reach:?}");
    };
    assert_eq!(animated_content.raster_space_index, RasterSpaceIndex::VIEWPORT);
    assert!(animated_content.reach.contains_rect(read.intersected(VIEWPORT)));
    assert!(animated_content.reach.contains_rect(read_at_the_end));
    assert!(animated_content.reach.width < VIEWPORT.width);
}

#[test]
fn a_transform_animation_that_moves_another_reader_of_the_page_has_no_space() {
    let blur_that_mirrors_nowhere = libgfx_rust::filter::Filter::Blur {
        radius_x: 4.0,
        radius_y: 4.0,
        mirrors_at_backdrop_edge: false,
        input: None,
    };
    for reader in [
        effects(1.0, CompositingAndBlendingOperator::Multiply),
        effects_filtering_backdrop(&blur_that_mirrors_nowhere, ELEMENT),
    ] {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let slide = transformed_context(&mut tree, viewport, ELEMENT.to_float());
        let reader = tree.append_effect_node_under(slide, reader);
        tree.set_visual_animations(vec![slide_played_once_after_a_delay(slide.spatial)]);
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(fill(ELEMENT, GREEN), reader);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        assert_eq!(space_names(&planned.stack), ["viewport"]);
    }
}

#[test]
fn an_effect_reading_an_isolated_group_that_a_transform_animation_moves_is_drawn_in_the_space_of_the_animation() {
    for under_animated_node in [
        UnderAnimatedNode::BlendModeInIsolatedGroup,
        UnderAnimatedNode::BackdropFilterInIsolatedGroup,
    ] {
        for animated in [Animated::Translation, Animated::Rotation, Animated::Scale] {
            let (tree, list, _) = page_with_animated_element(animated, under_animated_node);
            let planned = layers_planned_alike_for_every_sample(&list, &tree);
            assert!(
                planned.placement.animations_without_layers.is_empty(),
                "{animated:?} over {under_animated_node:?}"
            );
            assert!(planned.stack.swept_reach_in_parent_space_by_space_index[1].is_some());
            assert!(planned.stack.groups().next().is_none());
        }
    }
}

fn slide_played_once_after_a_delay(slide: SpatialNodeIndex) -> crate::visual_animation::VisualAnimation {
    played_once_after_a_delay(transform_animation_of(
        slide,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        100.0,
    ))
}

// A translucent group that holds a slide, which holds an element that blends with what is below it. Gives the tree, the
// list, the group and the slide.
fn page_with_blending_element_in_slide_in_group(
    group_holds_more_than_slide: bool,
) -> (VisualContextTree, ListOfOneChunk, ContextRef, ContextRef) {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let group = tree.append_effect_node_under(viewport, effects(0.9, CompositingAndBlendingOperator::Normal));
    let slide = transformed_context(&mut tree, group, ELEMENT.to_float());
    let blending_element = tree.append_effect_node_under(slide, effects(1.0, CompositingAndBlendingOperator::Multiply));
    tree.set_visual_animations(vec![slide_played_once_after_a_delay(slide.spatial)]);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport);
    if group_holds_more_than_slide {
        list = list.with(fill(IntRect::new(0, 0, 200, 200), GREEN), group);
    }
    let list = list
        .with(fill(ELEMENT, GREEN), slide)
        .with(fill(ELEMENT, GREEN), blending_element);
    (tree, list, group, slide)
}

#[test]
fn an_effect_reading_a_group_that_holds_only_what_a_transform_animation_moves_is_drawn_in_the_space_of_the_animation() {
    let (tree, list, group, _) = page_with_blending_element_in_slide_in_group(false);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(group.effect, WhyEffectIsComposited::ItHoldsContentInAnotherSpace)]
    );
}

fn assert_transform_animation_has_no_layer_as_it_holds_a_reader(planned: &PlannedLayers, animated: SpatialNodeIndex) {
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Transform(animated),
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt
        )]
    );
    assert!(
        planned
            .placement
            .runs
            .iter()
            .all(|run| run.location.raster_space_index == RasterSpaceIndex::VIEWPORT)
    );
}

#[test]
fn a_transform_animation_has_no_space_where_a_canvas_cuts_what_an_effect_it_moves_reads() {
    let (tree, list, element) = page_with_animated_element(
        Animated::Translation,
        UnderAnimatedNode::BlendModeOverCanvasInIsolatedGroup,
    );
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_transform_animation_has_no_layer_as_it_holds_a_reader(&planned, element.spatial);
}

#[test]
fn a_transform_animation_has_no_space_where_an_effect_it_moves_reads_a_group_that_holds_more_than_it_moves() {
    let (tree, list, _, slide) = page_with_blending_element_in_slide_in_group(true);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert_transform_animation_has_no_layer_as_it_holds_a_reader(&planned, slide.spatial);
}

#[test]
fn a_transform_animation_has_no_space_where_a_clip_around_it_can_cut_what_a_backdrop_filter_it_moves_reads() {
    for reader_has_backdrop_filter in [false, true] {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let clipped = clipped_context(
            &mut tree,
            viewport,
            IntRect::new(0, 0, 100, 100),
            libgfx_rust::CornerRadii::default(),
        );
        let slide = transformed_context(&mut tree, clipped, ELEMENT.to_float());
        let group = tree.append_effect_node_under(slide, effects(0.9, CompositingAndBlendingOperator::Normal));
        let reader = if reader_has_backdrop_filter {
            frosted_glass(&mut tree, group, ELEMENT)
        } else {
            tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Multiply))
        };
        tree.set_visual_animations(vec![slide_played_once_after_a_delay(slide.spatial)]);
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
            .with(fill(ELEMENT, GREEN), group)
            .with(fill(ELEMENT, GREEN), reader);
        let planned = layers_planned_alike_for_every_sample(&list, &tree);
        if reader_has_backdrop_filter {
            assert_transform_animation_has_no_layer_as_it_holds_a_reader(&planned, slide.spatial);
        } else {
            assert!(planned.placement.animations_without_layers.is_empty());
            assert!(planned.stack.swept_reach_in_parent_space_by_space_index[1].is_some());
        }
    }
}

#[test]
fn a_plane_whose_animation_turns_it_out_of_its_sorting_context_is_sorted_by_depth_at_every_sample() {
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let plane_of = |tree: &mut VisualContextTree, parent: SpatialNodeIndex, root: Option<SpatialNodeIndex>| {
        tree.append_spatial(
            SpatialData::Transform(TransformData {
                sorting_context_root_index: root,
                establishes_sorting_context: root.is_none(),
                ..transform(ELEMENT.to_float())
            }),
            parent,
        )
    };
    let root = plane_of(&mut tree, viewport.spatial, None);
    let still_plane = plane_of(&mut tree, root, Some(root));
    let turning_plane = plane_of(&mut tree, root, Some(root));
    tree.set_visual_animations(vec![played_once_after_a_delay(transform_animation_of(
        turning_plane,
        Kind::RotateY,
        0.0,
        180.0,
    ))]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
        .with(
            fill(ELEMENT, GREEN),
            ContextRef {
                spatial: still_plane,
                ..viewport
            },
        )
        .with(
            fill(ELEMENT, GREEN),
            ContextRef {
                spatial: turning_plane,
                ..viewport
            },
        );
    // Replay sorts the planes by depth where they leave the plane of their context in the frame.
    assert!(!tree.with_visual_animation_samples(0).sorts_planes_by_depth());
    assert!(tree.with_visual_animation_samples(700_000_000).sorts_planes_by_depth());
    let storage = DisplayListStorage::of_builder(&list.builder);
    for time_ns in SAMPLE_TIMES_NS {
        let sample = tree.with_visual_animation_samples(time_ns);
        assert!(sample.may_sort_planes_by_depth());
        assert_eq!(
            sample.roots_of_contexts_sorting_planes_by_depth()[turning_plane.0 as usize],
            Some(root)
        );
        let depth_sorting = storage.depth_sorting(&sample);
        assert!(!depth_sorting.run_is_sorted_by_depth(storage.run(0)));
        assert!(
            depth_sorting.run_is_sorted_by_depth(storage.run(1))
                && depth_sorting.run_is_sorted_by_depth(storage.run(2))
        );
    }
    let stack = layers_planned_alike_for_every_sample(&list, &tree).stack;
    assert!(stack.layering_obstacles.sorts_planes_by_depth);
    assert!(stack.why_list_is_one_layer.is_none());
}

fn tree_with_blending_element_in_plane_sorted_by_depth(
    blends_within_group_of_its_own: bool,
) -> (VisualContextTree, ContextRef, ContextRef, ContextRef) {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let context_root = tree.append_spatial(
        SpatialData::Transform(TransformData {
            establishes_sorting_context: true,
            ..transform(VIEWPORT.to_float())
        }),
        viewport.spatial,
    );
    let mut moved_forward = FloatMatrix4x4::identity();
    moved_forward.elements[2][3] = 10.0;
    let plane = ContextRef {
        spatial: tree.append_spatial(
            SpatialData::Transform(TransformData {
                matrix: moved_forward,
                sorting_context_root_index: Some(context_root),
                ..transform(ELEMENT.to_float())
            }),
            context_root,
        ),
        ..viewport
    };
    let backdrop = if blends_within_group_of_its_own {
        tree.append_effect_node_under(plane, effects(0.99, CompositingAndBlendingOperator::Normal))
    } else {
        plane
    };
    let blending_element =
        tree.append_effect_node_under(backdrop, effects(1.0, CompositingAndBlendingOperator::Overlay));
    assert!(tree.sorts_planes_by_depth());
    (tree, viewport, backdrop, blending_element)
}

fn show_an_empty_plane_of_context_in_perspective(tree: &mut VisualContextTree, context_root: SpatialNodeIndex) {
    let mut receding = FloatMatrix4x4::identity();
    receding.elements[3][0] = 0.001;
    tree.append_spatial(
        SpatialData::Transform(TransformData {
            matrix: receding,
            sorting_context_root_index: Some(context_root),
            ..transform(ELEMENT.to_float())
        }),
        context_root,
    );
}

#[test]
fn the_planes_of_a_3d_rendering_context_get_layers_in_spaces_of_their_own() {
    let (mut tree, viewport, plane, _) = tree_with_blending_element_in_plane_sorted_by_depth(false);
    show_an_empty_plane_of_context_in_perspective(&mut tree, SpatialNodeIndex(1));
    let planned = ListOfOneChunk::default()
        .with(fill(VIEWPORT, GREEN), viewport)
        .with(fill(ELEMENT, GREEN), plane)
        .with(fill(ELEMENT, GREEN), viewport)
        .planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base viewport",
            "painted plane@s2 in plane@s1 in viewport",
            "painted viewport"
        ]
    );
    assert!(matches!(
        planned.stack.layer(LayerIndex(1)).content,
        LayerContent::Painted([runs]) if *runs == (1..2)
    ));
}

// A card whose element has an opacity, a plane of a context that a context of the card's face is nested in.
#[test]
fn the_effect_of_the_element_of_a_plane_is_composited_around_the_layers_of_the_plane_and_its_nested_context() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let root_of_context = |tree: &mut VisualContextTree, parent: SpatialNodeIndex| {
        tree.append_spatial(
            SpatialData::Transform(TransformData {
                establishes_sorting_context: true,
                ..transform(ELEMENT.to_float())
            }),
            parent,
        )
    };
    let plane = |tree: &mut VisualContextTree, matrix: FloatMatrix4x4, root: SpatialNodeIndex| {
        tree.append_spatial(
            SpatialData::Transform(TransformData {
                matrix,
                sorting_context_root_index: Some(root),
                ..transform(ELEMENT.to_float())
            }),
            root,
        )
    };
    let mut moved_forward = FloatMatrix4x4::identity();
    moved_forward.elements[2][3] = 10.0;
    let mut turned = FloatMatrix4x4::identity();
    turned.elements[0][2] = 0.5;
    turned.elements[2][0] = -0.5;
    let context_root = root_of_context(&mut tree, viewport.spatial);
    let card = plane(&mut tree, moved_forward, context_root);
    let root_of_face_context = root_of_context(&mut tree, card);
    let face = plane(&mut tree, turned, root_of_face_context);
    show_an_empty_plane_of_context_in_perspective(&mut tree, context_root);
    let faded = tree.append_effect_node_under(
        ContextRef {
            spatial: context_root,
            ..viewport
        },
        effects(0.5, CompositingAndBlendingOperator::Normal),
    );
    let planned = ListOfOneChunk::default()
        .with(fill(VIEWPORT, GREEN), viewport)
        .with(fill(ELEMENT, GREEN), ContextRef { spatial: card, ..faded })
        .with(fill(ELEMENT, GREEN), ContextRef { spatial: face, ..faded })
        .planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base viewport",
            "painted plane@s2 in plane@s1 in viewport",
            "painted plane@s4 in plane@s3 in plane@s2 in plane@s1 in viewport"
        ]
    );
    for layer in [LayerIndex(1), LayerIndex(2)] {
        assert_eq!(planned.stack.effect_of_layer(layer), Some(faded.effect));
    }
}

#[test]
fn a_blending_element_in_a_plane_sorted_by_depth_blends_within_the_layer_of_its_plane() {
    for isolated in [false, true] {
        let (mut tree, viewport, backdrop, reader) = tree_with_blending_element_in_plane_sorted_by_depth(isolated);
        show_an_empty_plane_of_context_in_perspective(&mut tree, SpatialNodeIndex(1));
        let list = ListOfOneChunk::default()
            .with(fill(VIEWPORT, GREEN), viewport)
            .with(fill(ELEMENT, GREEN), backdrop)
            .with(fill(ELEMENT, GREEN), reader);
        let planned = list.planned(&tree, &[]);
        assert_eq!(planned.stack.why_list_is_one_layer, None);
        assert!(planned.stack.groups().next().is_none());
        assert_eq!(
            layer_kinds(&planned.stack),
            ["base viewport", "painted plane@s2 in plane@s1 in viewport"]
        );
        assert!(matches!(
            planned.stack.layer(LayerIndex(1)).content,
            LayerContent::Painted([runs]) if *runs == (1..list.storage().run_count())
        ));
    }
}

#[test]
fn a_list_whose_depth_sort_replays_some_of_what_an_effect_applies_to_is_one_layer() {
    let (tree, viewport, translucent, _) = tree_with_blending_element_in_plane_sorted_by_depth(true);
    let outside_the_depth_sort = ContextRef {
        spatial: viewport.spatial,
        ..translucent
    };
    let planned = ListOfOneChunk::default()
        .with(fill(ELEMENT, GREEN), translucent)
        .with(canvas(ELEMENT, 1), outside_the_depth_sort)
        .planned(&tree, &[]);
    assert_eq!(
        planned.stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::EffectIsEnteredTwice)
    );
}

#[test]
fn a_canvas_replayed_with_a_backdrop_leaves_the_first_foreign_layer_at_ordinal_zero() {
    let (mut tree, viewport, backdrop, _) = tree_with_blending_element_in_plane_sorted_by_depth(false);
    let reader = frosted_glass(&mut tree, backdrop, ELEMENT);
    let list = ListOfOneChunk::default()
        .with(canvas(ELEMENT, 1), viewport)
        .with(fill(ELEMENT, GREEN), backdrop)
        .with(fill(ELEMENT, GREEN), reader)
        .with(canvas(ELEMENT, 1), viewport)
        .with(canvas(ELEMENT, 1), viewport);
    let planned = list.planned(&tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        ["base viewport", "canvas #0 viewport", "canvas #1 viewport"]
    );
    assert_eq!(
        planned.placement.media_without_layers,
        [(
            LiveContent::Canvas(CanvasId(1)),
            WhyMediaHasNoLayer::ReplayedWithBackdrop
        )]
    );
    assert!(matches!(
        planned.stack.layer(planned.stack.base_layer).content,
        LayerContent::Painted([runs]) if *runs == (0..3)
    ));
}

#[test]
fn a_rotation_out_of_the_plane_stays_in_it_only_where_it_keeps_its_angle() {
    use crate::display_list::animated_transform_spaces::transform_animation_stays_in_plane;
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let node = SpatialNodeIndex(1);
    assert!(transform_animation_stays_in_plane(&transform_animation_of(
        node,
        Kind::Rotate,
        0.0,
        360.0
    )));
    assert!(transform_animation_stays_in_plane(&transform_animation_of(
        node,
        Kind::RotateX,
        0.0,
        0.0
    )));
    // Each keyframe is in the plane within the precision of a rotation matrix, but the angle changes.
    assert!(!transform_animation_stays_in_plane(&transform_animation_of(
        node,
        Kind::RotateX,
        0.0,
        1e-8
    )));
    assert!(!transform_animation_stays_in_plane(&transform_animation_of(
        node,
        Kind::RotateY,
        0.0,
        180.0
    )));
}

#[test]
fn a_hidden_sticky_menu_does_not_cover_the_page_above_the_viewport() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let mut menu = box_sticking_to_top_of_document(document.spatial, 0.0, 40.0);
    menu.inset_top = Some(-40.0);
    let header = ContextRef {
        spatial: tree.append_spatial(SpatialData::Sticky(menu), document.spatial),
        ..clipped_context(&mut tree, viewport, VIEWPORT, Default::default())
    };
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 800, 40), GREEN), header);
    // The part above the viewport is presented behind Android's status icons.
    let frame = IntRect::new(0, -60, 800, 660);
    let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
    offsets[document.spatial.0 as usize].y = -200.0;
    tree.resolve_sticky_offsets_in_place(&mut offsets);
    let stack = plan_layer_stack(&LayerStackInputs {
        list: &list.storage(),
        tree: &tree,
        scroll_offsets: &offsets,
        viewport_rect: frame,
        scrollers_in_use: &tree.compositor_scroll_table().scrollers_a_wheel_can_scroll(),
        still_canvases: &[],
        nodes_the_page_keeps_changing: &Default::default(),
    })
    .stack;
    let placement = stack.composite_offsets(&offsets);
    let no_filters = stack.read_reaches_of_composited_filters(|_| 0);
    let visible_part = |run| {
        stack
            .composite_clip_of_layer_in_viewport(stack.layer_of_run(run).unwrap(), &placement, &no_filters)
            .unwrap_or(frame)
            .intersected(frame)
    };
    assert_eq!(visible_part(0), frame);
    assert_eq!(visible_part(1), VIEWPORT);
}

#[test]
fn a_plan_holds_wherever_a_sticky_box_that_anchors_a_space_is_held() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let sticky_data = box_sticking_to_top_of_document(document.spatial, 100.0, 50.0);
    let highest_offset = sticky_data.offset_range(Default::default()).highest;
    let sticky_node = tree.append_spatial(SpatialData::Sticky(sticky_data), document.spatial);
    let sticky = ContextRef {
        spatial: sticky_node,
        ..document
    };
    // The box comes over what the document paints after it only once the document is scrolled.
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 100, 800, 50), GREEN), sticky)
        .with(canvas(IntRect::new(10, 110, 30, 30), 1), sticky)
        .with(fill(IntRect::new(0, 900, 800, 100), GREEN), document);
    let stack_with_box_held_at = |offset: FloatPoint| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[sticky_node.0 as usize] = offset;
        list.stack(&tree, &offsets)
    };

    let stack = stack_with_box_held_at(FloatPoint::default());
    assert!(
        stack
            .spaces
            .iter()
            .any(|space| matches!(space.anchor_kind, RasterSpaceAnchorKind::StickyBox { .. }))
    );
    assert!(highest_offset.y > 800.0);
    // The compositor holds the box at offsets of its own as it scrolls the document.
    for y in [800.0, highest_offset.y] {
        assert_eq!(stack_with_box_held_at(FloatPoint { x: 0.0, y }), stack);
    }

    // WebContent does not plan again as it publishes where the box is held.
    let storage = DisplayListStorage::of_builder(&list.builder);
    let tree = Arc::new(tree);
    let inputs_with_box_held_at = |y: f32| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[sticky_node.0 as usize].y = y;
        InputsOfLayerPlan::new(storage.clone(), tree.clone(), Arc::default(), &offsets, VIEWPORT)
    };
    assert!(inputs_with_box_held_at(0.0).plan_alike_as(&inputs_with_box_held_at(800.0)));
}

// A box at `rect` of the document that sticks to the bottom of the viewport within `containing_block`, where the sticky
// box at `containing_block_sticky` holds that.
fn box_sticking_to_bottom_of_document(
    document: SpatialNodeIndex,
    rect: IntRect,
    containing_block: IntRect,
    containing_block_sticky: Option<SpatialNodeIndex>,
) -> StickyData {
    let mut sticky = box_sticking_to_top_of_document(document, rect.y as f32, rect.height as f32);
    sticky.inset_top = None;
    sticky.inset_bottom = Some(0.0);
    sticky.containing_block_region = containing_block.to_float();
    sticky.containing_block_sticky = containing_block_sticky;
    sticky
}

// The offsets of the scroll nodes and the sticky boxes of `tree` with the document scrolled by each of some offsets from
// its top to its end.
fn offsets_through_document(tree: &VisualContextTree, document: ContextRef) -> impl Iterator<Item = Vec<FloatPoint>> {
    (0..=2000).step_by(125).map(move |scrolled_by| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[document.spatial.0 as usize].y = -scrolled_by as f32;
        tree.resolve_sticky_offsets_in_place(&mut offsets);
        offsets
    })
}

fn space_anchored_at(stack: &LayerStack, anchor: SpatialNodeIndex) -> &RasterSpace {
    stack
        .spaces
        .iter()
        .find(|space| space.anchor == anchor)
        .expect("the node anchors a space")
}

// A stage that sticks to the top of the viewport while its section passes, whose controls stick to the bottom of the
// viewport while the stage comes in.
#[test]
fn a_sticky_box_in_a_sticky_box_moves_in_a_space_of_its_own() {
    let section = IntRect::new(0, 700, 800, 1700);
    let stage = IntRect::new(0, 700, 800, 600);
    let controls = IntRect::new(0, 1240, 800, 60);
    let (mut tree, _, document) = tree_with_document_scroll();
    let mut stage_data = box_sticking_to_top_of_document(document.spatial, stage.y as f32, stage.height as f32);
    stage_data.containing_block_region = section.to_float();
    let stuck_stage = ContextRef {
        spatial: tree.append_spatial(SpatialData::Sticky(stage_data), document.spatial),
        ..document
    };
    let controls_data =
        box_sticking_to_bottom_of_document(document.spatial, controls, stage, Some(stuck_stage.spatial));
    let stuck_controls = ContextRef {
        spatial: tree.append_spatial(SpatialData::Sticky(controls_data), stuck_stage.spatial),
        ..document
    };
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(stage, GREEN), stuck_stage)
        .with(fill(controls, GREEN), stuck_controls)
        .with(fill(IntRect::new(0, 2450, 800, 100), GREEN), document);

    let stack = list.stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        [
            "base document",
            "painted sticky@s2 in document",
            "painted sticky@s3 in sticky@s2 in document"
        ]
    );
    let space_of_stage = space_anchored_at(&stack, stuck_stage.spatial);
    let space_of_controls = space_anchored_at(&stack, stuck_controls.spatial);
    assert_eq!(
        stack.spaces[space_of_controls.parent_index.0].anchor,
        stuck_stage.spatial
    );
    let mut controls_move = false;
    for offsets in offsets_through_document(&tree, document) {
        assert_eq!(list.stack(&tree, &offsets), stack);
        for space in [space_of_stage, space_of_controls] {
            let y = offsets[space.anchor.0 as usize].y;
            assert!((space.lowest_anchor_translation.y..=space.highest_anchor_translation.y).contains(&y));
        }
        controls_move |= offsets[stuck_controls.spatial.0 as usize].y != 0.0;
    }
    assert!(controls_move);
}

// A cell that sticks to the top of the viewport within its table, in a row that sticks to the bottom of the viewport
// within the same table: where the row holds the cell up, the cell has farther to go down to the end of the table.
#[test]
fn a_sticky_box_goes_as_far_as_the_sticky_boxes_inside_its_containing_block_leave_it() {
    let table = IntRect::new(0, 300, 800, 1500);
    let row = IntRect::new(0, 1500, 800, 100);
    let (mut tree, _, document) = tree_with_document_scroll();
    let row_data = box_sticking_to_bottom_of_document(document.spatial, row, table, None);
    let stuck_row = tree.append_spatial(SpatialData::Sticky(row_data), document.spatial);
    let mut cell_data = box_sticking_to_top_of_document(document.spatial, row.y as f32, row.height as f32);
    cell_data.containing_block_region = table.to_float();
    let range_without_row = cell_data.offset_range(Default::default());
    let stuck_cell = ContextRef {
        spatial: tree.append_spatial(SpatialData::Sticky(cell_data), stuck_row),
        ..document
    };
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(row, GREEN), stuck_cell);

    let stack = list.stack(&tree, &[]);
    let space_of_row = space_anchored_at(&stack, stuck_row);
    let space_of_cell = space_anchored_at(&stack, stuck_cell.spatial);
    assert_eq!(space_of_row.lowest_anchor_translation.y, (table.y - row.y) as f32);
    assert_eq!(
        space_of_cell.highest_anchor_translation.y,
        range_without_row.highest.y - space_of_row.lowest_anchor_translation.y
    );
    for offsets in offsets_through_document(&tree, document) {
        assert_eq!(list.stack(&tree, &offsets), stack);
        let y = offsets[stuck_cell.spatial.0 as usize].y;
        assert!((0.0..=space_of_cell.highest_anchor_translation.y).contains(&y));
    }
}

#[test]
fn the_sticky_headings_of_a_scroller_in_a_sticky_box_move_in_spaces_of_their_own() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let mut records = tree.compositor_scroll_table().nodes.to_vec();
    let side_bar = IntRect::new(0, 100, 200, 500);
    let side_bar_data = box_sticking_to_top_of_document(document.spatial, side_bar.y as f32, side_bar.height as f32);
    let stuck_side_bar = ContextRef {
        spatial: tree.append_spatial(SpatialData::Sticky(side_bar_data), document.spatial),
        ..document
    };
    let clipped_to_side_bar = clipped_context(&mut tree, stuck_side_bar, side_bar, Default::default());
    let scroller = ContextRef {
        spatial: scroll_node(&mut tree, stuck_side_bar.spatial),
        ..clipped_to_side_bar
    };
    records.push(scroll_record(
        scroller.spatial,
        document.spatial,
        side_bar,
        900.0,
        false,
    ));
    assert!(tree.set_compositor_scroll_table(CompositorScrollTable {
        nodes: records.into(),
        ..CompositorScrollTable::default()
    }));
    let mut heading_data = box_sticking_to_top_of_document(scroller.spatial, 100.0, 30.0);
    heading_data.containing_block_sticky = Some(stuck_side_bar.spatial);
    let stuck_heading = ContextRef {
        spatial: tree.append_spatial(SpatialData::Sticky(heading_data), scroller.spatial),
        ..scroller
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 100, 200, 1400), GREEN), scroller)
        .with(fill(IntRect::new(0, 100, 200, 30), GREEN), stuck_heading)
        .stack(&tree, &[]);
    assert_eq!(
        layer_kinds(&stack),
        [
            "base document",
            "painted scroller@s3 in sticky@s2 in document",
            "painted sticky@s4 in scroller@s3 in sticky@s2 in document"
        ]
    );
}

// Sticky boxes that stay where they are however the page is scrolled: one whose containing block leaves it no room, one
// in a scroll container that has nothing to scroll, one in a fixed box, and one in a scroller that nobody scrolls. What
// is painted in and over them shares the tiles of the page around them.
#[test]
fn sticky_boxes_that_scrolling_cannot_move_are_rastered_with_the_page_around_them() {
    let scrollport = IntRect::new(100, 200, 300, 300);
    let (tree, viewport, contexts) = tree_with_document_scroller(&[scrollport]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let sticky = box_sticking_to_top_of_document(document.spatial, 250.0, 50.0);
    let mut with_no_room = sticky;
    with_no_room.containing_block_region = FloatRect::new(0.0, 250.0, 800.0, 50.0);
    let mut in_container_with_nothing_to_scroll = sticky;
    in_container_with_nothing_to_scroll.non_scrolling_scroll_container = NodeSlotId::new(77, 1);
    let mut in_scroller = sticky;
    in_scroller.scroller = scroller.spatial;
    let stack_with = |data: StickyData, parent: ContextRef, scrollers_in_use: &[SpatialNodeIndex]| {
        let mut tree = tree.clone();
        let stuck = ContextRef {
            spatial: tree.append_spatial(SpatialData::Sticky(data), parent.spatial),
            ..parent
        };
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), parent)
            .with(fill(IntRect::new(100, 250, 200, 50), GREEN), stuck)
            .with(fill(IntRect::new(0, 280, 800, 100), GREEN), parent);
        plan_layer_stack(&LayerStackInputs {
            list: &list.storage(),
            tree: &tree,
            scroll_offsets: &[],
            viewport_rect: VIEWPORT,
            scrollers_in_use,
            still_canvases: &[],
            nodes_the_page_keeps_changing: &Default::default(),
        })
        .stack
    };
    let some_sticky_box_has_space = |stack: &LayerStack| {
        stack
            .spaces
            .iter()
            .any(|space| matches!(space.anchor_kind, RasterSpaceAnchorKind::StickyBox { .. }))
    };
    for (data, parent) in [
        (with_no_room, document),
        (in_container_with_nothing_to_scroll, document),
        (sticky, viewport),
        (in_scroller, scroller),
    ] {
        let stack = stack_with(data, parent, &[]);
        assert_eq!(layer_kinds(&stack).len(), 1);
        assert!(!some_sticky_box_has_space(&stack));
    }
    assert!(some_sticky_box_has_space(&stack_with(sticky, document, &[])));
    assert!(some_sticky_box_has_space(&stack_with(
        in_scroller,
        scroller,
        &[scroller.spatial]
    )));
}

fn scroller_with_record(
    tree: &mut VisualContextTree,
    records: &mut Vec<CompositorScrollNodeRecord>,
    parent: ContextRef,
    scrollport: IntRect,
    max_scroll_offset_y: f32,
) -> ContextRef {
    let clipped_to_scrollport = clipped_context(tree, parent, scrollport, libgfx_rust::CornerRadii::default());
    let scroller = scroll_node(tree, parent.spatial);
    records.push(scroll_record(
        scroller,
        parent.spatial,
        scrollport,
        max_scroll_offset_y,
        false,
    ));
    ContextRef {
        spatial: scroller,
        ..clipped_to_scrollport
    }
}

// The controls of a gallery: frosted glass in a box that sticks to the top of the viewport within a section that clips
// what overflows it. The box comes to rest at the end of the section, where the filter reads past the clip.
fn frosted_glass_stuck_in_clipped_section(
    context_of_glass_in_stuck_box: impl FnOnce(&mut VisualContextTree, ContextRef) -> ContextRef,
) -> (VisualContextTree, ListOfOneChunk, ContextRef, ContextRef) {
    let section = IntRect::new(0, 700, 800, 1000);
    let (mut tree, _, document) = tree_with_document_scroll();
    let in_section = clipped_context(&mut tree, document, section, Default::default());
    let mut controls = box_sticking_to_top_of_document(document.spatial, 700.0, 60.0);
    controls.containing_block_region = section.to_float();
    let stuck = ContextRef {
        spatial: tree.append_spatial(SpatialData::Sticky(controls), document.spatial),
        ..in_section
    };
    let around_glass = context_of_glass_in_stuck_box(&mut tree, stuck);
    let glass = frosted_glass(&mut tree, around_glass, IntRect::new(100, 710, 200, 50));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(section, GREEN), in_section)
        .with(fill(IntRect::new(100, 710, 200, 50), GREEN), glass);
    (tree, list, stuck, glass)
}

#[test]
fn a_filter_of_the_page_in_a_sticky_box_moves_with_the_box_under_the_clip_of_its_section() {
    let (tree, list, stuck, glass) = frosted_glass_stuck_in_clipped_section(|_, stuck| stuck);
    let planned = list.planned(&tree, &[]);
    let stack = &planned.stack;
    let space_of_box = stack
        .spaces
        .iter()
        .position(|space| space.anchor == stuck.spatial)
        .expect("the sticky box anchors a space");

    let run_of_glass = planned.placement.runs.last().expect("the run of the glass is placed");
    assert_eq!(run_of_glass.location.raster_space_index.0, space_of_box);
    assert!(!run_of_glass.moves_within_space);
    // It reads as far as its blur does around it, wherever the box is held.
    let reads: Vec<_> = planned
        .composited_effects_with_why_and_backdrop_read_reach()
        .map(|(group, why, read_reach)| {
            assert_eq!(group.placement.raster_space_index.0, space_of_box);
            assert_eq!(group.placement.composite_clips.len(), 1);
            (group.effect, why, read_reach)
        })
        .collect();
    assert_eq!(
        reads,
        [(
            glass.effect,
            WhyEffectIsComposited::ItFiltersThePageBelowIt,
            Reach::Within(IntRect::new(85, 695, 230, 80)),
        )]
    );
}

// A filter that the tiles may draw needs what it reads to be rastered with it as the frame shows it, clips and all.
#[test]
fn a_filter_of_a_group_in_a_sticky_box_stays_out_of_the_space_of_the_box_under_the_clip_of_its_section() {
    let (tree, list, stuck, _) = frosted_glass_stuck_in_clipped_section(|tree, stuck| {
        tree.append_effect_node_under(stuck, effects(0.9, CompositingAndBlendingOperator::Normal))
    });
    let planned = list.planned(&tree, &[]);
    let run_of_glass = planned.placement.runs.last().expect("the run of the glass is placed");
    assert_ne!(
        planned.stack.spaces[run_of_glass.location.raster_space_index.0].anchor,
        stuck.spatial
    );
}

// What a filter that only tiles can draw reads is rastered together with it, and with the filters in it.
#[test]
fn a_filter_of_the_page_rastered_together_with_what_reads_it_is_drawn_within_its_clips() {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[VIEWPORT]);
    let scroller = contexts[1];
    let in_scrollport = clipped_context(&mut tree, contexts[0], VIEWPORT, Default::default());
    let scrolled = ContextRef {
        spatial: scroller.spatial,
        ..in_scrollport
    };
    let glass = frosted_glass(&mut tree, scrolled, ELEMENT);
    let list_with = |reader: ContextRef| {
        ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 1100), GREEN), scrolled)
            .with(fill(ELEMENT, GREEN), glass)
            .with(fill(ELEMENT, GREEN), reader)
    };
    let space_of_glass = |tree: &VisualContextTree, reader: ContextRef| {
        let planned = list_with(reader).planned(tree, &[]);
        assert_eq!(planned.stack.why_list_is_one_layer, None);
        planned.stack.spaces[planned.placement.runs[1].location.raster_space_index.0].anchor
    };
    assert_eq!(space_of_glass(&tree, scrolled), scroller.spatial);

    let offset = libgfx_rust::filter::Filter::Offset {
        dx: 32.0,
        dy: 0.0,
        input: None,
    };
    let reader_only_tiles_can_draw = tree.append_effect_node_under(
        scrolled,
        EffectNodeData::Effects(EffectsData {
            isolation: false,
            opacity: 1.0,
            blend_mode: CompositingAndBlendingOperator::Multiply,
            filter: Some(Arc::new(offset.serialize())),
            backdrop_filter: None,
        }),
    );
    assert_eq!(space_of_glass(&tree, reader_only_tiles_can_draw), contexts[0].spatial);
}

#[test]
fn a_backdrop_filter_that_the_compositor_scrolls_within_a_space_is_composited_within_the_clips_of_the_space() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let mut records = tree.compositor_scroll_table().nodes.to_vec();
    let outer_scroller = scroller_with_record(&mut tree, &mut records, document, IntRect::new(0, 0, 400, 400), 10.0);
    for index in 0..5 {
        scroller_with_record(
            &mut tree,
            &mut records,
            document,
            IntRect::new(420, 80 * index, 300, 70),
            500.0,
        );
    }
    // The inner scroller is past the most scrollers that get spaces, so the compositor scrolls it within the space
    // of the outer scroller.
    let inner_scroller = scroller_with_record(
        &mut tree,
        &mut records,
        outer_scroller,
        IntRect::new(0, 100, 400, 200),
        500.0,
    );
    assert!(tree.set_compositor_scroll_table(CompositorScrollTable {
        nodes: records.into(),
        ..CompositorScrollTable::default()
    }));
    let glass = frosted_glass(&mut tree, inner_scroller, IntRect::new(50, 150, 100, 100));
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 400, 1000), GREEN), outer_scroller)
        .with(fill(IntRect::new(50, 150, 100, 100), GREEN), glass)
        .planned(&tree, &[]);
    let space_of_outer_scroller = planned
        .stack
        .spaces
        .iter()
        .position(|space| space.anchor == outer_scroller.spatial)
        .expect("the outer scroller anchors a space");
    assert!(
        planned
            .stack
            .spaces
            .iter()
            .all(|space| space.anchor != inner_scroller.spatial)
    );
    // Scrolled to the end of its range, the inner scroller moves the glass far past the outer scrollport. The frame
    // enters the glass within that scrollport, wherever the glass is, and draws its filter there.
    let run_of_glass = planned.placement.runs.last().expect("the run of the glass is placed");
    assert_eq!(run_of_glass.location.raster_space_index.0, space_of_outer_scroller);
    assert!(run_of_glass.moves_within_space);
    let group = planned.stack.groups().next().expect("the glass is composited");
    assert_eq!(group.effect, glass.effect);
    assert_eq!(group.placement.raster_space_index.0, space_of_outer_scroller);
}

#[test]
fn content_painted_after_a_sticky_toolbar_covers_a_spinner_in_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let toolbar_top = TILE_HEIGHT_IN_DEVICE_PIXELS - 60;
    let toolbar = ContextRef {
        spatial: tree.append_spatial(
            SpatialData::Sticky(box_sticking_to_top_of_document(
                document.spatial,
                toolbar_top as f32,
                120.0,
            )),
            document.spatial,
        ),
        ..document
    };
    // The label and the spinner of the toolbar are in different cells, and the card covers both of them.
    let label = IntRect::new(10, toolbar_top + 5, 100, 20);
    let spinner_box = IntRect::new(650, toolbar_top + 85, 20, 20);
    let card = IntRect::new(0, toolbar_top, 800, 120);
    assert_ne!(
        CellRange::touched_by(label),
        CellRange::touched_by(spinner_box),
        "the label and the spinner are in different cells"
    );
    let spinner = spinner_in(&mut tree, toolbar, spinner_box.to_float());
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(label, GREEN), toolbar)
        .with(fill(spinner_box, GREEN), spinner)
        .with(fill(card, GREEN), document);
    let planned = list.planned(&tree, &[]);
    assert_eq!(
        space_names(&planned.stack),
        [
            "viewport",
            "document",
            "sticky@s2 in document",
            "animated@s3 in sticky@s2 in document"
        ]
    );
    let layer_of_card = planned.stack.layer_of_run(3).unwrap();
    assert_ne!(layer_of_card, planned.stack.base_layer);
}

#[test]
fn raster_scale_preserves_run_ownership_and_scales_offsets() {
    let (tree, _, document) = tree_with_document_scroll();
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(500, 490, 100, 40), 1), document)
        .with(fill(IntRect::new(400, 400, 400, 400), GREEN), document)
        .stack(&tree, &[]);
    let mut scroll_offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
    scroll_offsets[document.spatial.0 as usize] = FloatPoint { x: 0.0, y: 100.0 };
    let composite_offsets_of_plan = stack.composite_offsets(&scroll_offsets);
    for factor in [2, 4] {
        let stack_at_scale = stack.at_raster_scale(factor);
        assert_eq!(stack.layers().len(), stack_at_scale.layers().len());
        for (original, scaled) in stack.layers().zip(stack_at_scale.layers()) {
            assert_eq!(original.identity, scaled.identity);
        }
        for run in 0..3 {
            assert_eq!(stack.layer_of_run(run), stack_at_scale.layer_of_run(run));
        }
        let composite_offsets_at_scale: Vec<libgfx_rust::IntPoint> = composite_offsets_of_plan
            .iter()
            .map(|offset| libgfx_rust::IntPoint {
                x: offset.x * factor,
                y: offset.y * factor,
            })
            .collect();
        assert_eq!(
            stack_at_scale.composite_offsets(&scroll_offsets),
            composite_offsets_at_scale
        );
    }
}

#[test]
fn a_slide_farther_than_extents_reach_reaches_the_whole_viewport() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let slider = transformed_context(&mut tree, viewport, FloatRect::new(0.0, 0.0, 50.0, 50.0));
    tree.set_visual_animations(vec![transform_animation_of(
        slider.spatial,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        -3.0e9,
        3.0e9,
    )]);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), slider)
        .with(fill(IntRect::new(0, 50, 100, 100), GREEN), viewport)
        .stack(&tree, &[]);
    assert_eq!(space_names(&stack), ["viewport", "animated@s1 in viewport"]);
    assert_eq!(
        stack.swept_reach_in_parent_space_by_space_index[1],
        Some(IntRect::new(0, 0, 800, 56))
    );
}

#[test]
fn a_slide_from_very_far_away_reaches_where_it_ends() {
    use crate::easing::FfiLinearEasingPoint;
    use crate::host::FfiVisualAnimationTransformOperationKind as Kind;
    let slide_whose_keyframes_start_very_far_away = |node| transform_animation_of(node, Kind::TranslateX, -1.0e10, 0.0);
    let slide_whose_easing_starts_very_far_away = |node| {
        let mut animation = transform_animation_of(node, Kind::TranslateX, -20.0, 0.0);
        animation.keyframes[0].easing = crate::easing::Easing::Linear(
            [(0.0, -500_000_000.0), (0.5, 1.0), (1.0, 1.0)]
                .map(|(input, output)| FfiLinearEasingPoint { input, output })
                .to_vec(),
        );
        animation
    };
    let slides: [&dyn Fn(SpatialNodeIndex) -> crate::visual_animation::VisualAnimation; 2] = [
        &slide_whose_keyframes_start_very_far_away,
        &slide_whose_easing_starts_very_far_away,
    ];
    for slide_of in slides {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let track = clipped_context(
            &mut tree,
            viewport,
            IntRect::new(100, 0, 200, 50),
            libgfx_rust::CornerRadii::uniform(0),
        );
        let slider = transformed_context(&mut tree, track, FloatRect::new(100.0, 0.0, 50.0, 50.0));
        tree.set_visual_animations(vec![slide_of(slider.spatial)]);
        let stack = ListOfOneChunk::default()
            .with(fill(IntRect::new(100, 0, 50, 50), GREEN), slider)
            .with(fill(IntRect::new(0, 50, 100, 100), GREEN), viewport)
            .stack(&tree, &[]);
        assert_eq!(space_names(&stack), ["viewport", "animated@s1 in viewport"]);
        // From the left edge of the clip to where the slide ends, with what antialiasing draws around both.
        assert_eq!(
            stack.swept_reach_in_parent_space_by_space_index[1],
            Some(IntRect::new(97, 0, 59, 53))
        );
    }
}

#[test]
fn a_plan_holds_for_a_tree_that_differs_only_in_what_the_main_thread_keeps_of_its_nodes() {
    let (tree, _, document) = tree_with_document_scroll();
    let list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    let storage = DisplayListStorage::of_builder(&list.builder);
    let mut tree_of_other_paintable = tree.clone();
    let SpatialData::Scroll(scroll) = &mut tree_of_other_paintable.spatial_nodes[document.spatial.0 as usize].data
    else {
        unreachable!("the document scrolls");
    };
    scroll.state_slot = 3;
    scroll.owner_paintable = NodeSlotId::new(5, 1);
    let inputs = InputsOfLayerPlan::new(storage.clone(), Arc::new(tree), Arc::default(), &[], VIEWPORT);
    assert!(inputs.plan_alike_as(&InputsOfLayerPlan::new(
        storage,
        Arc::new(tree_of_other_paintable),
        Arc::default(),
        &[],
        VIEWPORT
    )));
}

#[test]
fn a_plan_holds_for_inputs_that_differ_only_in_what_it_does_not_read() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let scroller = scroll_node(&mut tree, document.spatial);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(
            fill(IntRect::new(0, 0, 100, 100), GREEN),
            ContextRef {
                spatial: scroller,
                ..document
            },
        );
    let storage = DisplayListStorage::of_builder(&list.builder);
    let tree = Arc::new(tree);
    let offsets = |document_y: f32, scroller_y: f32| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[document.spatial.0 as usize].y = document_y;
        offsets[scroller.0 as usize].y = scroller_y;
        offsets
    };
    let inputs = InputsOfLayerPlan::new(
        storage.clone(),
        tree.clone(),
        Arc::default(),
        &offsets(0.0, 0.0),
        VIEWPORT,
    );

    // A plan holds wherever the document is scrolled to, and not where a scroller that is not in use is.
    // Inputs made after these for the same tree and scrollers in use take what plans work out of those from them.
    let inputs_after = InputsOfLayerPlan::new_after(
        Some(&inputs),
        storage.clone(),
        tree.clone(),
        Arc::default(),
        Arc::default(),
        &offsets(700.0, 0.0),
        VIEWPORT,
    );
    assert!(Arc::ptr_eq(&inputs.anchors_of_tree, &inputs_after.anchors_of_tree));
    assert!(inputs.plan_alike_as(&inputs_after));
    assert!(!inputs.plan_alike_as(&InputsOfLayerPlan::new_after(
        Some(&inputs),
        storage.clone(),
        tree.clone(),
        Arc::default(),
        Arc::default(),
        &offsets(0.0, 30.0),
        VIEWPORT,
    )));
    assert!(!inputs.plan_alike_as(&InputsOfLayerPlan::new_after(
        Some(&inputs),
        storage.clone(),
        tree.clone(),
        Arc::default(),
        Arc::default(),
        &offsets(0.0, 0.0),
        IntRect::new(0, 0, 800, 500),
    )));
    // A list is told apart by its chunks, and a tree by its content.
    let list_of_same_chunks = DisplayListStorage::of_builder(&list.builder);
    let tree_of_same_content = Arc::new((*tree).clone());
    assert!(inputs.plan_alike_as(&InputsOfLayerPlan::new(
        list_of_same_chunks,
        tree_of_same_content,
        Arc::default(),
        &[],
        VIEWPORT
    )));
    let mut tree_of_other_content = (*tree).clone();
    scroll_node(&mut tree_of_other_content, document.spatial);
    assert!(!inputs.plan_alike_as(&InputsOfLayerPlan::new(
        storage,
        Arc::new(tree_of_other_content),
        Arc::default(),
        &[],
        VIEWPORT
    )));
    let other_list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    assert!(!inputs.plan_alike_as(&InputsOfLayerPlan::new(
        DisplayListStorage::of_builder(&other_list.builder),
        tree.clone(),
        Arc::default(),
        &[],
        VIEWPORT
    )));
    assert_eq!(inputs.plan().stack, list.stack(&tree, &offsets(700.0, 0.0)));
}

#[test]
fn the_content_of_a_scroller_gets_layers_that_follow_it_only_while_the_scroller_is_in_use() {
    let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 200, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 700), GREEN), scroller);
    let storage = DisplayListStorage::of_builder(&list.builder);
    let tree = Arc::new(tree);
    let inputs = |scrollers_in_use: &[SpatialNodeIndex], scroll_offset_of_scroller: f32| {
        let mut offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
        offsets[scroller.spatial.0 as usize].y = scroll_offset_of_scroller;
        InputsOfLayerPlan::new(
            storage.clone(),
            tree.clone(),
            scrollers_in_use.into(),
            &offsets,
            VIEWPORT,
        )
    };

    // What a scroller that is not in use holds is painted with what is around it, where the scroller is scrolled to.
    let inputs_with_no_scroller_in_use = inputs(&[], 0.0);
    assert_eq!(
        layer_kinds(&inputs_with_no_scroller_in_use.plan().stack),
        ["base document"]
    );
    assert!(!inputs_with_no_scroller_in_use.plan_alike_as(&inputs(&[], 30.0)));

    let inputs_with_scroller_in_use = inputs(&[scroller.spatial], 0.0);
    assert!(!inputs_with_no_scroller_in_use.plan_alike_as(&inputs_with_scroller_in_use));
    assert_eq!(
        layer_kinds(&inputs_with_scroller_in_use.plan().stack),
        ["base document", "painted scroller@s2 in document"]
    );
    assert!(inputs_with_scroller_in_use.plan_alike_as(&inputs(&[scroller.spatial], 30.0)));
}

fn reach_in_viewport(animation_index: u32, reach: IntRect) -> AnimatedContentReach {
    AnimatedContentReach {
        animation_index,
        raster_space_index: RasterSpaceIndex::VIEWPORT,
        reach,
    }
}

// Where the fill of `ELEMENT` can show in the viewport, antialiased.
const REACH_OF_ELEMENT: IntRect = IntRect::new(47, 47, 46, 46);

#[test]
fn an_opacity_animation_with_a_layer_reaches_where_its_content_shows() {
    let (tree, list, _) = page_with_animated_element(Animated::OpacityFromOne, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.stack.groups().next().is_some());
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, REACH_OF_ELEMENT)])
    );
}

#[test]
fn an_opacity_animation_without_a_layer_reaches_where_its_content_shows() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let blend = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Multiply));
    tree.set_visual_animations(vec![opacity_animation_of(blend.effect, 1.0, 0.0)]);
    let list = ListOfOneChunk::default().with(fill(ELEMENT, GREEN), blend);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.stack.groups().next().is_none());
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, REACH_OF_ELEMENT)])
    );
}

#[test]
fn a_translation_with_a_space_reaches_wherever_it_takes_its_content() {
    let (tree, list, _) = page_with_animated_element(Animated::Translation, UnderAnimatedNode::Fill);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let swept_reach = planned.stack.swept_reach_in_parent_space_by_space_index[1]
        .expect("the translated element has a space of its own");
    assert!(swept_reach.contains_rect(ELEMENT.translated(100, 0)));
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, swept_reach)])
    );
}

#[test]
fn a_translation_holding_an_effect_that_blends_within_it_reaches_wherever_it_takes_its_content() {
    let (tree, list, _) =
        page_with_animated_element(Animated::Translation, UnderAnimatedNode::BlendModeInIsolatedGroup);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    let swept_reach = planned.stack.swept_reach_in_parent_space_by_space_index[1]
        .expect("the translated element has a space of its own");
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, swept_reach)])
    );
}

#[test]
fn a_slide_clipped_out_of_the_viewport_that_holds_an_effect_blending_within_it_shows_nowhere() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let clipped_out_of_viewport = clipped_context(
        &mut tree,
        viewport,
        IntRect::new(-400, 0, 200, 100),
        libgfx_rust::CornerRadii::uniform(0),
    );
    let slide = transformed_context(
        &mut tree,
        clipped_out_of_viewport,
        FloatRect::new(-400.0, 0.0, 50.0, 50.0),
    );
    let group = tree.append_effect_node_under(slide, effects(0.9, CompositingAndBlendingOperator::Normal));
    let blending_element = tree.append_effect_node_under(group, effects(1.0, CompositingAndBlendingOperator::Multiply));
    tree.set_visual_animations(vec![transform_animation_of(
        slide.spatial,
        crate::host::FfiVisualAnimationTransformOperationKind::TranslateX,
        0.0,
        100.0,
    )]);
    let content = IntRect::new(-400, 0, 50, 50);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 200), GREEN), viewport)
        .with(fill(content, GREEN), group)
        .with(fill(content, GREEN), blending_element);
    let planned = layers_planned_alike_for_every_sample(&list, &tree);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(space_names(&planned.stack), ["viewport", "animated@s1 in viewport"]);
    assert_eq!(planned.stack.reach_of_animated_content, Some(Vec::new()));
}

#[test]
fn a_static_blend_composites_around_the_swept_reach_of_its_rotating_child() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let blending_with_what_is_below =
        tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Overlay));
    let spinner = spinner_in(
        &mut tree,
        blending_with_what_is_below,
        FloatRect::new(50.0, 50.0, 40.0, 40.0),
    );
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 200, 120), GREEN), viewport)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .planned(&tree, &[]);
    assert!(planned.placement.animations_without_layers.is_empty());
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(
            blending_with_what_is_below.effect,
            WhyEffectIsComposited::ItHoldsContentInAnotherSpace
        )]
    );
    assert_eq!(
        planned.placement.runs[1].location.raster_space_index,
        RasterSpaceIndex(1)
    );
    let swept = planned.stack.swept_reach_in_parent_space_by_space_index[1].unwrap();
    assert_eq!(
        planned.stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, swept)])
    );
}

#[test]
fn animated_content_follows_clip_nodes_in_other_spaces() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let scroll = scroll_node(&mut tree, VISUAL_VIEWPORT_NODE_INDEX);
    let rotating = transformed_context(&mut tree, viewport, VIEWPORT.to_float());
    let faded = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![
        opacity_animation_of(faded.effect, 1.0, 0.0),
        spinning(rotating.spatial),
    ]);
    let (opacity_animation, rotation) = (0, 1);
    let mut can_show_in_viewport =
        |animation_index: u32, context: ContextRef, clip_space: SpatialNodeIndex, clip_rect: IntRect| {
            let clip = clipped_context(
                &mut tree,
                ContextRef {
                    spatial: clip_space,
                    ..context
                },
                clip_rect,
                Default::default(),
            )
            .clip;
            let list = ListOfOneChunk::default().with(fill(VIEWPORT, GREEN), ContextRef { clip, ..context });
            let stack = list.stack(&tree, &[]);
            assert!(stack.why_list_is_one_layer.is_none());
            stack.running_animations_can_show_within(
                |index| index == animation_index,
                &stack.composite_offsets(&[]),
                VIEWPORT,
            )
        };

    // An animated opacity only shows where the clip lets the draw show.
    let box_on_screen = IntRect::new(0, 10, 10, 10);
    let box_off_screen = IntRect::new(0, 2000, 10, 10);
    assert!(can_show_in_viewport(opacity_animation, faded, scroll, box_on_screen));
    assert!(!can_show_in_viewport(opacity_animation, faded, scroll, box_off_screen));

    // A clip in a rotating space moves the draw it clips, though the draw's own space stands still.
    assert!(can_show_in_viewport(
        rotation,
        viewport,
        rotating.spatial,
        box_on_screen
    ));
}

#[test]
fn a_background_color_animation_reaches_the_whole_viewport() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let animated_background = tree.append_effect(
        EffectNodeData::BackgroundColorAnimation,
        viewport.effect,
        VISUAL_VIEWPORT_NODE_INDEX,
        ClipNodeIndex::NONE,
    );
    let keyframe = |offset: f64, color: Color| crate::visual_animation::VisualAnimationKeyframe {
        offset,
        easing: crate::easing::Easing::default(),
        value: crate::visual_animation::VisualAnimationValue::BackgroundColor(color),
    };
    tree.set_visual_animations(vec![animation_of(
        crate::host::FfiVisualAnimationTargetKind::BackgroundColor,
        animated_background.0,
        vec![keyframe(0.0, GREEN), keyframe(1.0, Color::from_rgb(255, 0, 0))],
    )]);
    let box_far_below_the_viewport = crate::display_list::commands::FillRect {
        background_color_animation_effect: animated_background,
        ..fill(IntRect::new(100, 1500, 50, 50), GREEN)
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(box_far_below_the_viewport, document)
        .stack(&tree, &[]);
    assert!(stack.why_list_is_one_layer.is_none());
    assert_eq!(
        stack.reach_of_animated_content,
        Some(vec![reach_in_viewport(0, VIEWPORT)])
    );
}

// An element whose opacity is animated, and a backdrop filter away from it, painted before or after it.
fn reach_of_fading_element_beside_frosted_glass(glass_is_painted_after_element: bool) -> IntRect {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let element = tree.append_effect_node_under(viewport, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![opacity_animation_of(element.effect, 1.0, 0.0)]);
    let glass_region = IntRect::new(300, 300, 100, 100);
    let glass = frosted_glass(&mut tree, viewport, glass_region);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 600), GREEN), viewport);
    if glass_is_painted_after_element {
        list = list
            .with(fill(ELEMENT, GREEN), element)
            .with(fill(glass_region, GREEN), glass);
    } else {
        list = list
            .with(fill(glass_region, GREEN), glass)
            .with(fill(ELEMENT, GREEN), element);
    }
    let stack = list.stack(&tree, &[]);
    assert!(stack.why_list_is_one_layer.is_none());
    let Some([animated_content]) = stack.reach_of_animated_content.as_deref() else {
        panic!("the animation reaches one space: {:?}", stack.reach_of_animated_content);
    };
    assert_eq!(animated_content.raster_space_index, RasterSpaceIndex::VIEWPORT);
    animated_content.reach
}

#[test]
fn a_backdrop_filter_painted_after_an_animation_widens_its_reach_by_how_far_it_reads() {
    assert_eq!(reach_of_fading_element_beside_frosted_glass(false), REACH_OF_ELEMENT);
    let widened_reach = reach_of_fading_element_beside_frosted_glass(true);
    let widening = REACH_OF_ELEMENT.x - widened_reach.x;
    assert!(widening > 0);
    assert_eq!(
        widened_reach,
        REACH_OF_ELEMENT.inflated_edges(widening, widening, widening, widening)
    );
}

struct Page {
    tree: VisualContextTree,
    list: Arc<DisplayListStorage>,
}

impl Page {
    fn of(tree: VisualContextTree, list: &ListOfOneChunk) -> Self {
        Self {
            tree,
            list: list.storage(),
        }
    }

    fn planned(&self) -> PlannedLayers {
        plan_layer_stack(&LayerStackInputs {
            list: &self.list,
            tree: &self.tree,
            scroll_offsets: &[],
            viewport_rect: VIEWPORT,
            scrollers_in_use: &self.tree.compositor_scroll_table().scrollers_a_wheel_can_scroll(),
            still_canvases: &[],
            nodes_the_page_keeps_changing: &Default::default(),
        })
    }
}

// A long page of fills in the document, each in a chunk of its own, under a header fixed to the viewport.
fn plain_page() -> Page {
    let (tree, viewport, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let mut chunks = vec![chunk_of(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)];
    for line in 0..40 {
        chunks.push(chunk_of(
            fill(IntRect::new(10, 60 + line * 60, 700, 20), GREEN),
            document,
        ));
    }
    chunks.push(chunk_of(fill(IntRect::new(0, 0, 800, 50), GREEN), viewport));
    Page {
        tree,
        list: DisplayListStorage::of_chunks(chunks).unwrap(),
    }
}

// An element whose opacity the compositor animates holds another whose opacity it animates.
fn page_with_nested_composited_effects() -> Page {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let outer = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    let inner = tree.append_effect_node_under(outer, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![
        opacity_animation_of(outer.effect, 1.0, 0.0),
        opacity_animation_of(inner.effect, 1.0, 0.0),
    ]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 300, 300), GREEN), outer)
        .with(fill(IntRect::new(150, 150, 100, 100), GREEN), inner)
        .with(fill(IntRect::new(0, 500, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

// The background is painted below the root group, which a spinner holds all of, so the compositor composites the
// root isolation effect over the spinner's transform.
fn page_with_spinner_holding_the_root_group() -> Page {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let list = ListOfOneChunk::default()
        .with(fill(VIEWPORT, GREEN), ContextRef::default())
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner);
    Page::of(tree, &list)
}

fn page_under_translucent_root() -> Page {
    let (tree, viewport) = tree_with_root_isolation_effect(0.5);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 600), GREEN), viewport)
        .with(canvas(IntRect::new(100, 100, 200, 100), 1), viewport);
    Page::of(tree, &list)
}

// One canvas more than get layers, the last after a fill.
fn page_with_nine_canvases() -> Page {
    let (tree, viewport) = tree_with_root_isolation_effect(1.0);
    let mut list = ListOfOneChunk::default().with(fill(VIEWPORT, GREEN), viewport);
    for index in 0..9 {
        list = list
            .with(fill(IntRect::new(10 + index * 80, 10, 60, 60), GREEN), viewport)
            .with(
                canvas(IntRect::new(10 + index * 80, 100, 60, 60), index as u64 + 1),
                viewport,
            );
    }
    Page::of(tree, &list)
}

// One scroller with one scroll bar more than get layers, painted last.
fn page_with_one_scroll_bar_past_the_most_that_get_layers() -> Page {
    let (tree, _, contexts) = tree_with_document_scroller(&[IntRect::new(100, 100, 300, 200)]);
    let (document, scroller) = (contexts[0], contexts[1]);
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    for index in 0..=MAXIMUM_LAYER_COUNT_OF_LIVE_CONTENT_DRAWN_BY_ITS_RECORD as i32 {
        list = list.with(
            scroll_bar(scroller.spatial, IntRect::new(10 + index * 12, 100, 10, 200)),
            document,
        );
    }
    Page::of(tree, &list)
}

// Two elements side by side whose opacity the compositor animates.
fn page_with_two_fading_siblings() -> Page {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let left = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    let right = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    tree.set_visual_animations(vec![
        opacity_animation_of(left.effect, 1.0, 0.0),
        opacity_animation_of(right.effect, 1.0, 0.0),
    ]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), left)
        .with(fill(IntRect::new(400, 100, 200, 200), GREEN), right)
        .with(fill(IntRect::new(0, 500, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

// A backdrop filter inside a translucent group, which reads only its own layer there, and one over the page, which
// the compositor composites.
fn page_with_frosted_glass() -> Page {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let translucent_group =
        tree.append_effect_node_under(document, effects(0.5, CompositingAndBlendingOperator::Normal));
    let inside_group = frosted_glass(&mut tree, translucent_group, IntRect::new(400, 100, 200, 100));
    let over_canvas = frosted_glass(&mut tree, document, IntRect::new(100, 100, 200, 100));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(380, 80, 240, 140), GREEN), translucent_group)
        .with(fill(IntRect::new(400, 100, 200, 100), GREEN), inside_group)
        .with(canvas(IntRect::new(100, 100, 200, 100), 1), document)
        .with(fill(IntRect::new(100, 100, 200, 100), GREEN), over_canvas)
        .with(fill(IntRect::new(0, 500, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

// Two carets, the first under a box painted over it.
fn page_with_carets() -> Page {
    let (tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(caret(IntRect::new(20, 420, 2, 16)), document)
        .with(caret(IntRect::new(20, 1420, 2, 16)), document)
        .with(fill(IntRect::new(0, 400, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

// Translucent groups nested in each other, with a canvas in the group `canvas_depth` deep, so that the compositor
// composites the groups around it, and a fill in the innermost group.
fn page_with_canvas_in_nested_groups(group_count: usize, canvas_depth: usize) -> Page {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let mut groups = vec![document];
    for _ in 0..group_count {
        groups.push(tree.append_effect_node_under(
            groups[groups.len() - 1],
            effects(0.5, CompositingAndBlendingOperator::Normal),
        ));
    }
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(100, 100, 200, 100), 1), groups[canvas_depth])
        .with(fill(IntRect::new(150, 150, 200, 100), GREEN), groups[group_count])
        .with(fill(IntRect::new(0, 500, 800, 50), GREEN), document);
    Page::of(tree, &list)
}

fn media_layer_count(stack: &LayerStack) -> usize {
    stack
        .layers()
        .filter(|layer| matches!(layer.content, LayerContent::Media(_)))
        .count()
}

// Boxes of the document, each 1 px, alternating with boxes fixed to the viewport that overlap them, so that each fixed
// pair needs two distinct painted layers.
fn page_of_document_boxes_alternating_with_fixed_boxes(pair_count: usize) -> Page {
    let (tree, viewport, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let mut builder = DisplayListBuilder::new();
    for _ in 0..pair_count {
        builder.append(&fill(IntRect::new(0, 0, 1, 1), GREEN), &[], document);
        builder.append(&fill(IntRect::new(0, 0, 1, 1), GREEN), &[], viewport);
    }
    Page {
        tree,
        list: DisplayListStorage::of_builder(&builder),
    }
}

#[test]
fn a_plan_holding_too_many_nodes_is_one_layer() {
    let page_at_limit = page_of_document_boxes_alternating_with_fixed_boxes(MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN / 2);
    let planned_at_limit = page_at_limit.planned();
    assert_eq!(planned_at_limit.stack.why_list_is_one_layer, None);
    assert_eq!(
        planned_at_limit.stack.layers().len(),
        MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN
    );

    let page = page_of_document_boxes_alternating_with_fixed_boxes((MAXIMUM_COMPOSITING_NODE_COUNT_OF_PLAN / 2) + 1);
    let planned = page.planned();
    assert_eq!(
        planned.stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::PlanHoldsTooManyNodesOrSpans)
    );
}

// A page can nest composited effects deeper than a walk over the nodes of its plan can hold frames of on a stack.
#[test]
fn composited_effects_nested_far_past_the_limit_give_one_layer() {
    let page = page_with_canvas_in_nested_groups(100_000, 100_000);
    assert_eq!(
        page.planned().stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::CompositedEffectsNestTooDeep)
    );
}

#[test]
fn composited_effects_nest_in_a_plan_as_deep_as_the_limit() {
    let deepest = MAXIMUM_NESTING_OF_COMPOSITED_EFFECTS;
    let page_at_limit = page_with_canvas_in_nested_groups(deepest, deepest);
    let planned = page_at_limit.planned();
    let stack = &planned.stack;
    assert_eq!(stack.why_list_is_one_layer, None);
    let (canvas_layer_index, _) = stack
        .layers()
        .enumerate()
        .find(|(_, layer)| matches!(layer.content, LayerContent::Media(_)))
        .expect("the canvas has a layer");
    assert_eq!(
        stack.groups_around_layer(LayerIndex(canvas_layer_index)).count(),
        deepest
    );

    let page_past_limit = page_with_canvas_in_nested_groups(deepest + 1, deepest + 1);
    assert_eq!(
        page_past_limit.planned().stack.why_list_is_one_layer,
        Some(WhyListIsOneLayer::CompositedEffectsNestTooDeep)
    );
}

#[test]
fn the_read_reaches_of_the_composited_filters_around_a_layer_add_up_to_at_most_the_largest_sum() {
    let stack = page_with_nested_composited_effects().planned().stack;
    let read_reach_of_one_filter = 5000;
    let read_reaches = stack.read_reaches_of_composited_filters(|_| read_reach_of_one_filter);
    for group in stack.groups() {
        assert_eq!(read_reaches.of_groups[group.group_index.0], read_reach_of_one_filter);
        let expected = if group.parent.is_some() {
            read_reach_of_one_filter
        } else {
            0
        };
        assert_eq!(read_reaches.around_groups[group.group_index.0], expected);
    }
    let read_reach_by_layer = read_reaches.around_layers;
    let largest = LARGEST_SUMMED_READ_REACH_OF_COMPOSITED_FILTERS_IN_DEVICE_PIXELS;
    assert!(read_reach_of_one_filter < largest && 2 * read_reach_of_one_filter > largest);
    let expected: Vec<i32> = (0..stack.layers().len())
        .map(|layer_index| {
            let nesting = stack.groups_around_layer(LayerIndex(layer_index)).count() as i32;
            (nesting * read_reach_of_one_filter).min(largest)
        })
        .collect();
    assert_eq!(read_reach_by_layer, expected);
    assert!(read_reach_by_layer.contains(&read_reach_of_one_filter));
    assert!(read_reach_by_layer.contains(&largest));
}

#[test]
fn the_note_lines_of_a_plan_are_the_lines_the_overlay_of_layers_showed() {
    let lines_of = |page: Page| lines_of_notes(&page.planned());
    assert_eq!(
        lines_of(page_with_nested_composited_effects()),
        [
            "composited e1 space=document: the compositor animates it",
            "composited e2 space=document inside e1: the compositor animates it",
        ]
    );
    assert_eq!(
        lines_of(page_with_spinner_holding_the_root_group()),
        ["composited e0 space=viewport: it holds content in another raster space"]
    );
    assert!(lines_of(page_with_nine_canvases()).is_empty());
    assert_eq!(
        lines_of(page_with_one_scroll_bar_past_the_most_that_get_layers()),
        ["no layer for vertical scroll bar: past the most media that get layers"]
    );
    assert_eq!(
        lines_of(page_with_two_fading_siblings()),
        [
            "composited e1 space=document: the compositor animates it",
            "composited e2 space=document: the compositor animates it",
        ]
    );
    assert_eq!(
        lines_of(page_with_frosted_glass()),
        [
            "composited e3 space=document reads=[85,85 230x130]: it filters the page below it",
            "e2 is not composited: it reads only its own layer",
        ]
    );
    assert!(lines_of(page_under_translucent_root()).is_empty());
    assert!(lines_of(plain_page()).is_empty());
}

#[test]
fn note_lines_past_what_a_plan_holds_are_cut() {
    // The last character that fits is cut in two at the length a line holds, so the line ends before it.
    let long_note = NoteOnStack {
        line: format!("a{}", "é".repeat(MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN)),
        node: None,
    };
    let notes = notes_a_plan_holds(std::iter::repeat_n(long_note, MAXIMUM_NOTE_COUNT_OF_PLAN + 1));
    assert_eq!(notes.len(), MAXIMUM_NOTE_COUNT_OF_PLAN);
    assert!(
        notes
            .iter()
            .all(|note| note.line.len() == MAXIMUM_NOTE_LINE_LENGTH_OF_PLAN - 1)
    );
}

// Reads the stack as the compositor reads it for a frame over the whole viewport, and as the dump reads it.
// The window server shows a caret from a surface of its own, as it shows a tile, and the base layer with it.
#[test]
fn a_window_server_shows_carets_and_the_base_layer() {
    let stack = page_with_carets().planned().stack;
    let composite_offsets = stack.composite_offsets(&[FloatPoint::default(); 4]);
    let window_server = WhatWindowServerShowsOfFrame {
        compositing: WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: false,
            filters_what_is_below_layers: true,
        },
        can_show_media_of_layer: &|_| true,
        can_composite_effect_of_node: &|_| true,
        can_precomposite_effect_of_node: &|_| false,
    };
    let caret_layers: Vec<LayerIndex> = (0..stack.layers().len())
        .map(LayerIndex)
        .filter(|&layer| matches!(stack.layer(layer).content, LayerContent::OwnSurface(_)))
        .collect();
    assert_eq!(caret_layers.len(), 2);
    let presentation = stack.presentation_of_layers(
        &composite_offsets,
        &stack.spaces_to_frame(&composite_offsets, |_| libgfx_rust::FloatMatrix4x4::identity()),
        &window_server,
    );
    assert_eq!(presentation[stack.base_layer.0], LayerPresentation::ShownByWindowServer);
    assert!(
        caret_layers
            .iter()
            .all(|layer| presentation[layer.0] == LayerPresentation::ShownByWindowServer)
    );
}

#[test]
fn a_window_server_is_given_no_canvas_it_cannot_show_below_the_viewport() {
    let (tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(canvas(IntRect::new(100, 2000, 200, 100), 1), document)
        .with(fill(IntRect::new(150, 2050, 200, 100), GREEN), document);
    let stack = Page::of(tree, &list).planned().stack;
    let composite_offsets = stack.composite_offsets(&[FloatPoint::default(); 4]);
    let window_server = WhatWindowServerShowsOfFrame {
        compositing: WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: false,
            filters_what_is_below_layers: true,
        },
        can_show_media_of_layer: &|_| false,
        can_composite_effect_of_node: &|_| true,
        can_precomposite_effect_of_node: &|_| false,
    };
    assert_eq!(media_layer_count(&stack), 1);
    let presentation = stack.presentation_of_layers(
        &composite_offsets,
        &stack.spaces_to_frame(&composite_offsets, |_| libgfx_rust::FloatMatrix4x4::identity()),
        &window_server,
    );
    assert_eq!(presentation[stack.base_layer.0], LayerPresentation::ShownByWindowServer);
    let layers_above_base = stack.layers().zip(&presentation).skip(stack.base_layer.0 + 1);
    for (layer, shown) in layers_above_base {
        assert_eq!(
            shown.is_held_by_frame(),
            matches!(layer.content, LayerContent::Media(_))
        );
    }
}

fn page_with_nested_context_between_fills(rect_of_nested_context: IntRect) -> Page {
    let (tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0];
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(nested_context(rect_of_nested_context, 1, document), document)
        .with(fill(IntRect::new(150, 150, 200, 100), GREEN), document);
    Page::of(tree, &list)
}

fn layers_of_nested_contexts(stack: &LayerStack) -> Vec<LayerIndex> {
    (0..stack.layers().len())
        .map(LayerIndex)
        .filter(|&layer| {
            matches!(
                stack.layer(layer).identity,
                LayerIdentity::Media {
                    content: LiveContent::CompositedContext(_),
                    ..
                }
            )
        })
        .collect()
}

#[test]
fn a_window_server_shows_a_nested_context_from_a_surface_of_its_own_and_the_layers_below_it() {
    let stack = page_with_nested_context_between_fills(IntRect::new(100, 100, 200, 100))
        .planned()
        .stack;
    let composite_offsets = stack.composite_offsets(&[FloatPoint::default(); 4]);
    let window_server = WhatWindowServerShowsOfFrame {
        compositing: WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: false,
            filters_what_is_below_layers: false,
        },
        can_show_media_of_layer: &|_| false,
        can_composite_effect_of_node: &|_| true,
        can_precomposite_effect_of_node: &|_| false,
    };
    let layers_of_nested_contexts = layers_of_nested_contexts(&stack);
    assert_eq!(layers_of_nested_contexts.len(), 1);
    assert!(matches!(
        stack.layer(layers_of_nested_contexts[0]).content,
        LayerContent::OwnSurface(_)
    ));
    assert_eq!(media_layer_count(&stack), 0);
    let presentation = stack.presentation_of_layers(
        &composite_offsets,
        &stack.spaces_to_frame(&composite_offsets, |_| libgfx_rust::FloatMatrix4x4::identity()),
        &window_server,
    );
    assert!(
        presentation
            .iter()
            .all(|&shown| shown == LayerPresentation::ShownByWindowServer)
    );
}

#[test]
fn the_frame_holds_a_nested_context_that_reaches_farther_than_a_surface_of_its_own_holds() {
    let height_past_what_a_surface_holds =
        MAXIMUM_REACH_OF_NESTED_CONTEXT_SHOWN_FROM_OWN_SURFACE_IN_VIEWPORTS * VIEWPORT.height + 1;
    let stack = page_with_nested_context_between_fills(IntRect::new(100, 100, 200, height_past_what_a_surface_holds))
        .planned()
        .stack;
    let composite_offsets = stack.composite_offsets(&[FloatPoint::default(); 4]);
    let window_server = WhatWindowServerShowsOfFrame {
        compositing: WindowServerCompositing {
            shows_tiles_of_painted_layers: true,
            shows_extended_range_tiles: false,
            filters_what_is_below_layers: false,
        },
        can_show_media_of_layer: &|_| true,
        can_composite_effect_of_node: &|_| true,
        can_precomposite_effect_of_node: &|_| false,
    };
    let layers_of_nested_contexts = layers_of_nested_contexts(&stack);
    assert_eq!(layers_of_nested_contexts.len(), 1);
    let layer_of_nested_context = layers_of_nested_contexts[0];
    assert_eq!(
        stack.why_frame_holds_layer(layer_of_nested_context, &window_server),
        WhyFrameHoldsLayer::ReachesFartherThanASurfaceOfItsOwnHolds
    );
    let presentation = stack.presentation_of_layers(
        &composite_offsets,
        &stack.spaces_to_frame(&composite_offsets, |_| libgfx_rust::FloatMatrix4x4::identity()),
        &window_server,
    );
    for (index, choice) in presentation.iter().enumerate() {
        assert_eq!(choice.is_held_by_frame(), index <= layer_of_nested_context.0);
    }
}

// Scrollers get spaces shallowest first, and an animated transform that is turned away takes no space, so those
// after it still get one, however many are turned away.
#[test]
fn anchors_are_chosen_shallowest_first_and_past_candidates_that_are_turned_away() {
    let (mut tree, _, contexts) = tree_with_document_scroller(&[]);
    let document = contexts[0].spatial;
    let scrollport = IntRect::new(0, 0, 100, 100);
    let mut records = tree.compositor_scroll_table().nodes.to_vec();
    let mut scrollers_nested_in_one_another = Vec::new();
    let mut innermost_scroller = document;
    for _ in 0..9 {
        let node = scroll_node(&mut tree, innermost_scroller);
        records.push(scroll_record(node, innermost_scroller, scrollport, 300.0, false));
        scrollers_nested_in_one_another.push(node);
        innermost_scroller = node;
    }
    let scroller_in_document = scroll_node(&mut tree, document);
    records.push(scroll_record(scroller_in_document, document, scrollport, 300.0, false));
    assert!(tree.set_compositor_scroll_table(CompositorScrollTable {
        nodes: records.into(),
        ..CompositorScrollTable::default()
    }));
    let mut animations = Vec::new();
    for _ in 0..2000 {
        let node = tree.append_spatial(
            SpatialData::Transform(transform(FloatRect::new(0.0, 0.0, 10.0, 10.0))),
            document,
        );
        tree.append_effect(
            effects(1.0, CompositingAndBlendingOperator::Multiply),
            EffectNodeIndex::NONE,
            node,
            ClipNodeIndex::NONE,
        );
        animations.push(spinning(node));
    }
    let spinners: Vec<SpatialNodeIndex> = (0..3)
        .map(|_| {
            let node = tree.append_spatial(
                SpatialData::Transform(transform(FloatRect::new(0.0, 0.0, 10.0, 10.0))),
                document,
            );
            animations.push(spinning(node));
            node
        })
        .collect();
    tree.set_visual_animations(animations);

    let anchors = raster_space_anchors(
        &tree,
        &tree.compositor_scroll_table().scrollers_a_wheel_can_scroll(),
        &[],
    );
    let [first, second, third, fourth, fifth, ..] = scrollers_nested_in_one_another[..] else {
        unreachable!();
    };
    let mut expected_anchors = vec![document, first, scroller_in_document, second, third, fourth, fifth];
    expected_anchors.extend(&spinners);
    assert_eq!(anchors, expected_anchors);
    let parent_indices: Vec<usize> = RasterSpaces::spaces_at_anchors(&tree, &anchors, |_| None, |_| None, VIEWPORT)
        .iter()
        .skip(1)
        .map(|space| space.parent_index.0)
        .collect();
    assert_eq!(parent_indices, [0, 1, 1, 2, 4, 5, 6, 1, 1, 1]);
}

// A box whose will-change names a transform, inside `parent`, which LibWeb gives a transform node of that role.
fn moved_by_transform_that_will_change(
    tree: &mut VisualContextTree,
    parent: ContextRef,
    bounds: FloatRect,
    matrix: FloatMatrix4x4,
) -> ContextRef {
    let spatial = tree.append_spatial(
        SpatialData::Transform(TransformData {
            matrix,
            ..transform_that_will_change(bounds)
        }),
        parent.spatial,
    );
    ContextRef { spatial, ..parent }
}

fn raster_scales_of_animated_spaces(stack: &LayerStack) -> Vec<f32> {
    stack
        .spaces
        .iter()
        .filter_map(|space| match space.anchor_kind {
            RasterSpaceAnchorKind::AnimatedTransform { raster_scale, .. } => Some(raster_scale),
            _ => None,
        })
        .collect()
}

// The page of LibWeb's test of the nodes will-change gives boxes: each box whose transform will change is rastered in a
// space of its own at the scale of its content, and what is painted after them where they can show is above them.
#[test]
fn boxes_whose_transform_will_change_are_rastered_in_spaces_of_their_own() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let document = ContextRef {
        spatial: scroll_node(&mut tree, viewport.spatial),
        ..viewport
    };
    let identity = FloatMatrix4x4::identity();
    let transform_box =
        moved_by_transform_that_will_change(&mut tree, document, FloatRect::new(0.0, 0.0, 50.0, 50.0), identity);
    let translate_box =
        moved_by_transform_that_will_change(&mut tree, document, FloatRect::new(0.0, 50.0, 50.0, 50.0), identity);
    let opacity_box = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    let filter_box = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 200, 50, 50), GREEN), document)
        .with(fill(IntRect::new(0, 0, 50, 50), GREEN), transform_box)
        .with(fill(IntRect::new(0, 50, 50, 50), GREEN), translate_box)
        .with(fill(IntRect::new(0, 100, 50, 50), GREEN), opacity_box)
        .with(fill(IntRect::new(0, 150, 50, 50), GREEN), filter_box)
        .planned(&tree, &[]);
    assert_eq!(
        layer_lines_without_window_server(&planned),
        [
            "[L0] base space=viewport",
            "[L1] painted space=animated@s2 in viewport",
            "[L2] painted space=animated@s3 in viewport",
            "[L3] painted space=viewport",
        ]
    );
    assert_eq!(
        (0..5).map(|run| planned.stack.layer_of_run(run)).collect::<Vec<_>>(),
        [0, 1, 2, 3, 3].map(|layer| Some(LayerIndex(layer)))
    );
    assert_eq!(raster_scales_of_animated_spaces(&planned.stack), [1.0, 1.0]);
}

// A card that a page grows past its size, as a spring does, and then lets settle and shrinks.
#[test]
fn a_box_whose_transform_will_change_is_rastered_in_its_own_space_around_a_filter_of_the_page() {
    let (mut tree, viewport, document) = tree_with_document_scroll();
    let rect = IntRect::new(100, 100, 200, 100);
    let moved = moved_by_transform_that_will_change(
        &mut tree,
        document,
        rect.to_float(),
        libgfx_rust::translation_matrix(0.0, 300.0, 0.0),
    );
    let region = IntRect::new(120, 120, 60, 40);
    let glass = frosted_glass(&mut tree, moved, region);
    let spinner = spinner_in(&mut tree, viewport, FloatRect::new(700.0, 500.0, 40.0, 40.0));
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(700, 500, 40, 40), GREEN), spinner)
        .with(fill(rect, GREEN), moved)
        .with(fill(region, GREEN), glass)
        .planned(&tree, &[]);
    let space = planned.placement.runs[2].location.raster_space_index;
    assert_eq!(planned.stack.spaces[space.0].anchor, moved.spatial);
    assert_eq!(planned.placement.runs[3].location.raster_space_index, space);
    let group = planned.stack.groups().next().expect("the frame draws the filter");
    assert_eq!(
        (group.effect, group.placement.raster_space_index),
        (glass.effect, space)
    );
    // The filter spreads what the spinner draws below it by how far it reads, and nothing makes it read anywhere.
    let reach = planned.stack.reach_of_animated_content.as_deref().unwrap();
    let [animated_content] = reach else {
        panic!("the animation reaches one space: {reach:?}");
    };
    assert_eq!(animated_content.raster_space_index, RasterSpaceIndex::VIEWPORT);
    assert!(animated_content.reach.width < 200);
}

#[test]
fn a_transform_that_will_change_keeps_the_step_of_its_scale_it_was_rastered_at_while_that_suits_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = moved_by_transform_that_will_change(
        &mut tree,
        document,
        FloatRect::new(100.0, 100.0, 200.0, 200.0),
        FloatMatrix4x4::identity(),
    );
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), card);
    let storage = list.storage();
    let inputs_at = |earlier: Option<&InputsOfLayerPlan>, scale: f32| {
        let mut tree = tree.clone();
        let SpatialData::Transform(transform) = &mut tree.spatial_nodes[card.spatial.0 as usize].data else {
            unreachable!()
        };
        transform.matrix = libgfx_rust::scale_matrix(scale, scale, 1.0);
        InputsOfLayerPlan::new_after(
            earlier,
            storage.clone(),
            Arc::new(tree),
            Arc::default(),
            Arc::default(),
            &[],
            VIEWPORT,
        )
    };
    let raster_scales = |inputs: &InputsOfLayerPlan| raster_scales_of_animated_spaces(&inputs.plan().stack);
    assert_eq!(raster_scales(&inputs_at(None, 1.0)), [1.0]);
    let grown = inputs_at(None, 1.3);
    assert_eq!(raster_scales(&grown), [std::f32::consts::SQRT_2]);
    // At its size again, it needs at most half of the scale it grew to, which it keeps.
    let settled = inputs_at(Some(&grown), 1.0);
    assert_eq!(raster_scales(&settled), [std::f32::consts::SQRT_2]);
    let shrunk = inputs_at(Some(&settled), 0.4);
    assert_eq!(raster_scales(&shrunk), [0.5]);
    // A box that is shown several times its size is as sharp as one that never moved.
    assert_eq!(raster_scales(&inputs_at(None, 8.0)), [8.0]);
    assert_eq!(raster_scales(&inputs_at(None, 1000.0)), [64.0]);
}

// A panel whose transform will change, holding a spinner, and a card whose transform will change below it.
#[test]
fn a_box_whose_transform_will_change_leaves_its_space_to_an_animation_inside_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let identity = FloatMatrix4x4::identity();
    let panel =
        moved_by_transform_that_will_change(&mut tree, document, FloatRect::new(0.0, 0.0, 400.0, 400.0), identity);
    let spinner = spinner_in(&mut tree, panel, FloatRect::new(50.0, 50.0, 40.0, 40.0));
    let card =
        moved_by_transform_that_will_change(&mut tree, document, FloatRect::new(0.0, 500.0, 200.0, 100.0), identity);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 400, 400), GREEN), panel)
        .with(fill(IntRect::new(50, 50, 40, 40), GREEN), spinner)
        .with(fill(IntRect::new(0, 500, 200, 100), GREEN), card)
        .stack(&tree, &[]);
    assert_eq!(
        space_names(&stack),
        [
            "viewport".to_string(),
            "document".to_string(),
            format!("animated@s{} in document", spinner.spatial.0),
            format!("animated@s{} in document", card.spatial.0),
        ]
    );
}

// A carousel whose transform will change, holding slides whose transforms will change too.
#[test]
fn a_box_whose_transform_will_change_inside_another_is_rastered_in_the_space_of_the_outer_one() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let identity = FloatMatrix4x4::identity();
    let carousel =
        moved_by_transform_that_will_change(&mut tree, document, FloatRect::new(0.0, 0.0, 800.0, 300.0), identity);
    let slide =
        moved_by_transform_that_will_change(&mut tree, carousel, FloatRect::new(0.0, 0.0, 400.0, 300.0), identity);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 800, 300), GREEN), carousel)
        .with(fill(IntRect::new(0, 0, 400, 300), GREEN), slide)
        .stack(&tree, &[]);
    assert_eq!(
        space_names(&stack),
        [
            "viewport".to_string(),
            "document".to_string(),
            format!("animated@s{} in document", carousel.spatial.0),
        ]
    );
}

// A card that fades in as it slides up, as pages do while will-change names its opacity and transform: the compositor
// composites its opacity, so that no frame of the fade draws its tiles again.
#[test]
fn the_opacity_of_a_box_whose_transform_will_change_is_composited() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = moved_by_transform_that_will_change(
        &mut tree,
        document,
        FloatRect::new(100.0, 300.0, 200.0, 100.0),
        libgfx_rust::translation_matrix(0.0, 30.0, 0.0),
    );
    let fading_card = element_with_own_effect(&mut tree, card, document, 0.5);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 300, 200, 100), GREEN), fading_card)
        .planned(&tree, &[]);
    assert!(
        whys_of_composited_effects(&planned)
            .contains(&(fading_card.effect, WhyEffectIsComposited::ItHoldsContentInAnotherSpace))
    );
}

// More boxes whose transform will change than get spaces, before a spinner in tree order.
#[test]
fn boxes_whose_transform_will_change_take_no_space_from_an_animation() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let cards: Vec<SpatialNodeIndex> = (0..MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT)
        .map(|index| {
            let bounds = FloatRect::new(0.0, 60.0 * index as f32, 50.0, 50.0);
            moved_by_transform_that_will_change(&mut tree, document, bounds, FloatMatrix4x4::identity()).spatial
        })
        .collect();
    let spinner = spinner_in(&mut tree, document, FloatRect::new(600.0, 50.0, 40.0, 40.0));
    let anchors = animated_transform_anchors(&tree, &[]);
    assert_eq!(anchors.len(), MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT);
    assert_eq!(anchors[0], spinner.spatial);
    assert_eq!(anchors[1..], cards[..MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT - 1]);
}

fn while_the_page_keeps_changing(
    transforms: &[SpatialNodeIndex],
    effects: &[EffectNodeIndex],
) -> NodesThePageKeepsChanging {
    NodesThePageKeepsChanging {
        transforms: transforms.to_vec(),
        effects: effects.to_vec(),
        ..Default::default()
    }
}

fn set_matrix(tree: &mut VisualContextTree, node: SpatialNodeIndex, matrix: FloatMatrix4x4) {
    let SpatialData::Transform(transform) = &mut tree.spatial_nodes[node.0 as usize].data else {
        unreachable!("the node holds a transform")
    };
    transform.matrix = matrix;
}

// A card that a script moves with each step of a scroll, on a page that says nothing of it.
#[test]
fn a_box_the_page_keeps_moving_is_rastered_in_a_space_of_its_own() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 200.0, 200.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), card);
    assert_eq!(space_names(&list.stack(&tree, &[])), ["viewport", "document"]);
    let nodes = while_the_page_keeps_changing(&[card.spatial], &[]);
    let planned = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
    assert_eq!(
        space_names(&planned.stack),
        [
            "viewport".to_string(),
            "document".to_string(),
            format!("animated@s{} in document", card.spatial.0),
        ]
    );
    set_matrix(&mut tree, card.spatial, libgfx_rust::translation_matrix(0.0, 40.0, 0.0));
    let planned_after_a_step = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
    assert_eq!(planned_after_a_step.stack.spaces, planned.stack.spaces);
}

// A carousel whose transform will change around a slide that a script moves, and a list that a script moves around an
// item whose transform will change.
#[test]
fn a_box_the_page_keeps_moving_takes_its_space_before_those_it_only_says_will_move() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let identity = FloatMatrix4x4::identity();
    let bounds = FloatRect::new(0.0, 0.0, 400.0, 300.0);
    let carousel = moved_by_transform_that_will_change(&mut tree, document, bounds, identity);
    let slide = transformed_context(&mut tree, carousel, bounds);
    let moved_list = transformed_context(&mut tree, document, bounds);
    let item = moved_by_transform_that_will_change(&mut tree, moved_list, bounds, identity);
    let anchors = |transforms: &[SpatialNodeIndex]| animated_transform_anchors(&tree, transforms);
    assert_eq!(anchors(&[]), [carousel.spatial, item.spatial]);
    assert_eq!(
        anchors(&[slide.spatial, moved_list.spatial]),
        [slide.spatial, moved_list.spatial]
    );
}

#[test]
fn a_box_the_page_keeps_moving_leaves_the_boxes_around_it_their_spaces_where_it_gets_none() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = FloatRect::new(0.0, 0.0, 400.0, 300.0);
    let carousel = moved_by_transform_that_will_change(&mut tree, document, bounds, FloatMatrix4x4::identity());
    let slide_turned_out_of_plane = transformed_context(&mut tree, carousel, bounds);
    set_matrix(
        &mut tree,
        slide_turned_out_of_plane.spatial,
        libgfx_rust::perspective_matrix(500.0),
    );
    let badge_under_perspective = transformed_context(&mut tree, slide_turned_out_of_plane, bounds);
    assert_eq!(
        animated_transform_anchors(&tree, &[badge_under_perspective.spatial]),
        [carousel.spatial]
    );
    assert_eq!(
        animated_transform_anchors(&tree, &[slide_turned_out_of_plane.spatial]),
        [carousel.spatial]
    );
}

// More boxes whose transform will change than get spaces, before one that a script moves in tree order.
#[test]
fn boxes_whose_transform_will_change_take_no_space_from_a_box_the_page_keeps_moving() {
    let (mut tree, _, document) = tree_with_document_scroll();
    for index in 0..MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT {
        let bounds = FloatRect::new(0.0, 60.0 * index as f32, 50.0, 50.0);
        moved_by_transform_that_will_change(&mut tree, document, bounds, FloatMatrix4x4::identity());
    }
    let moved = transformed_context(&mut tree, document, FloatRect::new(600.0, 50.0, 40.0, 40.0));
    let anchors = animated_transform_anchors(&tree, &[moved.spatial]);
    assert_eq!(anchors.len(), MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT);
    assert_eq!(anchors[0], moved.spatial);
}

// A stage that a script moves with a card in it that it moves too, and a badge on the card that the compositor animates.
#[test]
fn a_box_the_page_keeps_moving_gets_a_space_inside_another_and_around_one_the_compositor_animates() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = FloatRect::new(100.0, 100.0, 300.0, 300.0);
    let stage = transformed_context(&mut tree, document, bounds);
    let card = transformed_context(&mut tree, stage, bounds);
    let badge = transformed_context(&mut tree, card, bounds);
    let in_badge = transformed_context(&mut tree, badge, bounds);
    // A hint gives no box in what moves a space.
    moved_by_transform_that_will_change(&mut tree, card, bounds, FloatMatrix4x4::identity());
    tree.set_visual_animations(vec![spinning(badge.spatial)]);
    let anchors = |transforms: &[SpatialNodeIndex]| animated_transform_anchors(&tree, transforms);
    assert_eq!(
        anchors(&[stage.spatial, card.spatial, in_badge.spatial]),
        [stage.spatial, card.spatial, badge.spatial]
    );
    assert_eq!(anchors(&[card.spatial]), [card.spatial, badge.spatial]);
    assert_eq!(anchors(&[stage.spatial]), [stage.spatial, badge.spatial]);
}

// Boxes that the compositor animates take their spaces first, and yet each space comes after the one it is in.
#[test]
fn boxes_the_compositor_animates_take_their_spaces_before_the_boxes_around_them_do() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = FloatRect::new(0.0, 0.0, 400.0, 300.0);
    let stages: Vec<ContextRef> = (0..MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT)
        .map(|_| transformed_context(&mut tree, document, bounds))
        .collect();
    let spinners: Vec<ContextRef> = stages
        .iter()
        .map(|&stage| transformed_context(&mut tree, stage, bounds))
        .collect();
    let anchors_with_spinners_running_in = |stage_count: usize| {
        let mut tree = tree.clone();
        let spinning = spinners[..stage_count].iter().map(|spinner| spinning(spinner.spatial));
        tree.set_visual_animations(spinning.collect());
        let moving: Vec<SpatialNodeIndex> = stages[..stage_count].iter().map(|stage| stage.spatial).collect();
        animated_transform_anchors(&tree, &moving)
    };
    assert_eq!(
        anchors_with_spinners_running_in(2),
        [
            stages[0].spatial,
            spinners[0].spatial,
            stages[1].spatial,
            spinners[1].spatial
        ]
    );
    let of_all = anchors_with_spinners_running_in(MAXIMUM_ANIMATED_TRANSFORM_SPACE_COUNT);
    let of_spinners: Vec<SpatialNodeIndex> = spinners.iter().map(|spinner| spinner.spatial).collect();
    assert_eq!(of_all, of_spinners);
}

// A stage that a script moves around a card that it moves too, with a caption that the stage paints after the card, and
// a footer that the page paints after the stage.
#[test]
fn boxes_the_page_keeps_moving_inside_others_are_rastered_in_spaces_inside_theirs() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds_of_page = IntRect::new(0, 0, 800, 2600);
    let bounds_of_stage = IntRect::new(100, 100, 400, 400);
    let bounds_of_card = IntRect::new(150, 150, 100, 100);
    let stage = transformed_context(&mut tree, document, bounds_of_stage.to_float());
    let card = transformed_context(&mut tree, stage, bounds_of_card.to_float());
    let list = ListOfOneChunk::default()
        .with(fill(bounds_of_page, GREEN), document)
        .with(fill(bounds_of_stage, GREEN), stage)
        .with(fill(bounds_of_card, GREEN), card)
        .with(fill(IntRect::new(150, 260, 100, 20), GREEN), stage)
        .with(fill(IntRect::new(100, 510, 400, 50), GREEN), document);
    let nodes = while_the_page_keeps_changing(&[stage.spatial, card.spatial], &[]);
    let planned = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
    let (of_stage, of_card) = (
        format!("animated@s{} in document", stage.spatial.0),
        format!(
            "animated@s{} in animated@s{} in document",
            card.spatial.0, stage.spatial.0
        ),
    );
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document".to_string(),
            format!("painted {of_stage}"),
            format!("painted {of_card}"),
            format!("painted {of_stage}"),
            "painted document".to_string(),
        ]
    );
    // The script can take the card as far as the leeway from where it is in the stage, and the stage with it, as far as
    // the page goes.
    let leeway = LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS;
    let swept = |space: usize| planned.stack.swept_reach_in_parent_space_by_space_index[space].unwrap();
    let swept_by_card = bounds_of_card.inflated_edges(leeway, leeway, leeway, leeway);
    let swept_by_stage = bounds_of_stage
        .united(swept_by_card)
        .inflated_edges(leeway, leeway, leeway, leeway)
        .intersected(bounds_of_page);
    assert!(swept(3).contains_rect(swept_by_card), "{:?}", swept(3));
    assert!(swept(2).contains_rect(swept_by_stage), "{:?}", swept(2));

    // No step that the script takes the two by changes the spaces or the layers.
    set_matrix(
        &mut tree,
        stage.spatial,
        libgfx_rust::translation_matrix(0.0, 40.0, 0.0),
    );
    set_matrix(
        &mut tree,
        card.spatial,
        libgfx_rust::translation_matrix(30.0, -10.0, 0.0),
    );
    let planned_after_a_step = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
    assert_eq!(planned_after_a_step.stack.spaces, planned.stack.spaces);
    assert_eq!(layer_kinds(&planned_after_a_step.stack), layer_kinds(&planned.stack));
}

fn while_the_page_keeps_changing_clips(clips: &[ContextRef]) -> NodesThePageKeepsChanging {
    NodesThePageKeepsChanging {
        clips: clips.iter().map(|clipped| clipped.clip).collect(),
        ..Default::default()
    }
}

fn clip_to_path_around(rect: FloatRect) -> ClipNodeData {
    let mut path = Path::new();
    path.move_to(FloatPoint { x: rect.x, y: rect.y });
    for (x, y) in [
        (rect.right(), rect.y),
        (rect.right(), rect.bottom()),
        (rect.x, rect.bottom()),
    ] {
        path.line_to(FloatPoint { x, y });
    }
    path.close();
    ClipNodeData::Path(ClipPathData {
        path: Arc::new(path),
        bounding_rect: libgfx_rust::enclosing_int_rect(rect),
        fill_rule: WindingRule::Nonzero,
    })
}

fn clip_to_rect(rect: FloatRect) -> ClipNodeData {
    ClipNodeData::Rect(crate::visual_context::ClipData {
        rect,
        corner_radii: Default::default(),
        mode: crate::display_list::commands::ClipMode::Intersect,
    })
}

fn set_clip(tree: &mut VisualContextTree, clipped: ContextRef, data: ClipNodeData) {
    let node = &mut tree.clip_nodes[clipped.clip.0 as usize];
    *node = ClipNode::new(data, node.parent, node.spatial);
}

// A section that a script clips closer to the edges of the page with each step of a scroll, to a rect or to a path, and
// a footer over its end.
#[test]
fn what_is_inside_a_clip_the_page_keeps_changing_is_rastered_without_the_clip_in_a_space_of_its_own() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds_of_page = IntRect::new(0, 0, 800, 2600);
    let bounds_of_section = IntRect::new(0, 200, 800, 1000);
    let section = clipped_context(&mut tree, document, bounds_of_section, Default::default());
    let picture_larger_than_the_page = IntRect::new(-100, -100, 1200, 3000);
    let list = ListOfOneChunk::default()
        .with(fill(bounds_of_page, GREEN), document)
        .with(fill(picture_larger_than_the_page, GREEN), section)
        .with(fill(IntRect::new(0, 1100, 800, 200), GREEN), document);
    assert_eq!(layer_kinds(&list.stack(&tree, &[])), ["base document"]);

    let nodes = while_the_page_keeps_changing_clips(&[section]);
    let planned = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document".to_string(),
            format!("painted clip@c{} in document", section.clip.0),
            "painted document".to_string(),
        ]
    );
    let (document_space, space_of_section) = (RasterSpaceIndex(1), RasterSpaceIndex(2));
    let layer_of_section = |stack: &LayerStack| {
        let layer = stack.layer(LayerIndex(1));
        (layer.identity, layer.reach, layer.placement.composite_clips.to_vec())
    };
    let (identity, reach, composite_clips) = layer_of_section(&planned.stack);
    assert_eq!(reach, bounds_of_page);
    assert_eq!(
        composite_clips,
        [CompositeClip {
            raster_space_index: document_space,
            spreading_filters_around: 0,
            rect: bounds_of_section,
            corner_radii: Default::default(),
            path: None,
            node_the_page_keeps_changing: Some(section.clip),
        }]
    );
    // It moves with the document.
    let offsets = [FloatPoint { x: 0.0, y: 0.0 }, FloatPoint { x: 0.0, y: -300.0 }];
    let composite_offsets = planned.stack.composite_offsets(&offsets);
    assert_eq!(composite_offsets[space_of_section.0], IntPoint { x: 0, y: -300 });
    assert_eq!(
        composite_offsets[space_of_section.0],
        composite_offsets[document_space.0]
    );

    // What the clip leaves of the section is all that a step of the script changes.
    let rounded = |rect: IntRect| {
        ClipNodeData::Rect(crate::visual_context::ClipData {
            rect: rect.to_float(),
            corner_radii: CornerRadii::uniform(28),
            mode: crate::display_list::commands::ClipMode::Intersect,
        })
    };
    let bounds_after_a_step = bounds_of_section.inflated_edges(0, -28, -28, -28);
    for clip_after_a_step in [
        rounded(bounds_after_a_step),
        clip_to_path_around(bounds_after_a_step.to_float()),
    ] {
        let clips_to_path = matches!(clip_after_a_step, ClipNodeData::Path(_));
        set_clip(&mut tree, section, clip_after_a_step);
        let planned_after_a_step = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
        assert_eq!(planned_after_a_step.stack.spaces, planned.stack.spaces);
        let (identity_after_a_step, reach_after_a_step, composite_clips) =
            layer_of_section(&planned_after_a_step.stack);
        assert_eq!((identity_after_a_step, reach_after_a_step), (identity, reach));
        assert_eq!(composite_clips.len(), 1);
        assert_eq!(composite_clips[0].rect, bounds_after_a_step);
        assert_eq!(composite_clips[0].path.is_some(), clips_to_path);
        assert_eq!(composite_clips[0].is_rounded(), !clips_to_path);
    }
}

// A stage that a script clips, around a panel that it clips too, with a picture in the stage and a button in the panel
// that sticks to the top of the viewport and holds a label that the script clips as well.
#[test]
fn spaces_inside_clips_the_page_keeps_changing_are_in_those_of_the_clips_around_them() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds_of_stage = IntRect::new(0, 200, 800, 1000);
    let bounds_of_panel = IntRect::new(100, 400, 400, 600);
    let stage = clipped_context(&mut tree, document, bounds_of_stage, Default::default());
    let held = clipped_context(&mut tree, stage, bounds_of_stage, Default::default());
    let panel = clipped_context(&mut tree, held, bounds_of_panel, Default::default());
    let button = ContextRef {
        spatial: tree.append_spatial(
            SpatialData::Sticky(box_sticking_to_top_of_document(document.spatial, 400.0, 50.0)),
            document.spatial,
        ),
        ..panel
    };
    let bounds_of_label = IntRect::new(110, 410, 100, 30);
    let label = clipped_context(&mut tree, button, bounds_of_label, Default::default());
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(bounds_of_stage, GREEN), held)
        .with(fill(bounds_of_panel, GREEN), panel)
        .with(fill(IntRect::new(100, 400, 200, 50), GREEN), button)
        .with(fill(bounds_of_label, GREEN), label)
        .planned_while_the_page_keeps_changing(
            &while_the_page_keeps_changing_clips(&[label, panel, stage]),
            &tree,
            &[],
        );
    let (of_stage, of_panel) = (
        format!("clip@c{} in document", stage.clip.0),
        format!("clip@c{} in clip@c{} in document", panel.clip.0, stage.clip.0),
    );
    let of_button = format!("sticky@s{} in document", button.spatial.0);
    let of_label = format!("clip@c{} in {of_button}", label.clip.0);
    assert_eq!(
        space_names(&planned.stack),
        [
            "viewport".to_string(),
            "document".to_string(),
            of_button.clone(),
            of_stage.clone(),
            of_panel.clone(),
            of_label.clone(),
        ]
    );
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document".to_string(),
            format!("painted {of_stage}"),
            format!("painted {of_panel}"),
            format!("painted {of_button}"),
            format!("painted {of_label}"),
        ]
    );
    let identities: std::collections::HashSet<u64> = planned.stack.spaces.iter().map(|space| space.identity).collect();
    assert_eq!(identities.len(), planned.stack.spaces.len());
    let clips_of_layer = |layer: usize| -> Vec<(usize, IntRect, Option<ClipNodeIndex>)> {
        let layer = planned.stack.layer(LayerIndex(layer));
        (layer.placement.composite_clips.iter())
            .map(|clip| (clip.raster_space_index.0, clip.rect, clip.node_the_page_keeps_changing))
            .collect()
    };
    let (document_space, space_of_button, space_of_stage) = (1, 2, 3);
    assert_eq!(clips_of_layer(1), [(document_space, bounds_of_stage, Some(stage.clip))]);
    // The clip that the script leaves alone is drawn in the tiles of the panel.
    assert_eq!(
        clips_of_layer(2),
        [
            (document_space, bounds_of_stage, Some(stage.clip)),
            (space_of_stage, bounds_of_panel, Some(panel.clip)),
        ]
    );
    let clips_around_button = [
        (document_space, bounds_of_stage, None),
        (document_space, bounds_of_panel, Some(panel.clip)),
        (document_space, bounds_of_stage, Some(stage.clip)),
    ];
    assert_eq!(clips_of_layer(3), clips_around_button);
    let clip_of_label = (space_of_button, bounds_of_label, Some(label.clip));
    assert_eq!(clips_of_layer(4), [&clips_around_button[..], &[clip_of_label]].concat());
}

// A button that sticks to the top of the viewport, inside one of two clips that a script changes.
#[test]
fn a_layer_inside_a_clip_the_page_keeps_changing_is_named_by_the_clip() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = IntRect::new(0, 200, 800, 1000);
    let sections = [0, 1].map(|_| clipped_context(&mut tree, document, bounds, Default::default()));
    let button = tree.append_spatial(
        SpatialData::Sticky(box_sticking_to_top_of_document(document.spatial, 400.0, 50.0)),
        document.spatial,
    );
    let identities = sections.map(|section| {
        let in_button = ContextRef {
            spatial: button,
            ..section
        };
        let planned = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(fill(IntRect::new(100, 400, 200, 50), GREEN), in_button)
            .planned_while_the_page_keeps_changing(&while_the_page_keeps_changing_clips(&sections), &tree, &[]);
        assert_eq!(
            layer_kinds(&planned.stack),
            [
                "base document".to_string(),
                format!("painted sticky@s{} in document", button.0)
            ]
        );
        planned.stack.layer(LayerIndex(1)).identity
    });
    assert_ne!(identities[0], identities[1]);
}

// Clips that a frame cannot composite rasters within: one between device pixels, one in a box that turns, and one of a
// box that the page moves.
#[test]
fn a_clip_the_page_keeps_changing_is_drawn_in_tiles_where_no_frame_can_composite_within_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = FloatRect::new(100.0, 100.0, 300.0, 300.0);
    let between_pixels = clipped_context(&mut tree, document, IntRect::new(0, 0, 100, 100), Default::default());
    set_clip(
        &mut tree,
        between_pixels,
        clip_to_rect(FloatRect::new(0.0, 0.0, 100.5, 100.0)),
    );
    let spinner = spinner_in(&mut tree, document, bounds);
    let in_spinner = clipped_context(&mut tree, spinner, IntRect::new(100, 100, 50, 50), Default::default());
    let moved = transformed_context(&mut tree, document, bounds);
    let in_moved_box = clipped_context(&mut tree, moved, IntRect::new(100, 100, 50, 50), Default::default());
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 100, 100), GREEN), between_pixels)
        .with(fill(IntRect::new(100, 100, 300, 300), GREEN), in_spinner)
        .with(fill(IntRect::new(100, 100, 300, 300), GREEN), in_moved_box)
        .planned_while_the_page_keeps_changing(
            &NodesThePageKeepsChanging {
                transforms: vec![moved.spatial],
                ..while_the_page_keeps_changing_clips(&[between_pixels, in_spinner, in_moved_box])
            },
            &tree,
            &[],
        );
    let (of_spinner, of_moved_box) = (
        format!("animated@s{} in document", spinner.spatial.0),
        format!("animated@s{} in document", moved.spatial.0),
    );
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document".to_string(),
            format!("painted {of_spinner}"),
            format!("painted {of_moved_box}"),
        ]
    );
    // The clip between pixels gets to whole ones as the script goes on.
    assert_eq!(
        space_names(&planned.stack),
        [
            "viewport".to_string(),
            "document".to_string(),
            of_spinner,
            of_moved_box,
            format!("clip@c{} in document", between_pixels.clip.0),
        ]
    );
}

// A section that a script clips, with a picture that is faded in it, and one that is faded with the clip.
#[test]
fn an_effect_inside_a_clip_the_page_keeps_changing_is_drawn_in_the_tiles_of_the_space_inside_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = IntRect::new(0, 200, 800, 600);
    let faded_with_clip = tree.append_effect_node_under(document, effects(0.5, CompositingAndBlendingOperator::Normal));
    let section = clipped_context(&mut tree, document, bounds, Default::default());
    let faded_in_clip = tree.append_effect_node_under(section, effects(0.5, CompositingAndBlendingOperator::Normal));
    let clipped_in_effect = clipped_context(&mut tree, faded_with_clip, bounds, Default::default());
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(bounds, GREEN), section)
        .with(fill(bounds, GREEN), faded_in_clip)
        .with(fill(bounds, GREEN), clipped_in_effect)
        .planned_while_the_page_keeps_changing(
            &while_the_page_keeps_changing_clips(&[section, clipped_in_effect]),
            &tree,
            &[],
        );
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document".to_string(),
            format!("painted clip@c{} in document", section.clip.0),
            format!("painted clip@c{} in document", clipped_in_effect.clip.0),
        ]
    );
    assert_eq!(
        whys_of_composited_effects(&planned),
        [(
            faded_with_clip.effect,
            WhyEffectIsComposited::ItHoldsContentInAnotherSpace
        )]
    );
}

// A frame composites a raster within rects that it scrolls or holds, and a clip of a box that moves is none of them.
#[test]
fn a_clip_of_a_box_the_page_keeps_moving_keeps_what_moves_inside_it_in_the_tiles_of_the_box() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds_of_stage = IntRect::new(100, 100, 400, 400);
    let bounds_of_card = IntRect::new(150, 150, 100, 100);
    let stage = transformed_context(&mut tree, document, bounds_of_stage.to_float());
    let clipped = clipped_context(&mut tree, stage, bounds_of_stage, Default::default());
    let card = transformed_context(&mut tree, clipped, bounds_of_card.to_float());
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(bounds_of_stage, GREEN), stage)
        .with(fill(bounds_of_card, GREEN), card)
        .planned_while_the_page_keeps_changing(
            &while_the_page_keeps_changing(&[stage.spatial, card.spatial], &[]),
            &tree,
            &[],
        );
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document".to_string(),
            format!("painted animated@s{} in document", stage.spatial.0),
        ]
    );
}

// A scroll area that nobody scrolls is painted with what is around it, in the box that the page moves.
#[test]
fn a_box_the_page_keeps_moving_around_another_with_a_scroll_area_has_layers_for_both() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds_of_card = IntRect::new(150, 150, 100, 100);
    let stage = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 400.0, 400.0));
    let card = transformed_context(&mut tree, stage, bounds_of_card.to_float());
    let scrollport = clipped_context(&mut tree, card, bounds_of_card, Default::default());
    let in_scroll_area = ContextRef {
        spatial: scroll_node(&mut tree, scrollport.spatial),
        ..scrollport
    };
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 400, 400), GREEN), stage)
        .with(fill(bounds_of_card, GREEN), card)
        .with(fill(IntRect::new(150, 150, 100, 900), GREEN), in_scroll_area)
        .planned_while_the_page_keeps_changing(
            &while_the_page_keeps_changing(&[stage.spatial, card.spatial], &[]),
            &tree,
            &[],
        );
    let of_stage = format!("animated@s{} in document", stage.spatial.0);
    assert_eq!(
        layer_kinds(&planned.stack),
        [
            "base document".to_string(),
            format!("painted {of_stage}"),
            format!("painted animated@s{} in {of_stage}", card.spatial.0),
        ]
    );
    assert_eq!(planned.placement.animations_without_layers, []);
}

// An element in a card in a stage, both moved by a script, blends with a group, which is either in the stage or around it.
#[test]
fn what_blends_with_a_group_is_drawn_in_the_space_that_the_group_is_in() {
    for group_is_in_stage in [true, false] {
        let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
        let translucent = || effects(0.9, CompositingAndBlendingOperator::Normal);
        let around_stage = if group_is_in_stage {
            viewport
        } else {
            tree.append_effect_node_under(viewport, translucent())
        };
        let stage = transformed_context(&mut tree, around_stage, FloatRect::new(0.0, 0.0, 200.0, 200.0));
        let around_card = if group_is_in_stage {
            tree.append_effect_node_under(stage, translucent())
        } else {
            stage
        };
        let card = transformed_context(&mut tree, around_card, ELEMENT.to_float());
        let blending = tree.append_effect_node_under(card, effects(1.0, CompositingAndBlendingOperator::Multiply));
        let planned = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), around_stage)
            .with(fill(IntRect::new(0, 0, 200, 200), GREEN), around_card)
            .with(fill(ELEMENT, GREEN), blending)
            .planned_while_the_page_keeps_changing(
                &while_the_page_keeps_changing(&[stage.spatial, card.spatial], &[]),
                &tree,
                &[],
            );
        let holding_reader: &[ContextRef] = if group_is_in_stage { &[card] } else { &[card, stage] };
        let without_layers: Vec<_> = holding_reader
            .iter()
            .map(|holding| {
                (
                    AnimatedNode::Transform(holding.spatial),
                    WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt,
                )
            })
            .collect();
        assert_eq!(planned.placement.animations_without_layers, without_layers);
        let space_of_reader = if group_is_in_stage {
            RasterSpaceIndex(1)
        } else {
            RasterSpaceIndex::VIEWPORT
        };
        assert_eq!(planned.placement.runs[2].location.raster_space_index, space_of_reader);
    }
}

// A stage that a script moves around a badge that the compositor slides.
#[test]
fn what_the_compositor_animates_in_a_box_the_page_keeps_moving_reaches_wherever_the_two_take_it() {
    let (mut tree, viewport) = tree_with_root_isolation_effect(1.0);
    let stage = transformed_context(&mut tree, viewport, FloatRect::new(100.0, 100.0, 400.0, 400.0));
    let bounds_of_badge = IntRect::new(150, 150, 20, 20);
    let badge = transformed_context(&mut tree, stage, bounds_of_badge.to_float());
    tree.set_visual_animations(vec![sliding(badge.spatial)]);
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(100, 100, 400, 400), GREEN), stage)
        .with(fill(bounds_of_badge, GREEN), badge)
        .planned_while_the_page_keeps_changing(&while_the_page_keeps_changing(&[stage.spatial], &[]), &tree, &[]);
    let stack = &planned.stack;
    assert_eq!(space_names(stack).len(), 3);
    let [animated] = stack.reach_of_animated_content.as_deref().expect("the reach is known") else {
        panic!("{:?}", stack.reach_of_animated_content);
    };
    assert_eq!(animated.raster_space_index, RasterSpaceIndex::VIEWPORT);
    let leeway = LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS;
    let slid_by_compositor = bounds_of_badge.united(bounds_of_badge.translated(300, 0));
    let taken_by_both = slid_by_compositor.inflated_edges(leeway, leeway, leeway, leeway);
    assert!(
        animated.reach.contains_rect(taken_by_both.intersected(VIEWPORT)),
        "{:?}",
        animated.reach
    );

    // So does the window server take the layer of the badge to be anywhere there.
    let offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
    let layer_of_badge = stack.layer_of_run(1).expect("the badge has a layer");
    let reach_of_layer = stack.reach_of_layer_in_viewport(
        layer_of_badge,
        &stack.composite_offsets(&offsets),
        &spaces_to_frame(stack, &tree, &offsets),
    );
    assert!(
        reach_of_layer.contains_rect(taken_by_both.intersected(VIEWPORT)),
        "{reach_of_layer:?}"
    );
}

// A blur of what is within a clip of its own.
fn blurred_within(tree: &mut VisualContextTree, parent: ContextRef, bounds_of_clip: IntRect) -> ContextRef {
    let clipped = clipped_context(tree, parent, bounds_of_clip, Default::default());
    let filter = libgfx_rust::filter::Filter::blur(4.0, 4.0, None).serialize();
    element_with_filter(tree, clipped, Some(Arc::new(filter)))
}

// The inside of a box that sticks to the top of the viewport, in a stage of the document that clips it, so that the
// frame clips the raster of the box to the stage.
fn stuck_in_stage(tree: &mut VisualContextTree, parent: ContextRef, bounds_of_stage: IntRect) -> ContextRef {
    let stage = clipped_context(tree, parent, bounds_of_stage, Default::default());
    let IntRect { y, height, .. } = bounds_of_stage;
    let sticky_box = SpatialData::Sticky(box_sticking_to_top_of_document(parent.spatial, y as f32, height as f32));
    ContextRef {
        spatial: tree.append_spatial(sticky_box, parent.spatial),
        ..stage
    }
}

// How far the filter of `effect` reads in device pixels, where nothing scales the page.
fn read_reach_of_filter_of(tree: &VisualContextTree, effect: EffectNodeIndex) -> i32 {
    let EffectNodeData::Effects(effects) = &tree.effect_nodes[effect.0 as usize].data else {
        unreachable!("only an element is filtered")
    };
    let filter = effects.filter.as_ref().expect("the element has a filter");
    composited_filter_read_reach_in_device_pixels(filter, &FloatMatrix4x4::identity())
}

fn rects_of(clips: &[CompositeClip]) -> Vec<IntRect> {
    clips.iter().map(|clip| clip.rect).collect()
}

// The clip of the layer of a run before the page is scrolled, with each filter reading as far as `read_reach`.
fn clip_of_layer_of_run_as_far_as_filters_read(stack: &LayerStack, run_index: usize, read_reach: i32) -> IntRect {
    let layer_index = stack.layer_of_run(run_index).expect("the run has a layer");
    let composite_offsets = vec![IntPoint::default(); stack.spaces.len()];
    let read_reaches = stack.read_reaches_of_composited_filters(|_| read_reach);
    stack
        .composite_clip_of_layer_in_viewport(layer_index, &composite_offsets, &read_reaches)
        .expect("the frame clips the layer")
}

const BOUNDS_OF_BLURRED_SECTION: IntRect = IntRect::new(100, 100, 400, 300);

#[test]
fn a_layer_tells_the_clips_inside_the_effect_around_it_from_those_the_effect_is_composited_within() {
    let bounds_of_section = BOUNDS_OF_BLURRED_SECTION;
    let bounds_of_stage = IntRect::new(150, 350, 200, 200);
    let (mut tree, _, document) = tree_with_document_scroll();
    let blurred = blurred_within(&mut tree, document, bounds_of_section);
    let stuck = stuck_in_stage(&mut tree, blurred, bounds_of_stage);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 350, 800, 200), GREEN), stuck);
    let stack = list.stack(&tree, &[]);
    let groups: Vec<_> = stack.groups().collect();
    let [group] = groups[..] else {
        panic!("{} groups", groups.len());
    };
    assert_eq!(group.effect, blurred.effect);
    let layer = stack.layer(stack.layer_of_run(1).expect("the box has a layer"));
    let clips = &layer.placement.composite_clips;
    assert_eq!(rects_of(clips), [bounds_of_section, bounds_of_stage]);
    assert_eq!(
        clips
            .iter()
            .map(|clip| clip.spreading_filters_around)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    assert_eq!(rects_of(layer.composite_clips_inside_effect), [bounds_of_stage]);

    // The section shows what the blur spreads into it from the part of the stage below it.
    let read_reach = read_reach_of_filter_of(&tree, blurred.effect);
    assert_eq!(
        clip_of_layer_of_run_as_far_as_filters_read(&stack, 1, 0),
        bounds_of_stage.intersected(bounds_of_section)
    );
    assert_eq!(
        clip_of_layer_of_run_as_far_as_filters_read(&stack, 1, read_reach),
        IntRect::new(150, 350, 200, 50 + read_reach)
    );
    // The blur spreads the box past the stage, which clips the box alone.
    let Reach::Within(reach_of_group) = group.reach else {
        panic!("{:?}", group.reach);
    };
    let spread = bounds_of_stage.inflated_edges(read_reach, read_reach, read_reach, read_reach);
    let shown = spread.intersected(bounds_of_section);
    assert!(reach_of_group.contains_rect(shown), "{reach_of_group:?}");
    let offsets = vec![FloatPoint::default(); tree.spatial_nodes.len()];
    let reach_of_layer = stack.reach_of_layer_in_viewport(
        stack.layer_of_run(1).expect("the box has a layer"),
        &stack.composite_offsets(&offsets),
        &spaces_to_frame(&stack, &tree, &offsets),
    );
    assert!(reach_of_layer.contains_rect(shown), "{reach_of_layer:?}");
    assert!(bounds_of_section.contains_rect(reach_of_layer), "{reach_of_layer:?}");
}

// The stage is right below the section, and shares nothing with it.
#[test]
fn a_blur_reads_what_a_clip_inside_it_shows_beside_the_clip_it_is_composited_within() {
    let bounds_of_stage = IntRect::new(150, 402, 200, 200);
    let (mut tree, _, document) = tree_with_document_scroll();
    let blurred = blurred_within(&mut tree, document, BOUNDS_OF_BLURRED_SECTION);
    let stuck = stuck_in_stage(&mut tree, blurred, bounds_of_stage);
    let faded = tree.append_effect_node_under(stuck, effects(0.5, CompositingAndBlendingOperator::Normal));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(BOUNDS_OF_BLURRED_SECTION, GREEN), blurred)
        .with(fill(bounds_of_stage, GREEN), stuck)
        .with(fill(IntRect::new(100, 380, 400, 40), GREEN), blurred)
        .with(canvas(bounds_of_stage, 1), faded);
    let stack = list.stack(&tree, &[]);
    let part_read = IntRect::new(150, 402, 200, 10);
    assert_eq!(clip_of_layer_of_run_as_far_as_filters_read(&stack, 2, 12), part_read);
    let groups: Vec<_> = stack.groups().collect();
    let [group_of_section, group_of_canvas] = groups[..] else {
        panic!("{} groups", groups.len());
    };
    let right_above_stage = IntRect::new(150, 392, 200, 8);
    assert!(
        matches!(group_of_section.reach, Reach::Within(reach) if reach.contains_rect(right_above_stage)),
        "{:?}",
        group_of_section.reach
    );

    // What is painted over the box is above its layer.
    let layers = [1, 2, 3].map(|run| stack.layer_of_run(run).expect("it has a layer"));
    assert!(layers.is_sorted_by(|below, above| below < above), "{layers:?}");

    // A group inside the blur shows there as well.
    assert_eq!(group_of_canvas.effect, faded.effect);
    assert!(
        matches!(group_of_canvas.reach, Reach::Within(reach) if reach.contains_rect(part_read)),
        "{:?}",
        group_of_canvas.reach
    );
    let composite_offsets = vec![IntPoint::default(); stack.spaces.len()];
    assert_eq!(
        stack.composite_clip_of_group_in_viewport(
            group_of_canvas.group_index,
            &composite_offsets,
            &stack.read_reaches_of_composited_filters(|effect| if effect == blurred.effect { 12 } else { 0 })
        ),
        Some(part_read)
    );
}

// Two stages that show the same of the section, one of which reaches farther below it.
#[test]
fn what_a_blur_reads_through_clips_that_differ_past_the_clip_around_it_is_in_layers_of_its_own() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let blurred = blurred_within(&mut tree, document, BOUNDS_OF_BLURRED_SECTION);
    let (bounds_of_stage, bounds_of_lower_stage) = (IntRect::new(150, 300, 200, 102), IntRect::new(150, 300, 200, 110));
    let stuck = stuck_in_stage(&mut tree, blurred, bounds_of_stage);
    let stuck_in_lower_stage = ContextRef {
        clip: clipped_context(&mut tree, blurred, bounds_of_lower_stage, Default::default()).clip,
        ..stuck
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(bounds_of_lower_stage, GREEN), stuck)
        .with(fill(bounds_of_lower_stage, GREEN), stuck_in_lower_stage)
        .stack(&tree, &[]);
    let clips_of_layer_of_run = |run| {
        let layer = stack.layer(stack.layer_of_run(run).expect("the box has a layer"));
        rects_of(layer.composite_clips_inside_effect)
    };
    assert_eq!(clips_of_layer_of_run(1), [bounds_of_stage]);
    assert_eq!(clips_of_layer_of_run(2), [bounds_of_lower_stage]);
}

// A stage above a section that is right below another, both blurred: the upper one shows what its blur spreads from the
// lower one of what the blur of that spreads from the stage.
#[test]
fn each_blur_reads_past_the_clips_between_it_and_the_blur_around_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let blurred = blurred_within(&mut tree, document, BOUNDS_OF_BLURRED_SECTION);
    let bounds_of_inner_section = IntRect::new(100, 402, 400, 100);
    let blurred_twice = blurred_within(&mut tree, blurred, bounds_of_inner_section);
    let bounds_of_stage = IntRect::new(150, 380, 200, 20);
    let stuck = stuck_in_stage(&mut tree, blurred_twice, bounds_of_stage);
    let bounds_of_lower_stage = IntRect::new(400, 402, 50, 100);
    let stuck_in_lower_stage = stuck_in_stage(&mut tree, blurred_twice, bounds_of_lower_stage);
    let stuck_in_no_stage = ContextRef {
        clip: blurred_twice.clip,
        ..stuck
    };
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(bounds_of_stage, GREEN), stuck)
        .with(fill(bounds_of_lower_stage, GREEN), stuck_in_lower_stage)
        .with(fill(bounds_of_inner_section, GREEN), stuck_in_no_stage)
        .stack(&tree, &[]);
    let layer = stack.layer(stack.layer_of_run(1).expect("the box has a layer"));
    let clips = &layer.placement.composite_clips;
    assert_eq!(
        rects_of(clips),
        [BOUNDS_OF_BLURRED_SECTION, bounds_of_inner_section, bounds_of_stage]
    );
    assert_eq!(layer.composite_clips_inside_effect, &clips[2..]);
    // The outer blur reads the inner section down to 412, for which the inner one reads from 390 to 424.
    assert_eq!(
        [1, 2].map(|run| clip_of_layer_of_run_as_far_as_filters_read(&stack, run, 12)),
        [IntRect::new(150, 390, 200, 10), IntRect::new(400, 402, 50, 22)]
    );
    // An outer blur that reads one pixel past its section reads nothing of the inner one, two pixels below.
    assert!(clip_of_layer_of_run_as_far_as_filters_read(&stack, 3, 1).is_empty());
    let groups: Vec<_> = stack.groups().collect();
    let [outer, inner] = groups[..] else {
        panic!("{} groups", groups.len());
    };
    let read_of_inner_section = IntRect::new(150, 402, 200, 8);
    let shown_of_outer_section = IntRect::new(150, 392, 200, 8);
    for (group, rect) in [(inner, read_of_inner_section), (outer, shown_of_outer_section)] {
        assert!(
            matches!(group.reach, Reach::Within(reach) if reach.contains_rect(rect)),
            "{:?}",
            group.reach
        );
    }
}

// A section that a script fades with each step of a scroll, in and out: at every opacity but none, its content is in
// layers of its own, so that no step has it rastered again.
#[test]
fn a_box_the_page_keeps_fading_is_a_group_at_every_opacity_that_shows_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let section = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), section)
        .with(fill(IntRect::new(100, 500, 200, 200), GREEN), document);
    assert!(list.stack(&tree, &[]).groups().next().is_none());
    let nodes = while_the_page_keeps_changing(&[], &[section.effect]);
    let opaque = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
    assert_eq!(
        whys_of_composited_effects(&opaque),
        [(section.effect, WhyEffectIsComposited::ThePageKeepsChangingIt)]
    );
    for opacity in [0.75, 0.001] {
        let mut faded = tree.clone();
        let EffectNodeData::Effects(effects) = &mut faded.effect_nodes[section.effect.0 as usize].data else {
            unreachable!()
        };
        effects.opacity = opacity;
        assert_eq!(
            list.planned_while_the_page_keeps_changing(&nodes, &faded, &[]),
            opaque,
            "opacity {opacity}"
        );
    }
}

// A frame draws what is in a group at full opacity straight onto what is below, and a filter of the page inside it
// reads that, so that it must be composited in the group the page around is.
#[test]
fn a_box_the_page_keeps_fading_is_no_group_at_full_opacity_where_what_is_in_it_reads_past_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let section = tree.append_effect_node_under(document, effects(1.0, CompositingAndBlendingOperator::Normal));
    let wrapper = tree.append_effect_node_under(section, effects(1.0, CompositingAndBlendingOperator::Normal));
    let glass = frosted_glass(&mut tree, wrapper, IntRect::new(100, 100, 200, 200));
    let nodes = while_the_page_keeps_changing(&[], &[section.effect, wrapper.effect]);
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), section)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), glass);
    let without_layers = |tree: &VisualContextTree| {
        list.planned_while_the_page_keeps_changing(&nodes, tree, &[])
            .placement
            .animations_without_layers
    };
    let groups_the_page_keeps_changing = |tree: &VisualContextTree| -> Vec<EffectNodeIndex> {
        whys_of_composited_effects(&list.planned_while_the_page_keeps_changing(&nodes, tree, &[]))
            .into_iter()
            .filter(|(_, why)| *why == WhyEffectIsComposited::ThePageKeepsChangingIt)
            .map(|(effect, _)| effect)
            .collect()
    };
    assert_eq!(groups_the_page_keeps_changing(&tree), []);
    assert_eq!(
        without_layers(&tree),
        [section.effect, wrapper.effect].map(|effect| (
            AnimatedNode::Effect(effect),
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt
        ))
    );
    // Where the wrapper composites as a group, the filter reads nothing past it.
    let EffectNodeData::Effects(effects_of_wrapper) = &mut tree.effect_nodes[wrapper.effect.0 as usize].data else {
        unreachable!()
    };
    effects_of_wrapper.opacity = 0.5;
    assert_eq!(groups_the_page_keeps_changing(&tree), [section.effect, wrapper.effect]);
    assert_eq!(without_layers(&tree), []);
}

#[test]
fn an_effect_the_page_keeps_changing_tells_why_it_gets_no_layers() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let blended = tree.append_effect_node_under(document, effects(0.5, CompositingAndBlendingOperator::Multiply));
    let far_shadow = libgfx_rust::filter::Filter::drop_shadow(50_000.0, 0.0, 0.0, GREEN, None).serialize();
    let shadowed = element_with_filter(&mut tree, document, Some(Arc::new(far_shadow)));
    let in_filter = tree.append_effect_node_under(shadowed, effects(0.5, CompositingAndBlendingOperator::Normal));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), blended)
        .with(fill(IntRect::new(100, 400, 200, 200), GREEN), in_filter);
    let nodes = while_the_page_keeps_changing(&[], &[blended.effect, in_filter.effect]);
    let planned = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
    assert_eq!(
        planned.placement.animations_without_layers,
        [
            (
                AnimatedNode::Effect(blended.effect),
                WhyAnimationHasNoLayer::ItReadsWhatIsBelowIt
            ),
            (
                AnimatedNode::Effect(in_filter.effect),
                WhyAnimationHasNoLayer::InsideAnEffectTheCompositorCannotComposite(
                    WhyCompositorCannotCompositeEffect::FilterReadsFartherThanTilesAreFollowed
                )
            ),
        ]
    );
}

// A card that a script moves inside a panel that the compositor animates, over glass.
#[test]
fn the_notes_of_a_plan_start_with_what_moves_without_a_layer() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let glass = frosted_glass(&mut tree, document, IntRect::new(0, 0, 300, 100));
    let panel = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 400.0, 400.0));
    let card = transformed_context(&mut tree, panel, FloatRect::new(150.0, 150.0, 100.0, 100.0));
    tree.set_visual_animations(vec![sliding(panel.spatial)]);
    let nodes = while_the_page_keeps_changing(&[card.spatial], &[]);
    let notes = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(0, 0, 300, 100), GREEN), glass)
        .with(fill(IntRect::new(100, 100, 400, 400), GREEN), panel)
        .with(fill(IntRect::new(150, 150, 100, 100), GREEN), card)
        .planned_while_the_page_keeps_changing(&nodes, &tree, &[])
        .notes_for_layers_overlay();
    let nodes_of_notes: Vec<_> = notes.iter().map(|note| note.node).collect();
    assert_eq!(
        nodes_of_notes,
        [
            Some(NamedVisualContextNode::Spatial(card.spatial.0)),
            Some(NamedVisualContextNode::Effect(glass.effect.0)),
        ]
    );
    assert_eq!(
        notes[0].line,
        format!(
            "no layer for s{}, which the page keeps moving: it moves within s{}, which moves too",
            card.spatial.0, panel.spatial.0
        )
    );
    assert!(notes[1].line.ends_with("it filters the page below it"));
}

#[test]
fn as_many_boxes_the_page_keeps_fading_are_groups_as_effects_get_layers_for_changing() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let mut list = ListOfOneChunk::default().with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document);
    let sections: Vec<EffectNodeIndex> = (0..MAXIMUM_ANIMATED_NODES_WITH_LAYERS as i32 + 3)
        .map(|index| {
            let section = tree.append_effect_node_under(document, effects(0.5, CompositingAndBlendingOperator::Normal));
            list.builder
                .append(&fill(IntRect::new(0, 20 * index, 10, 10), GREEN), &[], section);
            section.effect
        })
        .collect();
    let nodes = while_the_page_keeps_changing(&[], &sections);
    let planned = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]);
    assert_eq!(
        whys_of_composited_effects(&planned),
        sections[..MAXIMUM_ANIMATED_NODES_WITH_LAYERS]
            .iter()
            .map(|&section| (section, WhyEffectIsComposited::ThePageKeepsChangingIt))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        planned.placement.animations_without_layers,
        sections[MAXIMUM_ANIMATED_NODES_WITH_LAYERS..]
            .iter()
            .map(|&section| {
                (
                    AnimatedNode::Effect(section),
                    WhyAnimationHasNoLayer::MoreAnimationsThanLayersFor,
                )
            })
            .collect::<Vec<_>>()
    );
}

// How the frame composites the spaces of transforms that something moves, with the document scrolled by `scroll_y`.
fn spaces_to_frame(stack: &LayerStack, tree: &VisualContextTree, scroll_offsets: &[FloatPoint]) -> Vec<SpaceToFrame> {
    let world = WorldTransformsWorkedOutAsRead::new(
        tree,
        scroll_offsets,
        Some(FloatMatrix4x4::identity()),
        None,
        Default::default(),
    );
    stack.spaces_to_frame(&stack.composite_offsets(scroll_offsets), |anchor| {
        world.draw_matrix(anchor)
    })
}

fn spaces_to_frame_of_transforms(stack: &LayerStack, tree: &VisualContextTree, scroll_y: f32) -> Vec<AffineTransform> {
    let scroll_offsets = vec![FloatPoint { x: 0.0, y: -scroll_y }; tree.spatial_nodes.len()];
    spaces_to_frame(stack, tree, &scroll_offsets)
        .into_iter()
        .filter_map(|space_to_frame| match space_to_frame {
            SpaceToFrame::Transform(transform) => Some(transform),
            _ => None,
        })
        .collect()
}

// How the frame composites the only space of an animated transform, with the document scrolled by `scroll_y`.
fn animated_space_to_frame(planned: &PlannedLayers, tree: &VisualContextTree, scroll_y: f32) -> AffineTransform {
    let animated = spaces_to_frame_of_transforms(&planned.stack, tree, scroll_y);
    let [transform] = animated[..] else {
        panic!("one space is composited through a transform: {animated:?}");
    };
    transform
}

// The tree with the transform of `node` replaced.
fn with_matrix(tree: &VisualContextTree, node: SpatialNodeIndex, matrix: FloatMatrix4x4) -> VisualContextTree {
    let mut tree = tree.clone();
    set_matrix(&mut tree, node, matrix);
    tree
}

fn with_opacity(tree: &VisualContextTree, node: EffectNodeIndex, opacity: f32) -> VisualContextTree {
    let mut tree = tree.clone();
    let EffectNodeData::Effects(effects) = &mut tree.effect_nodes[node.0 as usize].data else {
        unreachable!("the node holds effects")
    };
    effects.opacity = opacity;
    tree
}

fn with_clip(tree: &VisualContextTree, clipped: ContextRef, data: ClipNodeData) -> VisualContextTree {
    let mut tree = tree.clone();
    set_clip(&mut tree, clipped, data);
    tree
}

fn change_that_moves_boxes_by(farthest_move_in_device_pixels: f32) -> ChangeWithinPlan {
    ChangeWithinPlan {
        farthest_move_in_device_pixels,
        keeps_tiles: true,
    }
}

// What a page paints after a card that a script moves is above the card where the script can take the card before the
// next plan, and below it with the page where it cannot.
#[test]
fn a_box_the_page_keeps_moving_takes_room_to_move_from_what_is_painted_after_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 200.0, 200.0));
    let layers_with_box_painted_after_at = |y: i32, nodes: &NodesThePageKeepsChanging| {
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(fill(IntRect::new(100, 100, 200, 200), GREEN), card)
            .with(fill(IntRect::new(100, y, 200, 50), GREEN), document);
        layer_kinds(&list.planned_while_the_page_keeps_changing(nodes, &tree, &[]).stack)
    };
    let moves = while_the_page_keeps_changing(&[card.spatial], &[]);
    let animated = format!("painted animated@s{} in document", card.spatial.0);
    let page_and_card = ["base document".to_string(), animated.clone()];
    let page_card_and_box = ["base document".to_string(), animated, "painted document".to_string()];
    let end_of_leeway = 300 + LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS;
    for nodes in [&moves, &at_rest(&[card.spatial])] {
        assert_eq!(
            layers_with_box_painted_after_at(end_of_leeway - 1, nodes),
            page_card_and_box
        );
        assert_eq!(
            layers_with_box_painted_after_at(end_of_leeway + 10, nodes),
            page_and_card
        );
    }
}

#[test]
fn a_plan_holds_for_other_places_and_sizes_of_a_box_the_page_keeps_moving_as_long_as_its_raster_suits_them() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 200.0, 200.0));
    let box_at_rest = transformed_context(&mut tree, document, FloatRect::new(500.0, 100.0, 200.0, 200.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), card)
        .with(fill(IntRect::new(500, 100, 200, 200), GREEN), box_at_rest);
    let nodes = while_the_page_keeps_changing(&[card.spatial], &[]);
    let stack = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]).stack;
    let change_to = |matrix: FloatMatrix4x4| stack.change_within_plan(&tree, &with_matrix(&tree, card.spatial, matrix));
    let moved_by = |x: f32, y: f32| libgfx_rust::translation_matrix(x, y, 0.0);
    let scaled_by = |scale: f32| libgfx_rust::scale_matrix(scale, scale, 1.0);

    assert_eq!(
        stack.change_within_plan(&tree, &tree.clone()),
        Some(change_that_moves_boxes_by(0.0))
    );
    assert_eq!(change_to(moved_by(30.0, -40.5)), Some(change_that_moves_boxes_by(40.5)));
    assert_eq!(
        change_to(moved_by(-900.0, 0.0)),
        Some(change_that_moves_boxes_by(900.0))
    );
    let moved = with_matrix(&tree, card.spatial, moved_by(0.0, 100.0));
    let moved_on = with_matrix(&tree, card.spatial, moved_by(0.0, 130.0));
    assert_eq!(
        stack.change_within_plan(&moved, &moved_on),
        Some(change_that_moves_boxes_by(30.0))
    );

    // A box that grows by a little is shown from the same raster, and its corners, 100 pixels from its center along
    // either axis, move farthest.
    let grown = change_to(scaled_by(1.01)).expect("the raster suits the scale");
    assert!((1.0..1.1).contains(&grown.farthest_move_in_device_pixels), "{grown:?}");
    assert_eq!(change_to(scaled_by(2.0)), None);
    assert_eq!(change_to(libgfx_rust::perspective_matrix(500.0)), None);
    assert_eq!(change_to(moved_by(f32::NAN, 0.0)), None);

    // The plan has no space for the other box, which the page did not move before.
    let other_box_moved = with_matrix(&tree, box_at_rest.spatial, moved_by(0.0, 1.0));
    assert_eq!(stack.change_within_plan(&tree, &other_box_moved), None);
}

// As a box grows, what the filters in it read of the page grows with it, farther from the center of the box than what is
// in it.
#[test]
fn a_box_the_page_keeps_growing_moves_what_its_filters_read_farther_than_its_content() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = IntRect::new(100, 100, 200, 200);
    let card = transformed_context(&mut tree, document, bounds.to_float());
    let glass = frosted_glass(&mut tree, card, IntRect::new(260, 260, 100, 100));
    let blur = libgfx_rust::filter::Filter::blur(10.0, 10.0, None).serialize();
    let blurred = element_with_filter(&mut tree, card, Some(Arc::new(blur)));
    let nodes = while_the_page_keeps_changing(&[card.spatial], &[]);
    let farthest_move_as_box_grows_around = |content: ContextRef| {
        let list = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(fill(bounds, GREEN), card)
            .with(fill(bounds, GREEN), content);
        let stack = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]).stack;
        let grown = with_matrix(&tree, card.spatial, libgfx_rust::scale_matrix(1.01, 1.01, 1.0));
        let change = stack.change_within_plan(&tree, &grown);
        change
            .expect("the raster suits the scale")
            .farthest_move_in_device_pixels
    };
    let of_content = farthest_move_as_box_grows_around(card);
    // The glass reaches 160 pixels from the center of the box, and the blur spreads its content by some 30 pixels.
    assert!((1.6..2.5).contains(&farthest_move_as_box_grows_around(glass)));
    assert!((of_content + 0.2..of_content + 1.0).contains(&farthest_move_as_box_grows_around(blurred)));
}

// A card that a script moves in a stage that it scales too, far from all that the stage holds itself.
#[test]
fn a_box_the_page_keeps_growing_moves_the_boxes_in_it_as_far_as_they_are_from_its_center() {
    let farthest_move_as_stage_grows_around_card_at = |x: i32| {
        let (mut tree, _, document) = tree_with_document_scroll();
        let bounds_of_stage = IntRect::new(100, 100, 200, 200);
        let bounds_of_card = IntRect::new(x, 100, 100, 100);
        let stage = transformed_context(&mut tree, document, bounds_of_stage.to_float());
        let card = transformed_context(&mut tree, stage, bounds_of_card.to_float());
        let nodes = while_the_page_keeps_changing(&[stage.spatial, card.spatial], &[]);
        let stack = ListOfOneChunk::default()
            .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
            .with(fill(bounds_of_stage, GREEN), stage)
            .with(fill(bounds_of_card, GREEN), card)
            .planned_while_the_page_keeps_changing(&nodes, &tree, &[])
            .stack;
        let grown = with_matrix(&tree, stage.spatial, libgfx_rust::scale_matrix(1.01, 1.01, 1.0));
        stack
            .change_within_plan(&tree, &grown)
            .expect("the rasters suit the scale")
            .farthest_move_in_device_pixels
    };
    let moves_farther_by =
        farthest_move_as_stage_grows_around_card_at(3200) - farthest_move_as_stage_grows_around_card_at(200);
    assert!((29.0..31.0).contains(&moves_farther_by), "{moves_farther_by}");
}

// What a page paints after a section that a script clips is above the section where the script can open the clip over it
// before the next plan, and below it with the page where it cannot.
#[test]
fn a_clip_the_page_keeps_changing_takes_room_to_open_from_what_is_painted_after_it() {
    let bounds = IntRect::new(100, 100, 200, 200);
    let bounds_of_page = IntRect::new(0, 0, 800, 2600);
    for data in [clip_to_rect(bounds.to_float()), clip_to_path_around(bounds.to_float())] {
        let (mut tree, _, document) = tree_with_document_scroll();
        let section = clipped_context(&mut tree, document, bounds, Default::default());
        set_clip(&mut tree, section, data);
        let layers_with_box_painted_after_at = |y: i32| {
            let list = ListOfOneChunk::default()
                .with(fill(bounds_of_page, GREEN), document)
                .with(fill(bounds_of_page, GREEN), section)
                .with(fill(IntRect::new(100, y, 200, 50), GREEN), document);
            let nodes = while_the_page_keeps_changing_clips(&[section]);
            layer_kinds(&list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]).stack)
        };
        let of_section = format!("painted clip@c{} in document", section.clip.0);
        let page_and_section = ["base document".to_string(), of_section.clone()];
        let page_section_and_box = ["base document".to_string(), of_section, "painted document".to_string()];
        let end_of_leeway = bounds.bottom() + LEEWAY_OF_BOXES_THE_PAGE_MOVES_IN_DEVICE_PIXELS;
        assert_eq!(
            layers_with_box_painted_after_at(end_of_leeway - 1),
            page_section_and_box
        );
        assert_eq!(layers_with_box_painted_after_at(end_of_leeway + 10), page_and_section);
    }
}

#[test]
fn a_plan_holds_for_other_edges_of_a_clip_the_page_keeps_changing_as_long_as_frames_can_composite_within_it() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = IntRect::new(100, 200, 400, 600);
    let [section, clipped_at_rest] = [0, 1].map(|_| clipped_context(&mut tree, document, bounds, Default::default()));
    let bounds_of_page = IntRect::new(0, 0, 800, 2600);
    let stack = ListOfOneChunk::default()
        .with(fill(bounds_of_page, GREEN), document)
        .with(fill(bounds_of_page, GREEN), section)
        .with(fill(bounds_of_page, GREEN), clipped_at_rest)
        .planned_while_the_page_keeps_changing(&while_the_page_keeps_changing_clips(&[section]), &tree, &[])
        .stack;
    let change_to = |data: ClipNodeData| stack.change_within_plan(&tree, &with_clip(&tree, section, data));
    let change_to_rect = |rect: IntRect| change_to(clip_to_rect(rect.to_float()));
    let edges_out_by = |distance: f32| Some(change_that_moves_boxes_by(distance));

    assert_eq!(
        change_to_rect(bounds.inflated_edges(28, 28, 28, 28)),
        edges_out_by(28.0)
    );
    assert_eq!(
        change_to_rect(bounds.inflated_edges(-28, -28, -28, -28)),
        edges_out_by(0.0)
    );
    assert_eq!(change_to_rect(bounds.inflated_edges(0, -50, 0, 7)), edges_out_by(7.0));
    assert_eq!(change_to_rect(bounds.inflated_edges(0, 9, -50, 0)), edges_out_by(9.0));
    assert_eq!(change_to_rect(bounds.translated(0, -30)), edges_out_by(30.0));
    assert_eq!(change_to_rect(bounds.translated(3, 900)), edges_out_by(900.0));
    let rounded = ClipNodeData::Rect(crate::visual_context::ClipData {
        rect: bounds.to_float(),
        corner_radii: CornerRadii::uniform(28),
        mode: crate::display_list::commands::ClipMode::Intersect,
    });
    assert_eq!(change_to(rounded), edges_out_by(0.0));
    // Frames composite within a path wherever it is, and within a rect only on whole pixels.
    let between_pixels = bounds.to_float().translated(0.5, 2.25);
    assert_eq!(change_to(clip_to_path_around(between_pixels)), edges_out_by(3.0));
    assert_eq!(change_to(clip_to_rect(between_pixels)), None);
    // Nothing of a section shows that a clip leaves nothing of, and the plan is one for where something does.
    assert_eq!(change_to_rect(IntRect::new(100, 200, 400, 0)), None);

    let opened = with_clip(
        &tree,
        section,
        clip_to_rect(bounds.inflated_edges(0, 0, 100, 0).to_float()),
    );
    let opened_on = with_clip(
        &tree,
        section,
        clip_to_rect(bounds.inflated_edges(0, 0, 130, 0).to_float()),
    );
    assert_eq!(stack.change_within_plan(&opened, &opened_on), edges_out_by(30.0));

    // The plan has the other clip, which the page did not change before, drawn in the tiles.
    let other_clip_changed = with_clip(&tree, clipped_at_rest, clip_to_rect(bounds.translated(0, 1).to_float()));
    assert_eq!(stack.change_within_plan(&tree, &other_clip_changed), None);
}

// Clips in each other that a script changes, one more than a frame composites a layer within where the script can give
// each round corners.
#[test]
fn a_change_of_a_clip_that_is_drawn_in_tiles_keeps_none() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = IntRect::new(100, 200, 400, 600);
    let mut innermost = document;
    let clips = [(); MAXIMUM_ROUNDED_OR_PATH_COMPOSITE_CLIP_COUNT_OF_NODE + 1].map(|_| {
        innermost = clipped_context(&mut tree, innermost, bounds, Default::default());
        innermost
    });
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(bounds, GREEN), innermost)
        .planned_while_the_page_keeps_changing(&while_the_page_keeps_changing_clips(&clips), &tree, &[])
        .stack;
    assert_eq!(
        stack.layer(LayerIndex(1)).placement.composite_clips.len(),
        MAXIMUM_ROUNDED_OR_PATH_COMPOSITE_CLIP_COUNT_OF_NODE
    );
    let clips_whose_change_keeps_tiles = clips.map(|clipped| {
        let opened = with_clip(
            &tree,
            clipped,
            clip_to_rect(bounds.inflated_edges(1, 1, 1, 1).to_float()),
        );
        let change = stack.change_within_plan(&tree, &opened).expect("the plan holds");
        assert_eq!(change.farthest_move_in_device_pixels, 1.0);
        change.keeps_tiles
    });
    assert_eq!(
        clips_whose_change_keeps_tiles,
        [true, true, true, true, true, true, true, true, false]
    );
}

// A section that a script clips, with a picture, a canvas, a button in a clip that the script leaves alone, and a group
// that the script fades, which holds another canvas and a picture in another clip that the script changes.
#[test]
fn a_stack_takes_the_clips_that_a_tree_its_plan_holds_for_has() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let bounds = IntRect::new(0, 200, 800, 600);
    let section = clipped_context(&mut tree, document, bounds, Default::default());
    let faded = tree.append_effect_node_under(section, effects(0.5, CompositingAndBlendingOperator::Normal));
    let clipped_in_faded = clipped_context(&mut tree, faded, bounds, Default::default());
    let clipped_at_rest = clipped_context(&mut tree, section, bounds, CornerRadii::uniform(8));
    let button = ContextRef {
        spatial: tree.append_spatial(
            SpatialData::Sticky(box_sticking_to_top_of_document(document.spatial, 400.0, 50.0)),
            document.spatial,
        ),
        ..clipped_at_rest
    };
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(bounds, GREEN), section)
        .with(canvas(IntRect::new(100, 300, 200, 100), 1), section)
        .with(canvas(IntRect::new(400, 300, 200, 100), 2), faded)
        .with(fill(bounds, GREEN), clipped_in_faded)
        .with(fill(IntRect::new(100, 400, 200, 50), GREEN), button);
    let nodes = NodesThePageKeepsChanging {
        effects: vec![faded.effect],
        ..while_the_page_keeps_changing_clips(&[section, clipped_in_faded])
    };
    let stack = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]).stack;
    assert_eq!(stack.with_clips_of(&tree), None);

    let clips_of_nodes = |stack: &LayerStack| -> Vec<CompositeClip> {
        let mut stack = stack.clone();
        let clips = stack.composite_clips_of_nodes_mut();
        clips.flat_map(|clips| clips.to_vec()).collect()
    };
    let bounds_after_a_step = bounds.inflated_edges(28, 28, 28, 28);
    let mut tree_after_a_step = with_clip(&tree, section, clip_to_path_around(bounds_after_a_step.to_float()));
    let shown_after_a_step = stack
        .with_clips_of(&tree_after_a_step)
        .expect("one of the clips is another");
    let clips = clips_of_nodes(&stack);
    let clips_after_a_step = clips_of_nodes(&shown_after_a_step);
    assert_eq!(clips.len(), clips_after_a_step.len());
    let count_of_clip = |node: Option<ClipNodeIndex>| {
        let clips_of_node = clips.iter().filter(|clip| clip.node_the_page_keeps_changing == node);
        clips_of_node.count()
    };
    // Both pictures, both canvases, the button and the group.
    assert_eq!(count_of_clip(Some(section.clip)), 6);
    // The picture has the clip among those around it, and again among those inside the group.
    assert_eq!(count_of_clip(Some(clipped_in_faded.clip)), 2);
    assert_eq!(count_of_clip(None), 1);
    for (clip, clip_after_a_step) in clips.iter().zip(&clips_after_a_step) {
        if clip.node_the_page_keeps_changing == Some(section.clip) {
            assert_eq!((clip.rect, clip_after_a_step.rect), (bounds, bounds_after_a_step));
            assert!(clip.path.is_none() && clip_after_a_step.path.is_some());
            assert_eq!(clip_after_a_step.raster_space_index, clip.raster_space_index);
        } else {
            assert_eq!(clip, clip_after_a_step);
        }
    }
    // A plan made for the tree has the same clips, and that is all that differs of the stacks.
    let planned_after_a_step = list.planned_while_the_page_keeps_changing(&nodes, &tree_after_a_step, &[]);
    assert_eq!(clips_of_nodes(&planned_after_a_step.stack), clips_after_a_step);
    assert_eq!(shown_after_a_step.with_clips_of(&tree_after_a_step), None);
    assert_eq!(shown_after_a_step.with_clips_of(&tree), Some(stack.clone()));

    // A frame that shows a zoomed page clips to the same edges at its raster scale.
    set_clip(
        &mut tree_after_a_step,
        clipped_in_faded,
        clip_to_rect(bounds_after_a_step.to_float()),
    );
    let shown_zoomed = stack
        .at_raster_scale(2)
        .with_clips_of(&tree_after_a_step)
        .expect("both of the clips are others");
    let shown = stack
        .with_clips_of(&tree_after_a_step)
        .expect("both of the clips are others");
    assert_eq!(shown_zoomed, shown.at_raster_scale(2));
}

// A card that a script moves in a stage that it moves too has the leeway of a plan twice, in the stage and on the page.
#[test]
fn a_plan_holds_for_the_places_of_boxes_the_page_keeps_moving_inside_others_on_the_page_and_in_those() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let stage = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 400.0, 400.0));
    let card = transformed_context(&mut tree, stage, FloatRect::new(150.0, 150.0, 100.0, 100.0));
    let nodes = while_the_page_keeps_changing(&[stage.spatial, card.spatial], &[]);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 400, 400), GREEN), stage)
        .with(fill(IntRect::new(150, 150, 100, 100), GREEN), card)
        .planned_while_the_page_keeps_changing(&nodes, &tree, &[])
        .stack;
    let farthest_move_with = |matrix_of_stage: FloatMatrix4x4, matrix_of_card: FloatMatrix4x4| {
        let changed = with_matrix(&tree, stage.spatial, matrix_of_stage);
        let changed = with_matrix(&changed, card.spatial, matrix_of_card);
        Some(
            stack
                .change_within_plan(&tree, &changed)?
                .farthest_move_in_device_pixels,
        )
    };
    let down_by = |y: f32| libgfx_rust::translation_matrix(0.0, y, 0.0);
    let scaled_by = |scale: f32| libgfx_rust::scale_matrix(scale, scale, 1.0);
    assert_eq!(farthest_move_with(down_by(20.0), down_by(0.0)), Some(20.0));
    assert_eq!(farthest_move_with(down_by(0.0), down_by(20.0)), Some(20.0));
    // The card moves farther in the stage than either of them does on the page, or as far on it as both together.
    assert_eq!(farthest_move_with(down_by(-30.0), down_by(60.0)), Some(60.0));
    assert_eq!(farthest_move_with(down_by(200.0), down_by(200.0)), Some(400.0));
    // The raster of the card does not suit it where the stage is twice as large, nor does that of the stage.
    assert!(farthest_move_with(scaled_by(1.01), down_by(0.0)).is_some());
    assert_eq!(farthest_move_with(scaled_by(2.0), down_by(0.0)), None);
    assert_eq!(farthest_move_with(scaled_by(2.0), scaled_by(0.5)), None);
}

// A badge that the compositor animates on a card that a script moves is rastered in a space inside that of the card.
#[test]
fn a_plan_holds_for_other_places_of_a_box_the_page_keeps_moving_around_an_animation() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 200.0, 200.0));
    let badge = spinner_in(&mut tree, card, FloatRect::new(120.0, 120.0, 40.0, 40.0));
    let nodes = while_the_page_keeps_changing(&[card.spatial], &[]);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), card)
        .with(fill(IntRect::new(120, 120, 40, 40), GREEN), badge)
        .planned_while_the_page_keeps_changing(&nodes, &tree, &[])
        .stack;
    assert_eq!(
        layer_kinds(&stack),
        [
            "base document".to_string(),
            format!("painted animated@s{} in document", card.spatial.0),
            format!(
                "painted animated@s{} in animated@s{} in document",
                badge.spatial.0, card.spatial.0
            ),
        ]
    );
    let change_to = |matrix: FloatMatrix4x4| stack.change_within_plan(&tree, &with_matrix(&tree, card.spatial, matrix));
    assert_eq!(
        change_to(libgfx_rust::translation_matrix(0.0, 60.0, 0.0)),
        Some(change_that_moves_boxes_by(60.0))
    );
    assert_eq!(change_to(libgfx_rust::scale_matrix(2.0, 2.0, 1.0)), None);
}

// A badge that the compositor animates on a card that a script scales from frame to frame.
#[test]
fn what_the_compositor_animates_in_a_box_the_page_keeps_scaling_keeps_the_scale_it_was_rastered_at() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 200.0, 200.0));
    let badge = spinner_in(&mut tree, card, FloatRect::new(120.0, 120.0, 40.0, 40.0));
    let storage = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), card)
        .with(fill(IntRect::new(120, 120, 40, 40), GREEN), badge)
        .storage();
    let nodes = Arc::new(while_the_page_keeps_changing(&[card.spatial], &[]));
    let inputs_at = |earlier: Option<&InputsOfLayerPlan>, scale: f32| {
        InputsOfLayerPlan::new_after(
            earlier,
            storage.clone(),
            Arc::new(with_matrix(
                &tree,
                card.spatial,
                libgfx_rust::scale_matrix(scale, scale, 1.0),
            )),
            Arc::default(),
            nodes.clone(),
            &[],
            VIEWPORT,
        )
    };
    let raster_scales = |inputs: &InputsOfLayerPlan| raster_scales_of_animated_spaces(&inputs.plan().stack);
    let first = inputs_at(None, 1.3);
    assert_eq!(raster_scales(&first), [std::f32::consts::SQRT_2; 2]);
    assert_eq!(
        raster_scales(&inputs_at(Some(&first), 1.1)),
        [std::f32::consts::SQRT_2; 2]
    );
}

// The space of the scroller is around where its box is now, not inside the space of the box.
#[test]
fn a_plan_holds_for_no_other_place_of_a_box_the_page_keeps_moving_around_a_scroller() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let mut records = tree.compositor_scroll_table().nodes.to_vec();
    let bounds = FloatRect::new(100.0, 100.0, 300.0, 300.0);
    let panel = transformed_context(&mut tree, document, bounds);
    let scrollport = IntRect::new(100, 200, 300, 200);
    let clipped = clipped_context(&mut tree, panel, scrollport, Default::default());
    let scroller = ContextRef {
        spatial: scroll_node(&mut tree, panel.spatial),
        ..clipped
    };
    records.push(scroll_record(
        scroller.spatial,
        document.spatial,
        scrollport,
        400.0,
        false,
    ));
    assert!(tree.set_compositor_scroll_table(CompositorScrollTable {
        nodes: records.into(),
        ..CompositorScrollTable::default()
    }));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 300, 300), GREEN), panel)
        .with(fill(IntRect::new(100, 200, 300, 600), GREEN), scroller);
    let nodes = while_the_page_keeps_changing(&[panel.spatial], &[]);
    let moved = with_matrix(&tree, panel.spatial, libgfx_rust::translation_matrix(0.0, 10.0, 0.0));
    let change_with_scrollers_in_use = |scrollers_in_use: &[SpatialNodeIndex]| {
        let inputs = InputsOfLayerPlan::new_after(
            None,
            list.storage(),
            Arc::new(tree.clone()),
            scrollers_in_use.into(),
            Arc::new(nodes.clone()),
            &[],
            VIEWPORT,
        );
        inputs.plan().stack.change_within_plan(&tree, &moved)
    };
    assert_eq!(change_with_scrollers_in_use(&[scroller.spatial]), None);
    // Content of a scroller without a space is in the tiles of the box.
    assert_eq!(
        change_with_scrollers_in_use(&[]),
        Some(change_that_moves_boxes_by(10.0))
    );
}

// Of the groups that a page fades, a frame reads the opacity of one that it composites only then, and that of one drawn
// in the tiles of the layers around it is in those tiles.
#[test]
fn a_plan_tells_whether_frames_show_another_opacity_with_the_same_tiles() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let half_transparent = || effects(0.5, CompositingAndBlendingOperator::Normal);
    let faded = tree.append_effect_node_under(document, half_transparent());
    let faded_once = tree.append_effect_node_under(document, half_transparent());
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), faded)
        .with(fill(IntRect::new(100, 500, 200, 200), GREEN), faded_once);
    let nodes = while_the_page_keeps_changing(&[], &[faded.effect]);
    let stack = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]).stack;
    let change_to = |effect: EffectNodeIndex, opacity: f32| {
        stack
            .change_within_plan(&tree, &with_opacity(&tree, effect, opacity))
            .map(|change| change.keeps_tiles)
    };
    assert_eq!(change_to(faded.effect, 0.75), Some(true));
    assert_eq!(change_to(faded_once.effect, 0.75), Some(false));
    // Content that is transparent is in no layer, and an effect that is opaque needs no group.
    for opacity in [0.0, 1.0] {
        assert_eq!(change_to(faded.effect, opacity), None);
    }
}

fn at_rest(transforms: &[SpatialNodeIndex]) -> NodesThePageKeepsChanging {
    NodesThePageKeepsChanging {
        transforms_at_rest: transforms.to_vec(),
        ..while_the_page_keeps_changing(transforms, &[])
    }
}

// A card that a script moves with the scroll, and that comes to rest between two pixels at a scale of its own: its
// content is rastered once as a frame shows it there pixel for pixel, and as it is while the card moves on.
#[test]
fn a_box_the_page_kept_moving_is_shown_pixel_for_pixel_where_it_comes_to_rest() {
    for scale in [1.1, 8.0] {
        assert_box_is_shown_pixel_for_pixel_where_it_comes_to_rest_at_scale(scale);
    }
}

fn assert_box_is_shown_pixel_for_pixel_where_it_comes_to_rest_at_scale(scale: f32) {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 200.0, 200.0));
    let storage = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), card)
        .storage();
    let inputs_at = |earlier: Option<&InputsOfLayerPlan>, nodes: NodesThePageKeepsChanging, x: f32, y: f32| {
        let mut tree = tree.clone();
        let matrix =
            libgfx_rust::translation_matrix(x, y, 0.0).multiplied(libgfx_rust::scale_matrix(scale, scale, 1.0));
        set_matrix(&mut tree, card.spatial, matrix);
        InputsOfLayerPlan::new_after(
            earlier,
            storage.clone(),
            Arc::new(tree),
            Arc::default(),
            Arc::new(nodes),
            &[],
            VIEWPORT,
        )
    };
    let moving = while_the_page_keeps_changing(&[card.spatial], &[]);
    let to_frame = |inputs: &InputsOfLayerPlan| animated_space_to_frame(&inputs.plan(), inputs.tree(), 300.0);

    let moves = inputs_at(None, moving.clone(), 10.25, 20.75);
    assert!(!to_frame(&moves).is_whole_pixel_translation());
    let rests = inputs_at(Some(&moves), at_rest(&[card.spatial]), 10.25, 20.75);
    assert!(to_frame(&rests).is_whole_pixel_translation());
    // On its way again, the card is composited from what was rastered of it at rest.
    let moves_again = inputs_at(Some(&rests), moving, 10.25, 21.0);
    assert_eq!(moves_again.plan().stack.spaces, rests.plan().stack.spaces);
    assert_eq!(to_frame(&moves_again).f() - to_frame(&rests).f(), 0.25);
}

// A card at rest in a stage: between two pixels where the stage rests as well, and wherever the stage takes it otherwise.
#[test]
fn a_box_at_rest_in_another_is_shown_pixel_for_pixel_once_that_one_rests_too() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let stage = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 400.0, 400.0));
    let card = transformed_context(&mut tree, stage, FloatRect::new(150.0, 150.0, 100.0, 100.0));
    set_matrix(
        &mut tree,
        stage.spatial,
        libgfx_rust::translation_matrix(0.0, 10.25, 0.0),
    );
    set_matrix(&mut tree, card.spatial, libgfx_rust::translation_matrix(20.5, 0.0, 0.0));
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 400, 400), GREEN), stage)
        .with(fill(IntRect::new(150, 150, 100, 100), GREEN), card);
    let spaces_shown_pixel_for_pixel = |transforms_at_rest: &[SpatialNodeIndex]| {
        let nodes = NodesThePageKeepsChanging {
            transforms_at_rest: transforms_at_rest.to_vec(),
            ..while_the_page_keeps_changing(&[stage.spatial, card.spatial], &[])
        };
        let stack = list.planned_while_the_page_keeps_changing(&nodes, &tree, &[]).stack;
        spaces_to_frame_of_transforms(&stack, &tree, 0.0)
            .iter()
            .map(|space_to_frame| space_to_frame.is_whole_pixel_translation())
            .collect::<Vec<_>>()
    };
    assert_eq!(spaces_shown_pixel_for_pixel(&[]), [false, false]);
    assert_eq!(spaces_shown_pixel_for_pixel(&[card.spatial]), [false, false]);
    assert_eq!(spaces_shown_pixel_for_pixel(&[stage.spatial]), [true, false]);
    assert_eq!(
        spaces_shown_pixel_for_pixel(&[stage.spatial, card.spatial]),
        [true, true]
    );
}

#[test]
fn a_box_the_page_kept_moving_has_no_space_where_it_rests_turned() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let card = transformed_context(&mut tree, document, FloatRect::new(100.0, 100.0, 200.0, 200.0));
    set_matrix(
        &mut tree,
        card.spatial,
        libgfx_rust::rotation_matrix([0.0, 0.0, 1.0], 0.1),
    );
    let list = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(100, 100, 200, 200), GREEN), card);
    let space_count = |nodes: &NodesThePageKeepsChanging| {
        list.planned_while_the_page_keeps_changing(nodes, &tree, &[])
            .stack
            .spaces
            .len()
    };
    assert_eq!(space_count(&while_the_page_keeps_changing(&[card.spatial], &[])), 3);
    assert_eq!(space_count(&at_rest(&[card.spatial])), 2);
}

#[test]
fn a_backdrop_filter_in_a_blur_reads_the_layers_below_it_beside_the_clip_around_the_blur() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let blurred = blurred_within(&mut tree, document, BOUNDS_OF_BLURRED_SECTION);
    let right_below_section = IntRect::new(150, 402, 200, 200);
    let stuck = stuck_in_stage(&mut tree, blurred, right_below_section);
    let glass = frosted_glass(&mut tree, blurred, IntRect::new(150, 410, 200, 40));
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(right_below_section, GREEN), stuck)
        .with(fill(IntRect::new(200, 420, 20, 20), GREEN), glass)
        .stack(&tree, &[]);
    let effects: Vec<_> = stack.groups().map(|group| group.effect).collect();
    assert_eq!(effects, [blurred.effect, glass.effect]);
}

#[test]
fn what_a_blur_spreads_is_within_the_clips_around_it() {
    let bounds_of_stage = IntRect::new(150, 350, 200, 200);
    let (mut tree, _, document) = tree_with_document_scroll();
    let faded = tree.append_effect_node_under(document, effects(0.5, CompositingAndBlendingOperator::Normal));
    let stuck = stuck_in_stage(&mut tree, faded, bounds_of_stage);
    let filter = libgfx_rust::filter::Filter::blur(4.0, 4.0, None).serialize();
    let blurred = element_with_filter(&mut tree, stuck, Some(Arc::new(filter)));
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(IntRect::new(160, 360, 50, 50), GREEN), faded)
        .with(fill(IntRect::new(0, 350, 800, 200), GREEN), blurred)
        .stack(&tree, &[]);
    let groups: Vec<_> = stack.groups().collect();
    let [group_of_faded, ..] = groups[..] else {
        panic!("no groups");
    };
    assert_eq!(group_of_faded.effect, faded.effect);
    assert_eq!(group_of_faded.reach, Reach::Within(bounds_of_stage));
}

#[test]
fn a_blur_reaches_no_farther_than_it_spreads_what_only_the_clip_around_it_cuts() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let blurred = blurred_within(&mut tree, document, BOUNDS_OF_BLURRED_SECTION);
    let sticky_box = SpatialData::Sticky(box_sticking_to_top_of_document(document.spatial, 200.0, 50.0));
    let stuck = ContextRef {
        spatial: tree.append_spatial(sticky_box, document.spatial),
        ..blurred
    };
    let bounds_of_box = IntRect::new(250, 200, 50, 50);
    let stack = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(bounds_of_box, GREEN), stuck)
        .stack(&tree, &[]);
    let groups: Vec<_> = stack.groups().collect();
    let [group] = groups[..] else {
        panic!("{} groups", groups.len());
    };
    let Reach::Within(reach) = group.reach else {
        panic!("{:?}", group.reach);
    };
    let read_reach_and_edge = read_reach_of_filter_of(&tree, blurred.effect) + 1;
    assert_eq!(reach.x, bounds_of_box.x - read_reach_and_edge);
    assert_eq!(reach.right(), bounds_of_box.right() + read_reach_and_edge);
}

#[test]
fn what_loses_its_space_in_a_blur_keeps_its_paint_order_beside_the_clip_around_the_blur() {
    let (mut tree, _, document) = tree_with_document_scroll();
    let blurred = blurred_within(&mut tree, document, BOUNDS_OF_BLURRED_SECTION);
    let below_section = IntRect::new(150, 410, 200, 200);
    let slide_with_layers = transformed_context(&mut tree, blurred, below_section.to_float());
    let slide = transformed_context(&mut tree, blurred, below_section.to_float());
    let blending = tree.append_effect_node_under(slide, effects(1.0, CompositingAndBlendingOperator::Multiply));
    tree.set_visual_animations(vec![
        slide_played_once_after_a_delay(slide_with_layers.spatial),
        slide_played_once_after_a_delay(slide.spatial),
    ]);
    // What is painted last is over what the slide holds itself, and beside what blends in it.
    let (upper_part, lower_part) = (IntRect::new(150, 430, 200, 50), IntRect::new(150, 520, 200, 90));
    let planned = ListOfOneChunk::default()
        .with(fill(IntRect::new(0, 0, 800, 2600), GREEN), document)
        .with(fill(below_section, GREEN), slide_with_layers)
        .with(fill(below_section, GREEN), slide)
        .with(fill(lower_part, GREEN), blending)
        .with(fill(upper_part, GREEN), slide_with_layers)
        .planned(&tree, &[]);
    assert_eq!(
        planned.placement.animations_without_layers,
        [(
            AnimatedNode::Transform(slide.spatial),
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt
        )]
    );
    let layers = [1, 2, 3, 4].map(|run| planned.stack.layer_of_run(run).expect("it has a layer"));
    assert!(layers.is_sorted(), "{layers:?}");
    let reach_of_group = |effect| {
        let group = planned.stack.groups().find(|group| group.effect == effect);
        group.expect("a frame composites it").reach
    };
    let spread_into_section = IntRect::new(150, 395, 200, 5);
    for (effect, drawn) in [(blurred.effect, spread_into_section), (blending.effect, lower_part)] {
        let reach = reach_of_group(effect);
        assert_eq!(reach.united(Reach::Within(drawn)), reach);
    }
}
