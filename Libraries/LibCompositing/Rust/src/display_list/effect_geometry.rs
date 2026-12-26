/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where each effect's content lies and where its output lands, in the effect's own space.
//!
//! A filter applies in its effect node's space, while what the effect composites can be drawn in
//! descendant spaces, or in the space of a positioned descendant that escapes the effect's
//! subtree. Content is therefore mapped into each effect's space before that effect's filter
//! spreads it, and an effect's output becomes part of its parent's content.

use crate::display_list::commands::{DisplayListCommandRun, EffectNodeIndex, SpatialNodeIndex};
use crate::display_list::placement::{
    ANTIALIASING_MARGIN_IN_DEVICE_PIXELS, RasterSpaceGeometry, enclosing_int_rect_within_extent_limit, is_finite_rect,
};
use crate::display_list::reach::Reach;
use crate::display_list::window_server_placement::backdrop_holds_what_is_drawn_outside_every_layer;
use crate::easing::Easing;
use crate::fast_hash::FastMap;
use crate::filter_bytes::filter_functions_graph;
use crate::host::FfiVisualAnimationTargetKind;
use crate::visual_animation::VisualAnimationValue;
use crate::visual_context::{
    EffectNode, EffectNodeData, SpatialNodeTransforms, VisualContextTree, WorldTransformsWorkedOutAsRead,
};
use libgfx_rust::filter::Filter;
use libgfx_rust::{FloatMatrix4x4, FloatRect, IntRect};
use std::collections::HashMap;

/// Where content lies in an effect's space. It reaches anywhere through a filter that paints everywhere, or from a space
/// where it lies partly behind the eye or does not project back onto the effect's plane in front of the eye.
pub type Extent = Reach<FloatRect>;

pub(crate) const LARGEST_FILTER_READ_REACH_IN_DEVICE_PIXELS: f32 = 2048.0;

pub(crate) fn filter_read_reach_in_device_pixels(filter: &[u8], effect_to_device: &FloatMatrix4x4) -> Option<i32> {
    let effect_plane_to_device = effect_to_device.flattened();
    if !effect_plane_to_device.is_2d_affine() {
        return None;
    }
    let probe = FloatRect::new(0.0, 0.0, 1.0, 1.0);
    let changed_output_bounds_of_probe = Filter::serialized_changed_output_bounds(filter, probe)?;
    let reach_in_effect_space = [
        probe.x - changed_output_bounds_of_probe.x,
        changed_output_bounds_of_probe.right() - probe.right(),
        probe.y - changed_output_bounds_of_probe.y,
        changed_output_bounds_of_probe.bottom() - probe.bottom(),
    ]
    .into_iter()
    .fold(0.0f32, f32::max);
    let affine = effect_plane_to_device.extract_2d_affine();
    // A point of the effect's space lands at the device x of a·x + c·y and at the device y of b·x + d·y.
    let largest_stretch_along_a_device_axis =
        (affine.a().abs() + affine.c().abs()).max(affine.b().abs() + affine.d().abs());
    let reach_in_device_pixels = (reach_in_effect_space * largest_stretch_along_a_device_axis).ceil()
        + ANTIALIASING_MARGIN_IN_DEVICE_PIXELS as f32;
    (reach_in_device_pixels.is_finite() && reach_in_device_pixels <= LARGEST_FILTER_READ_REACH_IN_DEVICE_PIXELS)
        .then_some(reach_in_device_pixels as i32)
}

/// How far past each pixel the filter of an effect the compositor composites reads what is composited inside it, in
/// device pixels. Placing a list composites no filter that reads farther than is followed, so that limit stands in only
/// while a transform the compositor animates scales a filter past what placing saw.
pub fn composited_filter_read_reach_in_device_pixels(filter: &[u8], effect_to_device: &FloatMatrix4x4) -> i32 {
    filter_read_reach_in_device_pixels(filter, effect_to_device)
        .unwrap_or(LARGEST_FILTER_READ_REACH_IN_DEVICE_PIXELS as i32)
}

/// Where a backdrop filter reads, in the raster coordinates of the space: its region, and how far its filter reaches
/// past it.
pub fn backdrop_filter_read_reach(
    tree: &VisualContextTree,
    geometry: &RasterSpaceGeometry,
    effect: EffectNodeIndex,
) -> Reach<IntRect> {
    let effect_node = &tree.effect_nodes[effect.0 as usize];
    let EffectNodeData::Effects(effects) = &effect_node.data else {
        return Reach::Anywhere;
    };
    let Some(backdrop) = &effects.backdrop_filter else {
        return Reach::Anywhere;
    };
    let effect_to_device = geometry.world.draw_matrix(effect_node.spatial);
    let Some(read_reach_in_device_pixels) = filter_read_reach_in_device_pixels(&backdrop.filter, &effect_to_device)
    else {
        return Reach::Anywhere;
    };
    let backdrop_region = geometry
        .world
        .map_rect_to_root(effect_node.spatial, backdrop.region.to_float());
    if !is_finite_rect(backdrop_region) {
        return Reach::Anywhere;
    }
    Reach::Within(enclosing_int_rect_within_extent_limit(backdrop_region).inflated_edges(
        read_reach_in_device_pixels,
        read_reach_in_device_pixels,
        read_reach_in_device_pixels,
        read_reach_in_device_pixels,
    ))
}

