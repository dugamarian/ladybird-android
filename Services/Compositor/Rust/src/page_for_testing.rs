/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Records pages for tests that present their frames: long documents whose parts have colors of their own, with boxes
//! that stick, scroll, move, fade and filter what is below them.

use libcompositing_rust::animation_timing::{AnimationEffectTiming, TimeValue};
use libcompositing_rust::display_list::builder::DisplayListBuilder;
use libcompositing_rust::display_list::commands::{
    BackdropFilterRegion, CanvasId, ClipMode, ClipNodeIndex, ContextRef, DrawCanvas, EffectNodeIndex, FillRect,
    FillRectWithRoundedCorners, SpatialNodeIndex, UniqueNodeId, VISUAL_VIEWPORT_NODE_INDEX,
};
use libcompositing_rust::display_list::storage::DisplayListStorage;
use libcompositing_rust::easing::Easing;
use libcompositing_rust::host::{FfiVisualAnimationTargetKind, FfiVisualAnimationTransformOperationKind};
use libcompositing_rust::node_slot_id::NodeSlotId;
use libcompositing_rust::scrolling::{AsyncScrollingMetadata, DisplayList};
use libcompositing_rust::visual_animation::{
    VisualAnimation, VisualAnimationKeyframe, VisualAnimationTransformOperation, VisualAnimationValue,
};
use libcompositing_rust::visual_context::scroll_state::NO_SCROLL_STATE_SLOT;
use libcompositing_rust::visual_context::{
    BackdropFilterData, ClipData, ClipNodeData, ClipPathData, CompositorScrollNodeRecord, CompositorScrollTable,
    EffectNodeData, EffectsData, ScrollData, SpatialData, StickyData, TransformData, TransformDataRole,
    VisualContextTree,
};
use libgfx_rust::filter::Filter;
use libgfx_rust::path::Path;
use libgfx_rust::{
    Color, CompositingAndBlendingOperator, CornerRadii, FloatMatrix4x4, FloatPoint, FloatRect, FloatSize, IntRect,
    IntSize, ScalingMode, WindingRule, enclosing_int_rect,
};
use std::rc::Rc;
use std::sync::Arc;

pub(crate) const WHITE: Color = Color::from_rgb(255, 255, 255);

/// Colors that tell the parts of a page apart, so that a frame that shows one of them out of place shows other pixels.
pub(crate) fn color_of_part(part: i32) -> Color {
    let mix = (part as u32).wrapping_mul(2_654_435_761);
    Color::from_rgb((mix >> 24) as u8 | 1, (mix >> 16) as u8, (mix >> 8) as u8)
}

pub(crate) struct PageBuilder {
    pub(crate) viewport_size: IntSize,
    pub(crate) tree: VisualContextTree,
    pub(crate) list: DisplayListBuilder,
    pub(crate) scroll_records: Vec<CompositorScrollNodeRecord>,
    pub(crate) viewport: ContextRef,
    pub(crate) document: ContextRef,
}

impl PageBuilder {
    /// A page of the width of the viewport, of which each 100 pixels down have a color of their own.
    pub(crate) fn new(viewport_size: IntSize, page_height: i32) -> Self {
        Self::with_content_from(viewport_size, page_height, 0)
    }

    /// Such a page whose colors start `top` pixels down, as where a header is above them.
    pub(crate) fn with_content_from(viewport_size: IntSize, page_height: i32, top: i32) -> Self {
        let mut tree = VisualContextTree::create_identity();
        let root = tree.append_effect(
            EffectNodeData::Effects(EffectsData {
                isolation: true,
                opacity: 1.0,
                blend_mode: CompositingAndBlendingOperator::Normal,
                filter: None,
                backdrop_filter: None,
            }),
            EffectNodeIndex::NONE,
            VISUAL_VIEWPORT_NODE_INDEX,
            ClipNodeIndex::NONE,
        );
        tree.root_isolation_effect = Some(root);
        let viewport = ContextRef {
            effect: root,
            ..ContextRef::default()
        };
        let mut page = Self {
            viewport_size,
            tree,
            list: DisplayListBuilder::new(),
            scroll_records: Vec::new(),
            viewport,
            document: viewport,
        };
        let scrollport = IntRect::new(0, 0, viewport_size.width, viewport_size.height);
        let largest_offset = FloatPoint {
            x: 0.0,
            y: (page_height - viewport_size.height) as f32,
        };
        page.document = page.scroller(viewport, scrollport, largest_offset);
        // LibWeb tells the compositor of no scroller that has nothing to scroll.
        if largest_offset == FloatPoint::default() {
            page.scroll_records.clear();
        }
        for part in 0..(page_height - top + 99) / 100 {
            let bounds = IntRect::new(0, top + part * 100, viewport_size.width, 100);
            page.fill(bounds, color_of_part(part), page.document);
        }
        page
    }

