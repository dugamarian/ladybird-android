/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Finds the effects that the compositor composites regardless of layer content.

use super::*;

/// How many effects whose opacity or filter the compositor animates or the page keeps changing get layers of their own,
/// first in paint order, those the compositor animates before those the page changes.
pub const MAXIMUM_ANIMATED_NODES_WITH_LAYERS: usize = 32;

/// Per effect, whether its content can be composited as a group for the page keeping changing its opacity or filter, so
/// that another value of it has that content composited otherwise rather than rastered again.
///
/// NB: An effect that leaves its content as it is has such a group too, as the page says that it will change it and may
///     do so from the next frame on. A frame draws the content of the group straight, though, so nothing in it may read
///     what is below it, which it would look for in the group alone.
pub(super) fn effects_that_can_be_groups_for_the_page_changing_them(
    tree: &VisualContextTree,
    effect_facts: &[EffectFacts],
    effects_the_page_keeps_changing: &[EffectNodeIndex],
) -> Vec<bool> {
    let mut can_be_group = vec![false; tree.effect_nodes.len()];
    if effects_the_page_keeps_changing.is_empty() {
        return can_be_group;
    }
    let mut holds_effect_that_reads_past_it = vec![false; tree.effect_nodes.len()];
    for (index, node) in tree.effect_nodes.iter().enumerate() {
        if !effect_reads_below_it(tree, EffectNodeIndex(index as u32)) {
            continue;
        }
        for around in tree.effect_chain_from(node.parent) {
            if tree.effect_pushes_layer_at_replay(around)
                || std::mem::replace(&mut holds_effect_that_reads_past_it[around.0 as usize], true)
            {
                break;
            }
        }
    }
    for &effect in effects_the_page_keeps_changing {
        let Some(can_be_group) = can_be_group.get_mut(effect.0 as usize) else {
            continue;
        };
        *can_be_group = tree.is_effects_node(effect)
            && Some(effect) != tree.root_isolation_effect
            && !tree.effect_opacity_or_filter_is_animated(effect)
            && !effect_reads_below_it(tree, effect)
            && !holds_effect_that_reads_past_it[effect.0 as usize]
            && effect_facts[effect.0 as usize]
                .why_compositor_cannot_composite_it_or_effect_around
                .is_none();
    }
    can_be_group
}