/// Whether a backdrop filter reads nothing past each pixel, or only through blurs that mirror at the edge of what they
/// read, so that what it reads past the edge of the frame does not show.
pub(crate) fn backdrop_filter_reads_nothing_past_mirrored_edge(filter: &[u8]) -> bool {
    let probe = FloatRect::new(0.0, 0.0, 1.0, 1.0);
    let reads_past_each_pixel = Filter::serialized_changed_output_bounds(filter, probe) != Some(probe);
    !reads_past_each_pixel || Filter::serialized_has_mirroring_blur(filter)
}

/// Whether an effect filters the page below it, and reads nothing past the edge it mirrors at. As far as the tree tells,
/// the compositor composites such an effect wherever it is, and the frame draws its backdrop filter through the
/// transforms and within the clips of the frame. A raster of what the effect holds can so be moved and clipped as any
/// other, though the filter reads what is below it.
pub(crate) fn effect_filters_page_within_mirrored_edge(tree: &VisualContextTree, effect: EffectNodeIndex) -> bool {
    let EffectNodeData::Effects(effects) = &tree.effect_nodes[effect.0 as usize].data else {
        return false;
    };
    effects
        .backdrop_filter
        .as_ref()
        .is_some_and(|backdrop_filter| backdrop_filter_reads_nothing_past_mirrored_edge(&backdrop_filter.filter))
        && backdrop_holds_what_is_drawn_outside_every_layer(tree, effect)
}

/// The rect a mask lets what it masks show within, in the raster coordinates of the space. None for an effect that is
/// no mask, or for a mask whose rect does not bound it there.
pub fn mask_rect_in_raster_space(
    tree: &VisualContextTree,
    geometry: &RasterSpaceGeometry,
    effect: EffectNodeIndex,
) -> Option<IntRect> {
    let effect_node = &tree.effect_nodes[effect.0 as usize];
    let EffectNodeData::Mask(mask) = &effect_node.data else {
        return None;
    };
    if !geometry.world.draw_matrix(effect_node.spatial).is_2d_affine() {
        return None;
    }
    let mask_rect = geometry
        .world
        .map_rect_to_root(effect_node.spatial, mask.rect.to_float());
    is_finite_rect(mask_rect).then(|| enclosing_int_rect_within_extent_limit(mask_rect))
}

fn extent_mapped_between_spaces(
    extent: Extent,
    world: &WorldTransformsWorkedOutAsRead<'_>,
    from: SpatialNodeIndex,
    to: SpatialNodeIndex,
) -> Extent {
    match extent {
        Extent::Within(rect) => world
            .bounds_of_rect_mapped_between_spaces(rect, from, to)
            .map_or(Extent::Anywhere, Extent::Within),
        extent => extent,
    }
}

/// Where an effect paints what it composites, given that content in the effect's space.
pub fn effect_output_extent(node: &EffectNode, content: Extent) -> Extent {
    let Extent::Within(rect) = content else {
        return content;
    };
    let EffectNodeData::Effects(effects) = &node.data else {
        return content;
    };
    let Some(filter) = effects.filter.as_deref() else {
        return content;
    };
    if !Filter::serialized_may_affect_output_bounds(filter) {
        return content;
    }
    Filter::serialized_output_bounds(filter, rect).map_or(Extent::Anywhere, Extent::Within)
}

fn output_extent_of_content_change(node: &EffectNode, content_change_in_effect_space: Extent) -> Extent {
    let Extent::Within(rect) = content_change_in_effect_space else {
        return content_change_in_effect_space;
    };
    let EffectNodeData::Effects(effects) = &node.data else {
        return content_change_in_effect_space;
    };
    let Some(filter) = effects.filter.as_deref() else {
        return content_change_in_effect_space;
    };
    Filter::serialized_changed_output_bounds(filter, rect).map_or(Extent::Anywhere, Extent::Within)
}

/// The effect's filter, where it can spread its content outside its bounds.
pub fn spreading_filter_of(node: &EffectNode) -> Option<&[u8]> {
    let EffectNodeData::Effects(effects) = &node.data else {
        return None;
    };
    effects
        .filter
        .as_deref()
        .map(|filter| &filter[..])
        .filter(|filter| Filter::serialized_may_affect_output_bounds(filter))
}

/// Whether the filter can show its content away from where the content is drawn, as an offset does.
pub fn filter_moves_what_it_filters(node: &EffectNode) -> bool {
    matches!(&node.data, EffectNodeData::Effects(effects)
        if effects.filter.as_deref().is_some_and(|filter| Filter::serialized_may_move_its_source(filter)))
}

/// Whether the effect's filter can spread its content outside its bounds at some sample of the animations of the tree:
/// the filter the tree holds or one a keyframe of a filter animation of the effect gives it can.
pub fn filter_may_spread_at_some_sample(tree: &VisualContextTree, effect: EffectNodeIndex) -> bool {
    spreading_filter_of(&tree.effect_nodes[effect.0 as usize]).is_some()
        || tree.some_keyframe_filter_of_effect_spreads(effect)
}

