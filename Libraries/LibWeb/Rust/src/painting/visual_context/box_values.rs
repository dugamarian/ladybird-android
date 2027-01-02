/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The short way to update a box whose style only gives its nodes other values, as one that a script or an animation
//! moves has in every frame.

use super::*;
use crate::layout::node_data::{CompositorAnimationFrameKind, NodeFlag, NodeSlotId};
use crate::layout::node_facts::NodeShape;
use crate::painting::host::FfiVisualContextTreeInputs;
use crate::painting::paint_read::PaintRow;
use crate::painting::paintable_data::PaintableFlag;
use crate::painting::paintable_rows::PaintableRowsRead;
use crate::painting::{css_filter, style_queries};

/// The values that the transform and the effects of a box have now, for the nodes the box has.
pub(crate) struct BoxNodeValues {
    transform: Option<(SpatialNodeIndex, TransformData)>,
    effects: Option<(EffectNodeIndex, EffectsData)>,
}

impl BoxNodeValues {
    /// The values for the nodes of `slot`, a box whose geometry is that of its last build and whose style has since
    /// changed in no more than values, under a parent that gives it the contexts `input`. None where building the box
    /// could change more than these values.
    pub(crate) fn of(
        layout_arena: &impl PaintableRowsRead,
        tree: &VisualContextTree,
        slot: NodeSlotId,
        input: &DescendantVisualContexts,
        tree_inputs: &FfiVisualContextTreeInputs,
    ) -> Option<Self> {
        let pixel_ratio = tree_inputs.device_pixels_per_css_pixel;
        let record = layout_arena.paintable_visual_context_record(slot)?;
        if *record.inherited_input != *input {
            return None;
        }
        let handles = layout_arena.paintable_visual_context_node_handles(slot)?;
        let data = layout_arena.paintable_data(slot);
        let row = layout_arena.node(slot)?;
        let style = row.style()?;

        // NB: These take more from the style than the values of their own transform and effects nodes: the root element
        //     shows the background of the body, a box in an SVG image has its transform from its geometry too, a snap
        //     area its identity from its style, and an anchor-positioned box its scroll shifts from other boxes.
        if style_queries::kind_is_svg_element_box(row.kind())
            || style_queries::node_is_root_element(layout_arena, slot)
            || row.flags() & NodeFlag::HasPreserve3dTransformStyle as u32 != 0
            || row.compositor_animation_frame_kinds() & CompositorAnimationFrameKind::BackgroundColor as u8 != 0
            || style.transform().has_offset_path
            || style.transform().has_perspective
            || style.has_scroll_snap_alignment()
            || data.node_identity != 0
            || !handles.backgrounds.is_empty()
            || !layout_arena.default_scroll_shift_anchor(slot).is_invalid()
        {
            return None;
        }

        let mut transform_node = None;
        for &index in &handles.spatial {
            match &tree.spatial_nodes[index.0 as usize].data {
                SpatialData::Transform(transform) if transform.role.is_css_transform() && transform_node.is_none() => {
                    transform_node = Some((index, transform));
                }
                SpatialData::BackfaceVisibility(_) => {}
                _ => return None,
            }
        }
        // NB: The clip of what overflows the box can reach out by another overflow-clip-margin, and a path comes out of
        //     each build as another one.
        if !handles.descendant_clips.is_empty()
            || handles
                .chain_clips
                .iter()
                .any(|index| matches!(tree.clip_nodes[index.0 as usize].data, ClipNodeData::Path(_)))
        {
            return None;
        }
        let transform = match (
            super::node_values::compute_transform(layout_arena, slot, pixel_ratio),
            transform_node,
        ) {
            (None, None) => None,
            (Some((transform, is_invertible)), Some((index, current)))
                if transform.role == current.role
                    && is_invertible != data.has_flag(PaintableFlag::HasNonInvertibleCssTransform) =>
            {
                let transform = TransformData {
                    sorting_context_root_index: current.sorting_context_root_index,
                    flattens_inherited_transform: current.flattens_inherited_transform,
                    synthetic_plane: current.synthetic_plane,
                    establishes_sorting_context: current.establishes_sorting_context,
                    ..transform
                };
                Some((index, transform))
            }
            _ => return None,
        };

        // NB: An SVG filter has its bounds from the geometry of the box, and a backdrop filter a place of its own among
        //     the nodes, as does a filter.
        let filter = &style.effects().filter;
        if css_filter::contains_url(filter)
            || style.effects().backdrop_filter.operations.length != 0
            || layout_arena.committed_side_data(slot).svg_filter_bounds.is_some()
        {
            return None;
        }
        let effects_node = match handles.effects.as_slice() {
            [] => None,
            &[index] => match &tree.effect_nodes[index.0 as usize].data {
                EffectNodeData::Effects(effects) if effects.backdrop_filter.is_none() => Some((index, effects)),
                _ => return None,
            },
            _ => return None,
        };
        let resolved = super::node_values::resolve_effects_data(
            layout_arena,
            slot,
            pixel_ratio,
            tree_inputs.force_dark,
            record.stacking_context.establishes_stacking_context,
        )?;
        let effects = match (resolved.effects, effects_node) {
            (None, None) => None,
            (Some(effects), Some((index, current))) if effects.filter.is_some() == current.filter.is_some() => {
                Some((index, effects))
            }
            _ => return None,
        };
        Some(Self { transform, effects })
    }

    pub(crate) fn write(self, tree: &mut VisualContextTree) {
        if let Some((index, transform)) = self.transform {
            let parent = tree.spatial_nodes[index.0 as usize].parent;
            tree.replace_spatial_node(
                index,
                SpatialNode {
                    data: SpatialData::Transform(transform),
                    parent,
                },
            );
        }
        if let Some((index, effects)) = self.effects {
            let EffectNode {
                parent,
                spatial,
                output_clip,
                ..
            } = tree.effect_nodes[index.0 as usize];
            tree.replace_effect_node(
                index,
                EffectNode::new(EffectNodeData::Effects(effects), parent, spatial, output_clip),
            );
        }
    }
}