    pub(crate) fn scroller(
        &mut self,
        parent: ContextRef,
        scrollport_rect: IntRect,
        largest_offset: FloatPoint,
    ) -> ContextRef {
        let mut enclosing_scroller = parent.spatial;
        while enclosing_scroller != VISUAL_VIEWPORT_NODE_INDEX
            && !matches!(
                self.tree.spatial_nodes[enclosing_scroller.0 as usize].data,
                SpatialData::Scroll(_)
            )
        {
            enclosing_scroller = self.tree.spatial_nodes[enclosing_scroller.0 as usize].parent;
        }
        let node = self.tree.append_spatial(
            SpatialData::Scroll(ScrollData {
                state_slot: NO_SCROLL_STATE_SLOT,
                owner_paintable: NodeSlotId::INVALID,
            }),
            parent.spatial,
        );
        self.scroll_records.push(CompositorScrollNodeRecord {
            scroll_node_index: node,
            parent_scroll_node_index: enclosing_scroller,
            scrollport_rect,
            max_scroll_offset: largest_offset,
            is_viewport: self.scroll_records.is_empty(),
            can_be_wheel_scrolled_horizontally: largest_offset.x > 0.0,
            can_be_wheel_scrolled_vertically: largest_offset.y > 0.0,
            ..CompositorScrollNodeRecord::default()
        });
        ContextRef {
            spatial: node,
            ..parent
        }
    }

    pub(crate) fn fill(&mut self, rect: IntRect, color: Color, context: ContextRef) {
        self.list.append(
            &FillRect {
                rect,
                color,
                compositing_and_blending_operator: CompositingAndBlendingOperator::Normal,
                background_color_animation_effect: EffectNodeIndex::NONE,
            },
            &[],
            context,
        );
    }

    pub(crate) fn draw_canvas(&mut self, rect: IntRect, canvas: CanvasId, context: ContextRef) {
        self.list.append(
            &DrawCanvas {
                dst_rect: rect,
                canvas_id: canvas,
                scaling_mode: ScalingMode::Bilinear,
            },
            &[],
            context,
        );
    }

    pub(crate) fn fill_rounded(&mut self, rect: IntRect, radius: i32, color: Color, context: ContextRef) {
        self.list.append(
            &FillRectWithRoundedCorners {
                rect,
                color,
                corner_radii: CornerRadii::uniform(radius),
                background_color_animation_effect: EffectNodeIndex::NONE,
            },
            &[],
            context,
        );
    }

    pub(crate) fn clipped(&mut self, parent: ContextRef, rect: IntRect, radius: i32) -> ContextRef {
        let clip = self
            .tree
            .append_clip(clip_to_rect(rect, radius), parent.clip, parent.spatial);
        ContextRef { clip, ..parent }
    }

    /// Clips to the path along `rect` with its corners rounded or cut off as far as `radius` from each.
    pub(crate) fn clipped_to_path(
        &mut self,
        parent: ContextRef,
        rect: FloatRect,
        radius: f32,
        corners: CornersOfPath,
    ) -> ContextRef {
        let clip = clip_to_path_along(rect, radius, corners);
        let clip = self.tree.append_clip(clip, parent.clip, parent.spatial);
        ContextRef { clip, ..parent }
    }

    /// A box at `rect` of the document that sticks `inset` above the bottom of the viewport within `container`.
    pub(crate) fn stuck_to_bottom(
        &mut self,
        parent: ContextRef,
        rect: IntRect,
        inset: f32,
        container: IntRect,
    ) -> ContextRef {
        let mut sticky = self.sticky_data_of(rect, container);
        sticky.inset_bottom = Some(inset);
        self.sticky(parent, sticky)
    }

    /// A box at `rect` of the document that sticks `inset` below the top of the viewport within `container`.
    pub(crate) fn stuck_to_top(
        &mut self,
        parent: ContextRef,
        rect: IntRect,
        inset: f32,
        container: IntRect,
    ) -> ContextRef {
        let mut sticky = self.sticky_data_of(rect, container);
        sticky.inset_top = Some(inset);
        self.sticky(parent, sticky)
    }