fn easing_stays_within_unit_interval(easing: &Easing) -> bool {
    match easing {
        Easing::Linear(points) => points.iter().all(|point| (0.0..=1.0).contains(&point.output)),
        Easing::CubicBezier { y1, y2, .. } => (0.0..=1.0).contains(y1) && (0.0..=1.0).contains(y2),
        Easing::Steps { .. } => true,
    }
}

/// The filters the keyframes of the filter animations of a tree give the effects they animate, which placing follows
/// along with the filters the tree holds, so that what it decides of a filter holds for every sample.
pub struct KeyframeFiltersOfEffects {
    by_effect_index: HashMap<u32, KeyframeFilters>,
}

#[derive(Default)]
struct KeyframeFilters {
    /// One per keyframe that gives the effect a filter.
    filters: Vec<Vec<u8>>,
    /// Whether a sample can take a value past those of the two keyframes it is between, as an easing that overshoots
    /// does.
    samples_can_pass_keyframes: bool,
}

impl KeyframeFiltersOfEffects {
    pub fn of(tree: &VisualContextTree) -> Self {
        let mut by_effect_index: HashMap<u32, KeyframeFilters> = HashMap::new();
        for animation in tree
            .visual_animations()
            .iter()
            .filter(|animation| animation.target_kind == FfiVisualAnimationTargetKind::Filter)
        {
            let samples_can_pass_keyframes = !easing_stays_within_unit_interval(&animation.easing)
                || animation
                    .keyframes
                    .iter()
                    .any(|keyframe| !easing_stays_within_unit_interval(&keyframe.easing));
            let filters: Vec<Vec<u8>> = animation
                .keyframes
                .iter()
                .filter_map(|keyframe| match &keyframe.value {
                    VisualAnimationValue::Filter(functions) => {
                        filter_functions_graph(functions.iter().copied().map(Filter::from))
                            .map(|graph| graph.serialize())
                    }
                    _ => None,
                })
                .collect();
            for &effect_index in &animation.node_indices {
                let keyframe_filters = by_effect_index.entry(effect_index).or_default();
                keyframe_filters.filters.extend(filters.iter().cloned());
                keyframe_filters.samples_can_pass_keyframes |= samples_can_pass_keyframes;
            }
        }
        Self { by_effect_index }
    }

    /// Whether the effect's filter can show its content away from where the content is drawn at some sample.
    pub fn filter_may_move_what_it_filters(&self, tree: &VisualContextTree, effect: EffectNodeIndex) -> bool {
        filter_moves_what_it_filters(&tree.effect_nodes[effect.0 as usize])
            || self.by_effect_index.get(&effect.0).is_some_and(|keyframe_filters| {
                keyframe_filters
                    .filters
                    .iter()
                    .any(|filter| Filter::serialized_may_move_its_source(filter))
            })
    }

    /// How far past each pixel the effect's filter reads at any sample, in device pixels where `effect_to_device` maps
    /// the space of the effect, or none where that is not known or is farther than tiles are followed.
    pub fn filter_read_reach_in_device_pixels(
        &self,
        tree: &VisualContextTree,
        effect: EffectNodeIndex,
        effect_to_device: &FloatMatrix4x4,
    ) -> Option<i32> {
        let keyframe_filters = self.by_effect_index.get(&effect.0);
        let spreading_keyframe_filters = keyframe_filters
            .into_iter()
            .flat_map(|keyframe_filters| keyframe_filters.filters.iter())
            .map(|filter| &filter[..])
            .filter(|filter| Filter::serialized_may_affect_output_bounds(filter));
        if keyframe_filters.is_some_and(|keyframe_filters| keyframe_filters.samples_can_pass_keyframes)
            && spreading_keyframe_filters.clone().next().is_some()
        {
            return None;
        }
        spreading_filter_of(&tree.effect_nodes[effect.0 as usize])
            .into_iter()
            .chain(spreading_keyframe_filters)
            .try_fold(0, |read_reach, filter| {
                Some(read_reach.max(filter_read_reach_in_device_pixels(filter, effect_to_device)?))
            })
    }
}

/// Per effect, the nearest effect at or above it for which `holds` holds, or `EffectNodeIndex::NONE`.
pub(crate) fn nearest_effects_at_or_above_where(
    tree: &VisualContextTree,
    holds: impl Fn(EffectNodeIndex, &EffectNode) -> bool,
) -> Vec<EffectNodeIndex> {
    let mut nearest = vec![EffectNodeIndex::NONE; tree.effect_nodes.len()];
    tree.visit_effect_nodes_parents_first(|index| {
        let node = &tree.effect_nodes[index];
        nearest[index] = if holds(EffectNodeIndex(index as u32), node) {
            EffectNodeIndex(index as u32)
        } else if node.parent.is_none() {
            EffectNodeIndex::NONE
        } else {
            nearest[node.parent.0 as usize]
        };
    });
    nearest
}