impl ListBeingPlaced<'_> {
    /// Per effect, whether the compositor composites it wherever it is placed, as it filters the page below it. The
    /// frame then draws its backdrop filter, and no tile does. One that reads past the edge of its clips is left out,
    /// as what a clip leaves to the frame would be cut off from what it reads.
    pub(super) fn backdrop_filters_that_only_the_frame_draws(&self, scene: &Scene) -> Vec<bool> {
        let mut frame_draws_filter = vec![false; self.tree.effect_nodes.len()];
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            let facts = self.facts_of(effect);
            frame_draws_filter[effect.0 as usize] = facts.why_compositor_cannot_composite_it_or_effect_around.is_none()
                && scene.has_scope_by_effect_index[effect.0 as usize]
                && effect_filters_page_within_mirrored_edge(self.tree, effect);
        }
        frame_draws_filter
    }

    /// Per effect, why it gets layers of its own for the changes of its opacity or filter, if it does.
    pub(super) fn why_effects_get_layers_for_changing(
        &self,
        scene: &Scene,
        without_layers: &mut Vec<(AnimatedNode, WhyAnimationHasNoLayer)>,
    ) -> Vec<Option<WhyEffectIsComposited>> {
        let mut why_effect_gets_layers = vec![None; self.tree.effect_nodes.len()];
        let mut count = 0;
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            if !self.tree.effect_opacity_or_filter_is_animated(effect)
                || Some(effect) == self.tree.root_isolation_effect
            {
                continue;
            }
            if let Some(why) = self.why_animated_effect_cannot_have_layer(effect, scene).or_else(|| {
                (count == MAXIMUM_ANIMATED_NODES_WITH_LAYERS)
                    .then_some(WhyAnimationHasNoLayer::MoreAnimationsThanLayersFor)
            }) {
                without_layers.push((AnimatedNode::Effect(effect), why));
            } else {
                why_effect_gets_layers[effect.0 as usize] = Some(WhyEffectIsComposited::TheCompositorAnimatesIt);
                count += 1;
            }
        }
        for &effect in &self.effects_in_paint_order_with_outer_before_inner {
            if !self.effects_the_page_keeps_changing.contains(&effect)
                || self.tree.effect_opacity_or_filter_is_animated(effect)
                || Some(effect) == self.tree.root_isolation_effect
            {
                continue;
            }
            if let Some(why) = self
                .why_effect_the_page_changes_cannot_have_layer(effect, scene)
                .or_else(|| {
                    (count == MAXIMUM_ANIMATED_NODES_WITH_LAYERS)
                        .then_some(WhyAnimationHasNoLayer::MoreAnimationsThanLayersFor)
                })
            {
                without_layers.push((AnimatedNode::Effect(effect), why));
            } else {
                why_effect_gets_layers[effect.0 as usize] = Some(WhyEffectIsComposited::ThePageKeepsChangingIt);
                count += 1;
            }
        }
        why_effect_gets_layers
    }

    fn why_effect_the_page_changes_cannot_have_layer(
        &self,
        effect: EffectNodeIndex,
        scene: &Scene,
    ) -> Option<WhyAnimationHasNoLayer> {
        if self.effect_can_be_group_for_the_page_changing_it[effect.0 as usize] {
            return (!scene.has_scope_by_effect_index[effect.0 as usize])
                .then_some(WhyAnimationHasNoLayer::SortedByDepthInA3DSortingContext);
        }
        if let Some(why) = self
            .facts_of(effect)
            .why_compositor_cannot_composite_it_or_effect_around
        {
            return Some(WhyAnimationHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
        }
        Some(if effect_reads_below_it(self.tree, effect) {
            WhyAnimationHasNoLayer::ItReadsWhatIsBelowIt
        } else {
            WhyAnimationHasNoLayer::ItHoldsAnEffectThatReadsWhatIsBelowIt
        })
    }

    // Tile selection needs the read region in the final raster coordinates, including for readers
    // inside an atomic depth sort, where a reader has a read for each stretch of its runs.
    pub(super) fn collect_backdrop_reads(
        &self,
        placed: &mut PlacedScene,
        composited_reader_bounds: &scene_placement::CompositedReaderBounds,
    ) {
        placed.placement.backdrop_readers_in_paint_order = self
            .effects_in_paint_order_with_outer_before_inner
            .iter()
            .copied()
            .filter(|&effect| self.facts_of(effect).backdrop_reader.is_some())
            .collect();
        if self.tree.visual_animations().is_empty() || placed.placement.backdrop_readers_in_paint_order.is_empty() {
            return;
        }
        let nearest =
            crate::display_list::effect_geometry::nearest_effects_at_or_above_where(self.tree, |effect, _| {
                self.facts_of(effect).backdrop_reader.is_some()
            });
        let nearest_reader = |effect: EffectNodeIndex| {
            nearest
                .get(effect.0 as usize)
                .copied()
                .filter(|effect| !effect.is_none())
        };
        placed
            .reads_by_effect
            .resize_with(self.tree.effect_nodes.len(), Vec::new);
        for (i, run) in self.list.runs().enumerate() {
            let mut reader = nearest_reader(run.context.effect);
            while let Some(effect) = reader {
                let indices = &mut placed.reads_by_effect[effect.0 as usize];
                if let Some(&last) = indices.last()
                    && placed.reads[last].runs.end == i
                {
                    placed.reads[last].runs.end += 1;
                } else {
                    indices.push(placed.reads.len());
                    placed.reads.push(scene_placement::BackdropRead {
                        runs: i..i + 1,
                        effect,
                        space: placed.placement.runs[i].location.raster_space_index,
                        reach: Reach::Nothing,
                    });
                }
                reader = nearest_reader(self.tree.effect_nodes[effect.0 as usize].parent);
            }
        }
        for read in &mut placed.reads {
            let reach = if let Some(&(space, reach)) = composited_reader_bounds.get(&read.effect) {
                read.space = space;
                reach
            } else {
                placed.placement.runs[read.runs.clone()]
                    .iter()
                    .fold(IntRect::default(), |reach, run| reach.united(run.reach))
            };
            read.reach = self
                .backdrop_read_reach(
                    read.runs.clone(),
                    read.space,
                    reach,
                    self.facts_of(read.effect).backdrop_reader.unwrap(),
                )
                .0;
        }
    }

    // Checks whether the effect's filter, what it reads, its ancestors or its content prevent giving its opacity or
    // filter animation a layer.
    fn why_animated_effect_cannot_have_layer(
        &self,
        effect: EffectNodeIndex,
        scene: &Scene,
    ) -> Option<WhyAnimationHasNoLayer> {
        let (tree, facts) = (self.tree, self.facts_of(effect));
        if tree.effect_filter_is_animated(effect) && filter_may_spread_at_some_sample(tree, effect) {
            return Some(WhyAnimationHasNoLayer::ItsFilterSpreadsWhatItFilters);
        }
        if let Some(why) = facts.why_compositor_cannot_composite_it_or_effect_around {
            return Some(WhyAnimationHasNoLayer::InsideAnEffectTheCompositorCannotComposite(why));
        }
        if !scene.has_scope_by_effect_index[effect.0 as usize] {
            return Some(WhyAnimationHasNoLayer::SortedByDepthInA3DSortingContext);
        }
        // Only the animated effect itself is asked: an effect inside it that reads what is below it reads the content
        // of the animated effect alone, which is a group of its own at every sample.
        if effect_reads_below_it(tree, effect) {
            return Some(WhyAnimationHasNoLayer::ItReadsWhatIsBelowIt);
        }
        None
    }

    /// Where the effect reads the backdrop it filters or blends with, and whether its backdrop filter reads nothing
    /// past the edge it mirrors.
    pub(super) fn backdrop_read_reach(
        &self,
        runs: std::ops::Range<usize>,
        space: RasterSpaceIndex,
        reach_of_reading_effect: IntRect,
        backdrop_reader: BackdropReader,
    ) -> (Reach<IntRect>, bool) {
        let tree = self.tree;
        let geometry = &self.geometries[space.0];
        match backdrop_reader.effect_with_backdrop_filter {
            Some(effect_with_backdrop_filter) => {
                let effect_node = &tree.effect_nodes[effect_with_backdrop_filter.0 as usize];
                let EffectNodeData::Effects(effects) = &effect_node.data else {
                    unreachable!("a backdrop filter belongs to an effects node");
                };
                let backdrop_filter = effects
                    .backdrop_filter
                    .as_ref()
                    .expect("a reader with a backdrop filter has one");
                // Where a transform the compositor animates moves or scales the backdrop filter within the
                // space, a sample can read anywhere.
                let backdrop_read_reach = if self
                    .tables
                    .animation_samples_move_spatial_within_space(effect_node.spatial, space)
                {
                    Reach::Anywhere
                } else if runs
                    .clone()
                    .any(|i| self.context_moves_within_space(self.list.run(i).context, space))
                {
                    filter_read_reach_in_device_pixels(
                        &backdrop_filter.filter,
                        &geometry.raster.world.draw_matrix(effect_node.spatial),
                    )
                    .map_or(Reach::Anywhere, |read_reach_in_device_pixels| {
                        // The backdrop filter can draw past what the runs of the group draw.
                        let moving_reach = geometry
                            .part_of_extent_reached_by(self.reach_of_runs_within_clips_fixed_in_space(space, runs));
                        Reach::Within(moving_reach.inflated_edges(
                            read_reach_in_device_pixels,
                            read_reach_in_device_pixels,
                            read_reach_in_device_pixels,
                            read_reach_in_device_pixels,
                        ))
                    })
                } else {
                    backdrop_filter_read_reach(tree, &geometry.raster, effect_with_backdrop_filter)
                };
                (
                    backdrop_read_reach,
                    backdrop_filter_reads_nothing_past_mirrored_edge(&backdrop_filter.filter),
                )
            }
            None => (Reach::Within(reach_of_reading_effect), true),
        }
    }
}