    /// Appends the sticky box, as the page describes one whose containing block is in the nearest sticky box around it.
    pub(crate) fn sticky(&mut self, parent: ContextRef, mut sticky: StickyData) -> ContextRef {
        let mut ancestor = parent.spatial;
        while ancestor != self.document.spatial {
            let node = &self.tree.spatial_nodes[ancestor.0 as usize];
            if matches!(node.data, SpatialData::Sticky(_)) {
                sticky.parent_sticky = Some(ancestor);
                sticky.containing_block_sticky = Some(ancestor);
                break;
            }
            ancestor = node.parent;
        }
        ContextRef {
            spatial: self.tree.append_spatial(SpatialData::Sticky(sticky), parent.spatial),
            ..parent
        }
    }

    pub(crate) fn sticky_data_of(&self, rect: IntRect, container: IntRect) -> StickyData {
        let rect = rect.to_float();
        let mut sticky =
            StickyData::unconstrained(self.document.spatial, None, NO_SCROLL_STATE_SLOT, NodeSlotId::INVALID);
        sticky.position_relative_to_scroller = FloatPoint { x: rect.x, y: rect.y };
        sticky.border_box_origin = sticky.position_relative_to_scroller;
        sticky.border_box_size = FloatSize {
            width: rect.width,
            height: rect.height,
        };
        sticky.scrollport_size = FloatSize {
            width: self.viewport_size.width as f32,
            height: self.viewport_size.height as f32,
        };
        sticky.containing_block_region = container.to_float();
        sticky
    }

    /// A box within `bounds` whose transform the page says will change.
    pub(crate) fn box_to_move(&mut self, parent: ContextRef, bounds: IntRect) -> ContextRef {
        self.box_with_transform(parent, bounds, TransformDataRole::CssTransformThatWillChange)
    }

    /// A box within `bounds` with a transform that the page says nothing of.
    pub(crate) fn box_to_move_without_a_word(&mut self, parent: ContextRef, bounds: IntRect) -> ContextRef {
        self.box_with_transform(parent, bounds, TransformDataRole::CssTransform)
    }

    pub(crate) fn box_with_transform(
        &mut self,
        parent: ContextRef,
        bounds: IntRect,
        role: TransformDataRole,
    ) -> ContextRef {
        let transform = SpatialData::Transform(TransformData {
            matrix: FloatMatrix4x4::identity(),
            origin: FloatPoint::default(),
            sorting_context_root_index: None,
            flattens_inherited_transform: false,
            role,
            synthetic_plane: false,
            establishes_sorting_context: false,
            bounds: bounds.to_float(),
        });
        ContextRef {
            spatial: self.tree.append_spatial(transform, parent.spatial),
            ..parent
        }
    }

    /// Has the compositor move a box down over half a second, over and over, in steps that show each position between.
    pub(crate) fn animate_down_in_steps(&mut self, moved_box: ContextRef, by: f32, step_count: i32) {
        const POSITION_WHERE_THE_FIRST_STEP_IS_AT_THE_START: u8 = 1;
        let keyframe = |offset: f64, translation: f32| VisualAnimationKeyframe {
            offset,
            easing: Easing::Steps {
                interval_count: step_count,
                position: POSITION_WHERE_THE_FIRST_STEP_IS_AT_THE_START,
            },
            value: VisualAnimationValue::Transform(vec![
                VisualAnimationTransformOperation::new(
                    FfiVisualAnimationTransformOperationKind::TranslateY,
                    &[translation],
                )
                .unwrap(),
            ]),
        };
        let mut animations = self.tree.visual_animations().to_vec();
        animations.push(VisualAnimation {
            target_kind: FfiVisualAnimationTargetKind::Transform,
            node_indices: vec![moved_box.spatial.0],
            timing: AnimationEffectTiming {
                iteration_duration: TimeValue::milliseconds(500.0),
                ..VisualAnimation::default().timing
            },
            keyframes: vec![keyframe(0.0, 0.0), keyframe(1.0, by)],
            ..VisualAnimation::default()
        });
        self.tree.set_visual_animations(animations);
    }

    /// Has the compositor fade a group out and back in over a second, over and over.
    pub(crate) fn animate_opacity(&mut self, group: ContextRef) {
        let keyframe = |offset: f64, opacity: f32| VisualAnimationKeyframe {
            offset,
            easing: Easing::default(),
            value: VisualAnimationValue::Opacity(opacity),
        };
        let mut animations = self.tree.visual_animations().to_vec();
        animations.push(VisualAnimation {
            target_kind: FfiVisualAnimationTargetKind::Opacity,
            node_indices: vec![group.effect.0],
            timing: AnimationEffectTiming {
                iteration_duration: TimeValue::milliseconds(1000.0),
                ..VisualAnimation::default().timing
            },
            keyframes: vec![keyframe(0.0, 1.0), keyframe(0.5, 0.0), keyframe(1.0, 1.0)],
            ..VisualAnimation::default()
        });
        self.tree.set_visual_animations(animations);
    }