/// Per effect, the effects at and above it whose filters a raster of content under it draws: the nearest of them whose
/// filter spreads its content, and, where any does, the outermost of them that holds a filter or a backdrop filter,
/// whose output clip bounds how far they spread it.
#[derive(Default)]
pub struct FiltersOfEffects {
    nearest_spreading_effect_by_effect_index: Vec<EffectNodeIndex>,
    outermost_effect_with_filter_if_spread_by_effect_index: Vec<EffectNodeIndex>,
}

impl FiltersOfEffects {
    /// With `innermost_composited_effect_by_effect_index`, only the filters inside the innermost composited effect at or
    /// above each effect, which a raster leaves out with the effects around it. With `at_some_sample`, the filters of
    /// every sample of the animations of the tree: a filter that may spread at some sample spreads, and an effect whose
    /// filter an animation animates holds a filter.
    pub fn of(
        tree: &VisualContextTree,
        innermost_composited_effect_by_effect_index: Option<&[EffectNodeIndex]>,
        at_some_sample: bool,
    ) -> Self {
        let effect_count = tree.effect_nodes.len();
        let mut nearest_spreading_effect_by_effect_index = vec![EffectNodeIndex::NONE; effect_count];
        let mut outermost_effect_with_filter_by_effect_index = vec![EffectNodeIndex::NONE; effect_count];
        tree.visit_effect_nodes_parents_first(|index| {
            let node = &tree.effect_nodes[index];
            let effect = EffectNodeIndex(index as u32);
            let innermost_composited_effect = innermost_composited_effect_by_effect_index
                .map_or(EffectNodeIndex::NONE, |innermost_composited_effects| {
                    innermost_composited_effects[index]
                });
            if innermost_composited_effect == effect {
                return;
            }
            let parent_is_inside_same_composited_effect =
                !node.parent.is_none() && node.parent != innermost_composited_effect;
            let value_of_parent = |values: &[EffectNodeIndex]| {
                if parent_is_inside_same_composited_effect {
                    values[node.parent.0 as usize]
                } else {
                    EffectNodeIndex::NONE
                }
            };
            let spreads = if at_some_sample {
                filter_may_spread_at_some_sample(tree, effect)
            } else {
                spreading_filter_of(node).is_some()
            };
            let holds_filter = matches!(&node.data, EffectNodeData::Effects(effects)
                if effects.filter.is_some() || effects.backdrop_filter.is_some())
                || (at_some_sample
                    && matches!(node.data, EffectNodeData::Effects(_))
                    && tree.effect_filter_is_animated(effect));
            nearest_spreading_effect_by_effect_index[index] = if spreads {
                effect
            } else {
                value_of_parent(&nearest_spreading_effect_by_effect_index)
            };
            let outermost_effect_with_filter_above = value_of_parent(&outermost_effect_with_filter_by_effect_index);
            outermost_effect_with_filter_by_effect_index[index] = if !outermost_effect_with_filter_above.is_none() {
                outermost_effect_with_filter_above
            } else if holds_filter {
                effect
            } else {
                EffectNodeIndex::NONE
            };
        });
        let outermost_effect_with_filter_if_spread_by_effect_index = outermost_effect_with_filter_by_effect_index
            .into_iter()
            .zip(&nearest_spreading_effect_by_effect_index)
            .map(|(outermost, nearest_spreading)| {
                if nearest_spreading.is_none() {
                    EffectNodeIndex::NONE
                } else {
                    outermost
                }
            })
            .collect();
        Self {
            nearest_spreading_effect_by_effect_index,
            outermost_effect_with_filter_if_spread_by_effect_index,
        }
    }

    pub(crate) fn nearest_spreading_effect_at_or_above(&self, effect: EffectNodeIndex) -> EffectNodeIndex {
        self.nearest_spreading_effect_by_effect_index
            .get(effect.0 as usize)
            .copied()
            .unwrap_or(EffectNodeIndex::NONE)
    }

    /// The effect whose output clip bounds how far the filters at and above `effect` spread its content, if any does.
    pub(crate) fn effect_bounding_spread_of(&self, effect: EffectNodeIndex) -> Option<EffectNodeIndex> {
        self.outermost_effect_with_filter_if_spread_by_effect_index
            .get(effect.0 as usize)
            .copied()
            .filter(|effect| !effect.is_none())
    }
}

/// Where a change to content drawn within `rect` in `space` under `effect` can show once every filter of `filters` above
/// it has spread it, in the space of the outermost of those filters. Changes to separate parts of the content can be
/// followed one at a time and united.
pub fn changed_extent_through_filters(
    tree: &VisualContextTree,
    filters: &FiltersOfEffects,
    space: SpatialNodeIndex,
    rect: FloatRect,
    effect: EffectNodeIndex,
    world: &WorldTransformsWorkedOutAsRead<'_>,
) -> (SpatialNodeIndex, Extent) {
    let mut space = space;
    let mut extent = Extent::Within(rect);
    let mut effect = filters.nearest_spreading_effect_at_or_above(effect);
    while !effect.is_none() && extent != Extent::Anywhere {
        let node = &tree.effect_nodes[effect.0 as usize];
        extent =
            output_extent_of_content_change(node, extent_mapped_between_spaces(extent, world, space, node.spatial));
        space = node.spatial;
        effect = filters.nearest_spreading_effect_at_or_above(node.parent);
    }
    (space, extent)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectGeometry {
    /// Everything composited into the effect: its runs' ink and its child effects' output.
    pub content: Extent,
    /// The content once the effect's filter has spread it.
    pub output: Extent,
    /// The number of runs and child effects contributing to the content, saturated at 255.
    pub input_count: u8,
}

/// The ink of all runs of a list that are directly inside one effect and drawn in one space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkInEffect {
    pub effect: EffectNodeIndex,
    pub spatial: SpatialNodeIndex,
    /// What the ink of the runs lies within, in the space.
    pub ink: FloatRect,
    /// The number of the runs, saturated at 255.
    pub run_count: u8,
}

/// The ink of `runs` by the effect and the space it is drawn in, which are few where the runs are thousands, in the order
/// of the indices of the effects.
pub fn ink_in_effects_of<'a>(runs: impl IntoIterator<Item = &'a DisplayListCommandRun>) -> Vec<InkInEffect> {
    let mut ink_in_effects: Vec<InkInEffect> = Vec::new();
    let mut index_by_effect_and_space: FastMap<(EffectNodeIndex, SpatialNodeIndex), usize> = FastMap::default();
    // Most runs are drawn where the one before them is.
    let mut latest_index = None;
    for run in runs {
        if run.ink_bounds.is_empty() || run.context.effect.is_none() {
            continue;
        }
        let effect_and_space = (run.context.effect, run.context.spatial);
        let ink = run.ink_bounds.to_float();
        let index = latest_index
            .filter(|&index: &usize| {
                let latest = &ink_in_effects[index];
                (latest.effect, latest.spatial) == effect_and_space
            })
            .unwrap_or_else(|| {
                *index_by_effect_and_space.entry(effect_and_space).or_insert_with(|| {
                    ink_in_effects.push(InkInEffect {
                        effect: run.context.effect,
                        spatial: run.context.spatial,
                        ink,
                        run_count: 0,
                    });
                    ink_in_effects.len() - 1
                })
            });
        latest_index = Some(index);
        let ink_in_effect = &mut ink_in_effects[index];
        ink_in_effect.ink = ink_in_effect.ink.united(ink);
        ink_in_effect.run_count = ink_in_effect.run_count.saturating_add(1);
    }
    ink_in_effects.sort_unstable_by_key(|ink_in_effect| (ink_in_effect.effect, ink_in_effect.spatial));
    ink_in_effects
}

/// The geometry of the effects of a tree around the ink of a list, where that of an effect, and of the effects inside it,
/// is worked out as it is first read. A frame composites inside a few of the effects of a page, and a tile of it shows
/// few of them.
#[derive(Default)]
pub struct EffectGeometryWorkedOutAsRead {
    geometry_by_effect_index: Vec<Option<EffectGeometry>>,
    /// Per effect, one of the effects directly inside it, and the next of those directly inside the same effect.
    first_effect_inside: Vec<EffectNodeIndex>,
    next_effect_beside: Vec<EffectNodeIndex>,
    effects_to_work_out: Vec<EffectNodeIndex>,
}

impl EffectGeometryWorkedOutAsRead {
    /// Forgets the geometry, for another tree, list or world to be read of.
    pub fn clear(&mut self) {
        self.geometry_by_effect_index.clear();
    }

    /// The geometry of `effect`, with the same tree, ink and world as at every other call since the geometry was
    /// cleared.
    pub fn of(
        &mut self,
        effect: EffectNodeIndex,
        tree: &VisualContextTree,
        ink_in_effects: &[InkInEffect],
        world: &WorldTransformsWorkedOutAsRead<'_>,
    ) -> EffectGeometry {
        if self.geometry_by_effect_index.is_empty() {
            self.note_effects_inside_effects(tree);
        }
        if let Some(geometry) = self.geometry_by_effect_index[effect.0 as usize] {
            return geometry;
        }
        self.effects_to_work_out.clear();
        self.effects_to_work_out.push(effect);
        let mut next_index = 0;
        while let Some(&effect_around) = self.effects_to_work_out.get(next_index) {
            next_index += 1;
            let mut effect_inside = self.first_effect_inside[effect_around.0 as usize];
            while !effect_inside.is_none() {
                if self.geometry_by_effect_index[effect_inside.0 as usize].is_none() {
                    self.effects_to_work_out.push(effect_inside);
                }
                effect_inside = self.next_effect_beside[effect_inside.0 as usize];
            }
        }
        for index in (0..self.effects_to_work_out.len()).rev() {
            self.work_out(self.effects_to_work_out[index], tree, ink_in_effects, world);
        }
        self.geometry_by_effect_index[effect.0 as usize].expect("the geometry of the effect has been worked out")
    }

    fn note_effects_inside_effects(&mut self, tree: &VisualContextTree) {
        let effect_count = tree.effect_nodes.len();
        self.geometry_by_effect_index.resize(effect_count, None);
        for effects in [&mut self.first_effect_inside, &mut self.next_effect_beside] {
            effects.clear();
            effects.resize(effect_count, EffectNodeIndex::NONE);
        }
        for (index, node) in tree.effect_nodes.iter().enumerate() {
            if node.data.is_live() && !node.parent.is_none() {
                let effect = EffectNodeIndex(index as u32);
                self.next_effect_beside[index] =
                    std::mem::replace(&mut self.first_effect_inside[node.parent.0 as usize], effect);
            }
        }
    }