    pub(crate) fn group(&mut self, parent: ContextRef, opacity: f32) -> ContextRef {
        self.tree.append_effect_node_under(parent, group_of_opacity(opacity))
    }

    /// A group whose colors are multiplied with those of what is below it.
    pub(crate) fn multiplied(&mut self, parent: ContextRef) -> ContextRef {
        self.group_with(parent, |effects| {
            effects.blend_mode = CompositingAndBlendingOperator::Multiply;
        })
    }

    pub(crate) fn blurred(&mut self, parent: ContextRef, blur: f32) -> ContextRef {
        self.group_with(parent, |effects| {
            effects.filter = Some(Arc::new(Filter::blur(blur, blur, None).serialize()));
        })
    }

    fn group_with(&mut self, parent: ContextRef, change: impl FnOnce(&mut EffectsData)) -> ContextRef {
        let mut group = group_of_opacity(1.0);
        if let EffectNodeData::Effects(effects) = &mut group {
            change(effects);
        }
        self.tree.append_effect_node_under(parent, group)
    }

    pub(crate) fn frosted(&mut self, parent: ContextRef, region: IntRect, radius: i32, blur: f32) -> ContextRef {
        let inside = self.tree.append_effect_node_under(
            parent,
            EffectNodeData::Effects(EffectsData {
                isolation: false,
                opacity: 1.0,
                blend_mode: CompositingAndBlendingOperator::Normal,
                filter: None,
                backdrop_filter: Some(BackdropFilterData {
                    filter: Arc::new(Filter::blur(blur, blur, None).serialize()),
                    region,
                    corner_radii: CornerRadii::uniform(radius),
                }),
            }),
        );
        self.list.append(&BackdropFilterRegion { rect: region }, &[], inside);
        inside
    }

    /// A pill that filters what is below it and holds a label, as the buttons over a gallery do.
    pub(crate) fn frosted_pill(&mut self, parent: ContextRef, rect: IntRect, blur: f32) -> ContextRef {
        let pill = self.frosted(parent, rect, rect.height / 2, blur);
        self.fill_rounded(rect, rect.height / 2, Color::from_rgba(255, 255, 255, 96), pill);
        let label = rect.inflated_edges(-rect.height / 3, -rect.height / 2, -rect.height / 3, -rect.height / 2);
        self.fill(label, Color::from_rgb(20, 20, 20), pill);
        pill
    }

    /// The list of the page under `tree`, a tree of the same nodes.
    pub(crate) fn list_recorded_under(self, tree: Arc<VisualContextTree>) -> DisplayList {
        let epoch = tree.structural_epoch;
        let storage = DisplayListStorage::recorded(&self.list.finish(), tree);
        DisplayList::new(storage, 1, epoch, None, Some(WHITE), WHITE)
    }

    pub(crate) fn finish(mut self) -> Page {
        let table = CompositorScrollTable {
            nodes: self.scroll_records.into(),
            ..CompositorScrollTable::default()
        };
        let table_is_empty = table.nodes.is_empty();
        assert!(self.tree.set_compositor_scroll_table(table) || table_is_empty);
        let tree = Arc::new(self.tree);
        let storage = DisplayListStorage::recorded(&self.list.finish(), tree.clone());
        Page {
            viewport_size: self.viewport_size,
            list: Rc::new(DisplayList::new(
                storage,
                1,
                tree.structural_epoch,
                None,
                Some(WHITE),
                WHITE,
            )),
            tree,
            document: self.document.spatial,
        }
    }
}

pub(crate) fn group_of_opacity(opacity: f32) -> EffectNodeData {
    EffectNodeData::Effects(EffectsData {
        isolation: false,
        opacity,
        blend_mode: CompositingAndBlendingOperator::Normal,
        filter: None,
        backdrop_filter: None,
    })
}