    // The geometry of the effects inside the effect has been worked out.
    fn work_out(
        &mut self,
        effect: EffectNodeIndex,
        tree: &VisualContextTree,
        ink_in_effects: &[InkInEffect],
        world: &WorldTransformsWorkedOutAsRead<'_>,
    ) {
        let node = &tree.effect_nodes[effect.0 as usize];
        let mut content = Extent::Nothing;
        let mut input_count = 0u8;
        let first_ink = ink_in_effects.partition_point(|ink_in_effect| ink_in_effect.effect < effect);
        for ink_in_effect in ink_in_effects[first_ink..]
            .iter()
            .take_while(|ink_in_effect| ink_in_effect.effect == effect)
        {
            let ink = Extent::Within(ink_in_effect.ink);
            content = content.united(extent_mapped_between_spaces(
                ink,
                world,
                ink_in_effect.spatial,
                node.spatial,
            ));
            input_count = input_count.saturating_add(ink_in_effect.run_count);
        }
        let mut effect_inside = self.first_effect_inside[effect.0 as usize];
        while !effect_inside.is_none() {
            let output = self.geometry_by_effect_index[effect_inside.0 as usize]
                .expect("the effects inside an effect are worked out before it")
                .output;
            if output != Extent::Nothing {
                let spatial = tree.effect_nodes[effect_inside.0 as usize].spatial;
                content = content.united(extent_mapped_between_spaces(output, world, spatial, node.spatial));
                input_count = input_count.saturating_add(1);
            }
            effect_inside = self.next_effect_beside[effect_inside.0 as usize];
        }
        self.geometry_by_effect_index[effect.0 as usize] = Some(EffectGeometry {
            content,
            output: effect_output_extent(node, content),
            input_count,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::commands::{ClipNodeIndex, ContextRef, EffectNodeIndex, VISUAL_VIEWPORT_NODE_INDEX};
    use crate::visual_context::test_nodes::transform;
    use crate::visual_context::world_transforms::bounds_of_projected_rect_if_corners_in_front_of_eye;
    use crate::visual_context::{EffectsData, SpatialData};
    use libgfx_rust::filter::Filter;
    use libgfx_rust::{
        Color, ColorFilterType, CompositingAndBlendingOperator, FloatMatrix4x4, IntRect, perspective_matrix,
        rotation_matrix, scale_matrix, translation_matrix,
    };
    use std::sync::Arc;

    fn effect(
        tree: &mut VisualContextTree,
        filter: Option<Filter>,
        parent: EffectNodeIndex,
        spatial: SpatialNodeIndex,
    ) -> EffectNodeIndex {
        tree.append_effect(
            EffectNodeData::Effects(EffectsData {
                isolation: false,
                opacity: 0.5,
                blend_mode: CompositingAndBlendingOperator::Normal,
                filter: filter.map(|filter| Arc::new(filter.serialize())),
                backdrop_filter: None,
            }),
            parent,
            spatial,
            ClipNodeIndex::NONE,
        )
    }

    fn run(spatial: SpatialNodeIndex, effect: EffectNodeIndex, ink_bounds: IntRect) -> DisplayListCommandRun {
        DisplayListCommandRun {
            context: ContextRef {
                spatial,
                clip: ClipNodeIndex::NONE,
                effect,
            },
            ink_bounds,
            ..DisplayListCommandRun::default()
        }
    }

    fn geometry_of(tree: &VisualContextTree, runs: &[DisplayListCommandRun]) -> Vec<EffectGeometry> {
        let world = WorldTransformsWorkedOutAsRead::new(
            tree,
            &[][..],
            Some(FloatMatrix4x4::identity()),
            None,
            Default::default(),
        );
        let ink_in_effects = ink_in_effects_of(runs);
        let effects = (0..tree.effect_nodes.len() as u32).map(EffectNodeIndex);
        let mut geometry = EffectGeometryWorkedOutAsRead::default();
        let outer_first: Vec<EffectGeometry> = effects
            .clone()
            .map(|effect| geometry.of(effect, tree, &ink_in_effects, &world))
            .collect();
        // An effect has the same geometry whichever effects are asked for before it.
        geometry.clear();
        for effect in effects.rev() {
            assert_eq!(
                geometry.of(effect, tree, &ink_in_effects, &world),
                outer_first[effect.0 as usize]
            );
        }
        outer_first
    }

    fn within(x: f32, y: f32, width: f32, height: f32) -> Extent {
        Extent::Within(FloatRect::new(x, y, width, height))
    }

    #[test]
    fn an_effect_holds_its_runs_and_a_blur_spreads_them_into_its_output() {
        let mut tree = VisualContextTree::create_identity();
        let blur = effect(
            &mut tree,
            Some(Filter::blur(2.0, 2.0, None)),
            EffectNodeIndex::NONE,
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, blur, IntRect::new(10, 20, 30, 40)),
            run(VISUAL_VIEWPORT_NODE_INDEX, blur, IntRect::new(50, 20, 10, 10)),
        ];
        assert_eq!(
            geometry_of(&tree, &runs)[blur.0 as usize],
            EffectGeometry {
                content: within(10.0, 20.0, 50.0, 40.0),
                output: within(4.0, 14.0, 62.0, 52.0),
                input_count: 2,
            }
        );
    }

    #[test]
    fn runs_in_one_effect_and_space_count_together_wherever_they_are_in_the_list() {
        let mut tree = VisualContextTree::create_identity();
        let scaled = tree.append_spatial(
            SpatialData::Transform(transform(scale_matrix(2.0, 2.0, 1.0))),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let [first, second] =
            [(); 2].map(|()| effect(&mut tree, None, EffectNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX));
        let rect_at = |x: i32| IntRect::new(x, 0, 10, 10);
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, first, rect_at(0)),
            run(VISUAL_VIEWPORT_NODE_INDEX, first, rect_at(20)),
            run(scaled, first, rect_at(100)),
            run(VISUAL_VIEWPORT_NODE_INDEX, second, rect_at(500)),
            run(VISUAL_VIEWPORT_NODE_INDEX, EffectNodeIndex::NONE, rect_at(900)),
            run(VISUAL_VIEWPORT_NODE_INDEX, second, IntRect::default()),
            run(VISUAL_VIEWPORT_NODE_INDEX, first, rect_at(60)),
        ];
        let ink = |effect, spatial, x: f32, width: f32, run_count| InkInEffect {
            effect,
            spatial,
            ink: FloatRect::new(x, 0.0, width, 10.0),
            run_count,
        };
        assert_eq!(
            ink_in_effects_of(&runs),
            [
                ink(first, VISUAL_VIEWPORT_NODE_INDEX, 0.0, 70.0, 3),
                ink(first, scaled, 100.0, 10.0, 1),
                ink(second, VISUAL_VIEWPORT_NODE_INDEX, 500.0, 10.0, 1),
            ]
        );
        let geometry = geometry_of(&tree, &runs);
        assert_eq!(geometry[first.0 as usize].content, within(0.0, 0.0, 220.0, 20.0));
        assert_eq!(geometry[first.0 as usize].input_count, 4);
        assert_eq!(geometry[second.0 as usize].content, within(500.0, 0.0, 10.0, 10.0));
        let many_runs = vec![run(VISUAL_VIEWPORT_NODE_INDEX, first, rect_at(0)); 300];
        assert_eq!(geometry_of(&tree, &many_runs)[first.0 as usize].input_count, 255);
    }

    #[test]
    fn runs_in_transformed_spaces_are_mapped_into_the_effect_space() {
        let mut tree = VisualContextTree::create_identity();
        let scaled = tree.append_spatial(
            SpatialData::Transform(transform(
                translation_matrix(5.0, 0.0, 0.0).multiplied(scale_matrix(2.0, 2.0, 1.0)),
            )),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let layer = effect(&mut tree, None, EffectNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
        let runs = [run(scaled, layer, IntRect::new(10, 20, 30, 40))];
        assert_eq!(
            geometry_of(&tree, &runs)[layer.0 as usize].content,
            within(25.0, 40.0, 60.0, 80.0)
        );
    }

    #[test]
    fn a_child_effect_contributes_its_output_to_its_parent() {
        let mut tree = VisualContextTree::create_identity();
        let outer = effect(
            &mut tree,
            Some(Filter::color(ColorFilterType::Invert, 1.0, None)),
            EffectNodeIndex::NONE,
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let inner = effect(
            &mut tree,
            Some(Filter::drop_shadow(
                0.0,
                10.0,
                0.0,
                Color::from_rgba(0, 0, 0, 0xff),
                None,
            )),
            outer,
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let runs = [
            run(VISUAL_VIEWPORT_NODE_INDEX, inner, IntRect::new(10, 20, 30, 40)),
            run(VISUAL_VIEWPORT_NODE_INDEX, outer, IntRect::new(0, 0, 5, 5)),
        ];
        let geometry = geometry_of(&tree, &runs);
        assert_eq!(geometry[inner.0 as usize].output, within(10.0, 20.0, 30.0, 50.0));
        assert_eq!(
            geometry[outer.0 as usize],
            EffectGeometry {
                content: within(0.0, 0.0, 40.0, 70.0),
                output: within(0.0, 0.0, 40.0, 70.0),
                input_count: 2,
            }
        );
    }

    #[test]
    fn content_is_spread_by_every_filter_above_it_and_skips_effects_without_one() {
        let mut tree = VisualContextTree::create_identity();
        let scaled = tree.append_spatial(
            SpatialData::Transform(transform(scale_matrix(2.0, 2.0, 1.0))),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let blur = effect(
            &mut tree,
            Some(Filter::blur(10.0, 10.0, None)),
            EffectNodeIndex::NONE,
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let opacity = effect(&mut tree, None, blur, scaled);
        let shadow = effect(
            &mut tree,
            Some(Filter::drop_shadow(
                0.0,
                10.0,
                0.0,
                Color::from_rgba(0, 0, 0, 0xff),
                None,
            )),
            opacity,
            scaled,
        );
        let plain = effect(&mut tree, None, EffectNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
        let filters = FiltersOfEffects::of(&tree, None, false);
        assert_eq!(filters.nearest_spreading_effect_at_or_above(opacity), blur);
        assert_eq!(
            filters.nearest_spreading_effect_at_or_above(plain),
            EffectNodeIndex::NONE
        );
        let content = FloatRect::new(10.0, 20.0, 30.0, 40.0);
        let world = WorldTransformsWorkedOutAsRead::new(
            &tree,
            &[][..],
            Some(FloatMatrix4x4::identity()),
            None,
            Default::default(),
        );
        assert_eq!(
            changed_extent_through_filters(&tree, &filters, scaled, content, shadow, &world),
            (VISUAL_VIEWPORT_NODE_INDEX, within(-10.0, 10.0, 120.0, 160.0))
        );
        assert_eq!(
            changed_extent_through_filters(&tree, &filters, scaled, content, plain, &world),
            (scaled, Extent::Within(content))
        );
    }

    #[test]
    fn filters_that_paint_everywhere_reach_anywhere() {
        let mut tree = VisualContextTree::create_identity();
        let outer = effect(&mut tree, None, EffectNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
        let flood = effect(
            &mut tree,
            Some(Filter::Flood {
                color: Color::from_rgba(0, 0, 0, 0xff),
                opacity: 1.0,
            }),
            outer,
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let unused = effect(&mut tree, None, EffectNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
        let runs = [run(VISUAL_VIEWPORT_NODE_INDEX, flood, IntRect::new(0, 0, 10, 10))];
        let geometry = geometry_of(&tree, &runs);
        assert_eq!(geometry[flood.0 as usize].content, within(0.0, 0.0, 10.0, 10.0));
        assert_eq!(geometry[flood.0 as usize].output, Extent::Anywhere);
        assert_eq!(geometry[outer.0 as usize].output, Extent::Anywhere);
        assert_eq!(geometry[unused.0 as usize].output, Extent::Nothing);
    }

    fn assert_approximately_within(extent: Extent, expected: FloatRect) {
        let Extent::Within(rect) = extent else {
            panic!("{extent:?} is not within {expected:?}");
        };
        let edges = |rect: FloatRect| [rect.x, rect.y, rect.right(), rect.bottom()];
        for (edge, expected_edge) in edges(rect).into_iter().zip(edges(expected)) {
            assert!((edge - expected_edge).abs() < 0.001, "{rect:?} is not {expected:?}");
        }
    }

    #[test]
    fn content_drawn_in_a_three_dimensional_space_is_bounded_where_it_projects() {
        let mut tree = VisualContextTree::create_identity();
        let tilted = tree.append_spatial(
            SpatialData::Transform(transform(rotation_matrix([0.0, 1.0, 0.0], 0.5))),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let flat = effect(&mut tree, None, EffectNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
        let runs = [run(tilted, flat, IntRect::new(0, 0, 10, 10))];
        assert_approximately_within(
            geometry_of(&tree, &runs)[flat.0 as usize].content,
            FloatRect::new(0.0, 0.0, 10.0 * 0.5f32.cos(), 10.0),
        );
    }

    #[test]
    fn content_drawn_on_a_plane_in_perspective_is_bounded_on_the_plane_and_where_the_plane_projects() {
        let mut tree = VisualContextTree::create_identity();
        let plane_to_root = perspective_matrix(100.0).multiplied(rotation_matrix([1.0, 0.0, 0.0], 1.0));
        let plane = tree.append_spatial(
            SpatialData::Transform(transform(plane_to_root)),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let moved_on_plane = tree.append_spatial(
            SpatialData::Transform(transform(translation_matrix(5.0, 0.0, 0.0))),
            plane,
        );
        let flat = effect(&mut tree, None, EffectNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
        let on_plane = effect(&mut tree, None, flat, plane);
        let runs = [run(moved_on_plane, on_plane, IntRect::new(0, 0, 10, 10))];
        let geometry = geometry_of(&tree, &runs);
        assert_approximately_within(
            geometry[on_plane.0 as usize].content,
            FloatRect::new(5.0, 0.0, 10.0, 10.0),
        );
        assert_approximately_within(
            geometry[flat.0 as usize].content,
            bounds_of_projected_rect_if_corners_in_front_of_eye(plane_to_root, FloatRect::new(5.0, 0.0, 10.0, 10.0))
                .unwrap(),
        );
    }

    #[test]
    fn content_partly_behind_the_eye_reaches_anywhere() {
        let mut tree = VisualContextTree::create_identity();
        let plane = tree.append_spatial(
            SpatialData::Transform(transform(
                perspective_matrix(100.0).multiplied(rotation_matrix([1.0, 0.0, 0.0], 1.4)),
            )),
            VISUAL_VIEWPORT_NODE_INDEX,
        );
        let flat = effect(&mut tree, None, EffectNodeIndex::NONE, VISUAL_VIEWPORT_NODE_INDEX);
        let runs = [run(plane, flat, IntRect::new(0, -1000, 10, 2000))];
        assert_eq!(geometry_of(&tree, &runs)[flat.0 as usize].content, Extent::Anywhere);
    }
}