fn clip_to_rect(rect: IntRect, radius: i32) -> ClipNodeData {
    ClipNodeData::Rect(ClipData {
        rect: rect.to_float(),
        corner_radii: CornerRadii::uniform(radius),
        mode: ClipMode::Intersect,
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum CornersOfPath {
    /// The path is traced as by LibWeb for `clip-path: inset()`.
    Rounded,
    /// The path is no rounded rect, which a painter can clip to in another way.
    CutOff,
}

fn clip_to_path_along(rect: FloatRect, radius: f32, corners: CornersOfPath) -> ClipNodeData {
    let (left, top, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());
    let mut path = Path::new();
    path.move_to(FloatPoint {
        x: left + radius,
        y: top,
    });
    let side_and_corner_after_it = [
        ((right - radius, top), (right, top + radius)),
        ((right, bottom - radius), (right - radius, bottom)),
        ((left + radius, bottom), (left, bottom - radius)),
        ((left, top + radius), (left + radius, top)),
    ];
    for (end_of_side, end_of_corner) in side_and_corner_after_it {
        let point = |(x, y)| FloatPoint { x, y };
        path.line_to(point(end_of_side));
        if radius > 0.0 {
            match corners {
                CornersOfPath::Rounded => path.arc_to(point(end_of_corner), radius, false, true),
                CornersOfPath::CutOff => path.line_to(point(end_of_corner)),
            }
        }
    }
    path.close();
    ClipNodeData::Path(ClipPathData {
        bounding_rect: enclosing_int_rect(rect),
        path: Arc::new(path),
        fill_rule: WindingRule::Nonzero,
    })
}

fn set_clip(tree: &mut VisualContextTree, clipped: ContextRef, data: ClipNodeData) {
    let mut node = tree.clip_nodes[clipped.clip.0 as usize].clone();
    node.data = data;
    assert!(tree.replace_clip_node(clipped.clip, node));
}

/// Has a context that `PageBuilder::clipped` made clip to another rect.
pub(crate) fn set_clip_rect(tree: &mut VisualContextTree, clipped: ContextRef, rect: IntRect, radius: i32) {
    set_clip(tree, clipped, clip_to_rect(rect, radius));
}

/// Has a context that `PageBuilder::clipped_to_path` made clip to the path along another rect.
pub(crate) fn set_clip_path(
    tree: &mut VisualContextTree,
    clipped: ContextRef,
    rect: FloatRect,
    radius: f32,
    corners: CornersOfPath,
) {
    set_clip(tree, clipped, clip_to_path_along(rect, radius, corners));
}

pub(crate) fn set_matrix(tree: &mut VisualContextTree, moved_box: ContextRef, matrix: FloatMatrix4x4) {
    change_transform(tree, moved_box, |transform| transform.matrix = matrix);
}

/// Has the box transform what is in it around its middle, as every box does whose page does not say otherwise.
pub(crate) fn set_matrix_around_middle(tree: &mut VisualContextTree, moved_box: ContextRef, matrix: FloatMatrix4x4) {
    change_transform(tree, moved_box, |transform| {
        transform.matrix = matrix;
        transform.origin = FloatPoint {
            x: transform.bounds.x + transform.bounds.width / 2.0,
            y: transform.bounds.y + transform.bounds.height / 2.0,
        };
    });
}

fn change_transform(tree: &mut VisualContextTree, moved_box: ContextRef, change: impl FnOnce(&mut TransformData)) {
    let mut node = tree.spatial_nodes[moved_box.spatial.0 as usize].clone();
    let SpatialData::Transform(transform) = &mut node.data else {
        unreachable!("the box has a transform")
    };
    change(transform);
    assert!(tree.replace_spatial_node(moved_box.spatial, node));
}

pub(crate) fn set_opacity(tree: &mut VisualContextTree, group: ContextRef, opacity: f32) {
    let mut node = tree.effect_nodes[group.effect.0 as usize].clone();
    let EffectNodeData::Effects(effects) = &mut node.data else {
        unreachable!("the group has an opacity")
    };
    effects.opacity = opacity;
    assert!(tree.replace_effect_node(group.effect, node));
}

pub(crate) struct Page {
    pub(crate) viewport_size: IntSize,
    pub(crate) tree: Arc<VisualContextTree>,
    pub(crate) list: Rc<DisplayList>,
    pub(crate) document: SpatialNodeIndex,
}

impl Page {
    /// The list as WebContent sends it, with what the compositor needs to know to scroll the page by itself.
    pub(crate) fn list_for_scrolling(&self) -> DisplayList {
        DisplayList::new(
            self.list.storage().clone(),
            self.list.id(),
            self.tree.structural_epoch,
            Some(AsyncScrollingMetadata {
                document_id: Some(UniqueNodeId(1)),
                viewport_rect: IntRect::new(0, 0, self.viewport_size.width, self.viewport_size.height),
                wheel_event_listener_state_generation: 0,
                has_blocking_wheel_event_listeners: false,
                has_blocking_wheel_event_region_covering_viewport: false,
                viewport_keeps_horizontal_scrolls: false,
                viewport_keeps_vertical_scrolls: false,
                device_pixels_per_css_pixel: 1.0,
            }),
            self.list.surface_clear_color(),
            self.list.root_group_color(),
        )
    }
}
