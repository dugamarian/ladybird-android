/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which nodes of its tree a page keeps changing from one tree to the next, as a script does that moves boxes or fades
//! them with each step of a scroll. Layers are planned with these, so that a frame shows each step by compositing what
//! is in the boxes otherwise, rather than by having it rastered again.

use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::{EffectNodeIndex, SpatialNodeIndex};
use libcompositing_rust::visual_context::{NodesThePageKeepsChanging, VisualContextTree};
use std::sync::Arc;

/// A page keeps changing a node that it changes again within this time: longer than between two trees of a page that
/// is slow to publish them, and shorter than between two clicks.
const TIME_WITHIN_WHICH_A_NODE_CHANGES_AGAIN: Duration = Duration::from_milliseconds(250);

/// Longer than a finger rests on its way or a busy page takes for a tree, so that a box is rastered as it comes to
/// rest only where it does.
const TIME_UNTIL_A_TRANSFORM_IS_AT_REST: Duration = Duration::from_milliseconds(500);

/// How long after its last change a node stays one that the page keeps changing where another needs its place.
const TIME_A_NODE_KEEPS_ITS_PLACE: Duration = Duration::from_milliseconds(1_000);

/// How many nodes of either kind can be ones that the page keeps changing. What a frame composites and holds in memory
/// grows with each, so a page that changes more at a time, as one that draws particles with boxes does, has all of them
/// rastered with what is around them.
const MAXIMUM_COUNT_OF_NODES_THE_PAGE_KEEPS_CHANGING: usize = 16;

struct ChangedNode<Index> {
    node: Index,
    changed_at: MonotonicTime,
    page_keeps_changing_it: bool,
}

/// The nodes of one kind that the page changed a short while ago or keeps changing, in the order of their indices.
struct ChangedNodes<Index> {
    nodes: Vec<ChangedNode<Index>>,
}

impl<Index> Default for ChangedNodes<Index> {
    fn default() -> Self {
        Self { nodes: Vec::new() }
    }
}

impl<Index: Copy + Ord> ChangedNodes<Index> {
    /// Takes in that the page changed `changed_nodes`, in the order of their indices, with a tree that came at `now`.
    /// It keeps changing those that `page_changes_it_again` holds for from their first change on.
    fn nodes_changed(
        &mut self,
        changed_nodes: &[Index],
        page_changes_it_again: impl Fn(Index) -> bool,
        now: MonotonicTime,
    ) {
        self.nodes.retain(|changed| {
            changed.page_keeps_changing_it || now - changed.changed_at <= TIME_WITHIN_WHICH_A_NODE_CHANGES_AGAIN
        });
        let mut nodes_to_keep_changing = Vec::new();
        for &node in changed_nodes {
            let position = self.nodes.binary_search_by_key(&node, |changed| changed.node);
            let changes_again = match position {
                Ok(position) => {
                    let changed = &mut self.nodes[position];
                    changed.changed_at = now;
                    if changed.page_keeps_changing_it {
                        continue;
                    }
                    true
                }
                Err(position) => {
                    self.nodes.insert(
                        position,
                        ChangedNode {
                            node,
                            changed_at: now,
                            page_keeps_changing_it: false,
                        },
                    );
                    false
                }
            };
            if changes_again || page_changes_it_again(node) {
                nodes_to_keep_changing.push(node);
            }
        }
        if !nodes_to_keep_changing.is_empty() && self.make_place_for(nodes_to_keep_changing.len(), now) {
            for changed in &mut self.nodes {
                changed.page_keeps_changing_it |= nodes_to_keep_changing.binary_search(&changed.node).is_ok();
            }
        }
    }

    /// Lets go of nodes that the page has not kept changing, those it left alone longest first, until there are places
    /// for `count` more. Answers false, leaving everything as it was, where there are not as many.
    fn make_place_for(&mut self, count: usize, now: MonotonicTime) -> bool {
        let kept_changing_count = self
            .nodes
            .iter()
            .filter(|changed| changed.page_keeps_changing_it)
            .count();
        let count_past_maximum =
            (kept_changing_count + count).saturating_sub(MAXIMUM_COUNT_OF_NODES_THE_PAGE_KEEPS_CHANGING);
        if count_past_maximum == 0 {
            return true;
        }
        let mut left_alone: Vec<(MonotonicTime, Index)> = self
            .nodes
            .iter()
            .filter(|changed| changed.page_keeps_changing_it && now - changed.changed_at >= TIME_A_NODE_KEEPS_ITS_PLACE)
            .map(|changed| (changed.changed_at, changed.node))
            .collect();
        if left_alone.len() < count_past_maximum {
            return false;
        }
        left_alone.sort_unstable();
        left_alone.truncate(count_past_maximum);
        self.nodes
            .retain(|changed| !left_alone.iter().any(|(_, node)| *node == changed.node));
        true
    }

    fn nodes_the_page_keeps_changing(&self) -> impl Iterator<Item = &ChangedNode<Index>> {
        self.nodes.iter().filter(|changed| changed.page_keeps_changing_it)
    }
}

/// What the page of a scene changes from one tree to the next.
#[derive(Default)]
pub struct ChangesByPage {
    transforms: ChangedNodes<SpatialNodeIndex>,
    effects: ChangedNodes<EffectNodeIndex>,
    nodes_the_page_keeps_changing: Arc<NodesThePageKeepsChanging>,
}

impl ChangesByPage {
    pub fn nodes_the_page_keeps_changing(&self) -> &Arc<NodesThePageKeepsChanging> {
        &self.nodes_the_page_keeps_changing
    }

    /// Takes in that the page replaced the tree `earlier` with `tree` at `now`.
    pub fn tree_was_replaced(&mut self, earlier: &VisualContextTree, tree: &VisualContextTree, now: MonotonicTime) {
        if earlier.structural_epoch == tree.structural_epoch {
            let changed = tree.transforms_and_effects_with_other_values_than(earlier);
            self.transforms.nodes_changed(&changed.transforms, |_| false, now);
            self.effects.nodes_changed(
                &changed.effects,
                |effect| {
                    // The tree has a node without an effect only where the page says that one will come. Content that was
                    // transparent has no tiles yet, and mostly fades in. With layers of its own from the first step on, it
                    // is rastered once, and nothing around it is.
                    earlier.is_effects_node_without_effect(effect)
                        || tree.is_effects_node_without_effect(effect)
                        || earlier.effects_opacity(effect) == Some(0.0)
                },
                now,
            );
        } else {
            // A node that is still there keeps its index, unless the tree was put together anew.
            self.transforms
                .nodes
                .retain(|changed| tree.has_transform_of_earlier_tree_at(earlier, changed.node));
            self.effects
                .nodes
                .retain(|changed| tree.has_effects_of_earlier_tree_at(earlier, changed.node));
        }
        self.tell_which_nodes_the_page_keeps_changing(now);
    }

    /// Answers whether transforms have come to rest by `now`.
    pub fn note_transforms_at_rest(&mut self, now: MonotonicTime) -> bool {
        self.tell_which_nodes_the_page_keeps_changing(now)
    }

    /// How long after `now` the next transform comes to rest unless the page changes it before, if there is one that
    /// is not at rest.
    pub fn time_until_a_transform_is_at_rest(&self, now: MonotonicTime) -> Option<Duration> {
        self.transforms
            .nodes_the_page_keeps_changing()
            .map(|changed| changed.changed_at + TIME_UNTIL_A_TRANSFORM_IS_AT_REST - now)
            .filter(|time| *time > Duration::zero())
            .min()
    }

    fn tell_which_nodes_the_page_keeps_changing(&mut self, now: MonotonicTime) -> bool {
        let transforms = || self.transforms.nodes_the_page_keeps_changing();
        let nodes = NodesThePageKeepsChanging {
            transforms: transforms().map(|changed| changed.node).collect(),
            transforms_at_rest: transforms()
                .filter(|changed| now - changed.changed_at >= TIME_UNTIL_A_TRANSFORM_IS_AT_REST)
                .map(|changed| changed.node)
                .collect(),
            effects: self
                .effects
                .nodes_the_page_keeps_changing()
                .map(|changed| changed.node)
                .collect(),
        };
        if *self.nodes_the_page_keeps_changing == nodes {
            return false;
        }
        self.nodes_the_page_keeps_changing = Arc::new(nodes);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::display_list::commands::{ClipNodeIndex, VISUAL_VIEWPORT_NODE_INDEX};
    use libcompositing_rust::visual_context::{
        EffectNodeData, EffectsData, SpatialData, TransformData, TransformDataRole,
    };
    use libgfx_rust::{CompositingAndBlendingOperator, FloatPoint, FloatRect, translation_matrix};

    // A page of boxes that a script moves and groups that it fades, with a new tree every 10 ms.
    struct Page {
        tree: VisualContextTree,
        boxes: Vec<SpatialNodeIndex>,
        groups: Vec<EffectNodeIndex>,
        changes: ChangesByPage,
        milliseconds: i64,
    }

    impl Page {
        fn with(box_count: usize, opacities: &[f32]) -> Self {
            let mut tree = VisualContextTree::create_identity();
            let boxes = (0..box_count)
                .map(|_| {
                    let transform = TransformData {
                        matrix: translation_matrix(0.0, 0.0, 0.0),
                        origin: FloatPoint::default(),
                        sorting_context_root_index: None,
                        flattens_inherited_transform: false,
                        role: TransformDataRole::CssTransform,
                        synthetic_plane: false,
                        establishes_sorting_context: false,
                        bounds: FloatRect::default(),
                    };
                    tree.append_spatial(SpatialData::Transform(transform), VISUAL_VIEWPORT_NODE_INDEX)
                })
                .collect();
            let groups = opacities
                .iter()
                .map(|&opacity| {
                    let effects = EffectsData {
                        opacity,
                        blend_mode: CompositingAndBlendingOperator::Normal,
                        filter: None,
                        backdrop_filter: None,
                        isolation: false,
                    };
                    tree.append_effect(
                        EffectNodeData::Effects(effects),
                        EffectNodeIndex::NONE,
                        VISUAL_VIEWPORT_NODE_INDEX,
                        ClipNodeIndex::NONE,
                    )
                })
                .collect();
            Self {
                tree,
                boxes,
                groups,
                changes: ChangesByPage::default(),
                milliseconds: 1_000,
            }
        }

        fn now(&self) -> MonotonicTime {
            MonotonicTime::from_nanoseconds(self.milliseconds * 1_000_000)
        }

        fn publish(&mut self, change: impl FnOnce(&mut Self)) {
            self.milliseconds += 10;
            let earlier = self.tree.clone();
            change(self);
            let now = self.now();
            self.changes.tree_was_replaced(&earlier, &self.tree, now);
        }

        fn move_boxes(&mut self, boxes: std::ops::Range<usize>) {
            self.publish(|page| {
                for node in &page.boxes[boxes] {
                    let SpatialData::Transform(transform) = &mut page.tree.spatial_nodes[node.0 as usize].data else {
                        unreachable!("a box has a transform")
                    };
                    transform.matrix = translation_matrix(0.0, page.milliseconds as f32, 0.0);
                }
            });
        }

        fn fade(&mut self, group: usize, opacity: f32) {
            self.publish(|page| {
                let node = page.groups[group];
                let EffectNodeData::Effects(effects) = &mut page.tree.effect_nodes[node.0 as usize].data else {
                    unreachable!("a group has effects")
                };
                effects.opacity = opacity;
            });
        }

        // Which boxes the page is taken to keep moving, and which of those to have come to rest.
        fn boxes_kept_moving_and_at_rest(&self) -> (Vec<usize>, Vec<usize>) {
            let nodes = self.changes.nodes_the_page_keeps_changing();
            let boxes_of = |nodes: &[SpatialNodeIndex]| -> Vec<usize> {
                nodes
                    .iter()
                    .map(|node| self.boxes.iter().position(|of_box| of_box == node).unwrap())
                    .collect()
            };
            (boxes_of(&nodes.transforms), boxes_of(&nodes.transforms_at_rest))
        }

        fn boxes_kept_moving(&self) -> Vec<usize> {
            self.boxes_kept_moving_and_at_rest().0
        }
    }

    #[test]
    fn a_page_keeps_moving_a_box_that_it_moves_again_within_a_short_while() {
        let mut page = Page::with(3, &[]);
        page.move_boxes(1..2);
        assert_eq!(page.boxes_kept_moving(), []);
        page.move_boxes(1..2);
        assert_eq!(page.boxes_kept_moving(), [1]);
        // Two clicks that each move a box are not the page moving it on and on.
        page.move_boxes(0..1);
        page.milliseconds += 400;
        page.move_boxes(0..1);
        assert_eq!(page.boxes_kept_moving(), [1]);
    }

    #[test]
    fn a_box_comes_to_rest_a_while_after_the_page_last_moved_it_and_leaves_with_its_next_move() {
        let mut page = Page::with(1, &[]);
        page.move_boxes(0..1);
        assert_eq!(page.changes.time_until_a_transform_is_at_rest(page.now()), None);
        page.move_boxes(0..1);
        assert_eq!(
            page.changes.time_until_a_transform_is_at_rest(page.now()),
            Some(TIME_UNTIL_A_TRANSFORM_IS_AT_REST)
        );
        page.milliseconds += 499;
        assert!(!page.changes.note_transforms_at_rest(page.now()));
        assert_eq!(
            page.changes.time_until_a_transform_is_at_rest(page.now()),
            Some(Duration::from_milliseconds(1))
        );
        page.milliseconds += 1;
        assert!(page.changes.note_transforms_at_rest(page.now()));
        assert_eq!(page.boxes_kept_moving_and_at_rest(), (vec![0], vec![0]));
        assert_eq!(page.changes.time_until_a_transform_is_at_rest(page.now()), None);
        assert!(!page.changes.note_transforms_at_rest(page.now()));
        // It is still a box that the page keeps moving, however long it rests.
        page.milliseconds += 60_000;
        page.move_boxes(0..1);
        assert_eq!(page.boxes_kept_moving_and_at_rest(), (vec![0], vec![]));
    }

    #[test]
    fn a_page_that_moves_more_boxes_at_a_time_than_get_layers_is_taken_to_keep_moving_none_of_them() {
        let count = MAXIMUM_COUNT_OF_NODES_THE_PAGE_KEEPS_CHANGING;
        let mut page = Page::with(count + 1, &[]);
        for _ in 0..5 {
            page.move_boxes(0..count + 1);
        }
        assert_eq!(page.boxes_kept_moving(), []);
        page.move_boxes(1..count + 1);
        assert_eq!(page.boxes_kept_moving(), (1..=count).collect::<Vec<_>>());
    }

    #[test]
    fn a_box_the_page_moves_now_takes_the_place_of_the_one_it_left_alone_longest() {
        let count = MAXIMUM_COUNT_OF_NODES_THE_PAGE_KEEPS_CHANGING;
        let mut page = Page::with(count + 2, &[]);
        for first in [1, 0] {
            page.move_boxes(first..count);
            page.move_boxes(first..count);
        }
        assert_eq!(page.boxes_kept_moving(), (0..count).collect::<Vec<_>>());
        page.move_boxes(1..count);
        page.move_boxes(2..count);
        page.move_boxes(count..count + 1);
        page.move_boxes(count..count + 1);
        // All of them moved a moment ago.
        assert_eq!(page.boxes_kept_moving(), (0..count).collect::<Vec<_>>());
        page.milliseconds += 990;
        page.move_boxes(count..count + 1);
        page.move_boxes(count..count + 1);
        assert_eq!(page.boxes_kept_moving(), (1..=count).collect::<Vec<_>>());
    }

    #[test]
    fn a_page_keeps_fading_a_group_from_its_first_step_on_where_it_said_that_it_would() {
        let mut page = Page::with(0, &[1.0, 0.5, 0.25]);
        page.fade(1, 0.6);
        page.fade(0, 0.9);
        let effects = |page: &Page| page.changes.nodes_the_page_keeps_changing().effects.clone();
        assert_eq!(effects(&page), [page.groups[0]]);
        page.fade(2, 1.0);
        assert_eq!(effects(&page), [page.groups[0], page.groups[2]]);
        page.fade(1, 0.7);
        assert_eq!(effects(&page), page.groups);
    }

    #[test]
    fn a_page_keeps_fading_a_group_that_was_transparent_from_its_first_step_on() {
        let mut page = Page::with(0, &[0.0, 0.5]);
        let effects = |page: &Page| page.changes.nodes_the_page_keeps_changing().effects.clone();
        page.fade(0, 0.1);
        assert_eq!(effects(&page), [page.groups[0]]);
        // A group that turns transparent leaves its layers, whether or not it fades.
        page.fade(1, 0.0);
        assert_eq!(effects(&page), [page.groups[0]]);
        page.milliseconds += 400;
        page.fade(1, 0.5);
        assert_eq!(effects(&page), page.groups);
    }

    #[test]
    fn a_box_is_one_the_page_keeps_moving_in_a_tree_of_another_structure_where_it_still_is() {
        let mut page = Page::with(3, &[0.5]);
        page.move_boxes(0..2);
        page.move_boxes(0..2);
        page.fade(0, 0.6);
        page.fade(0, 0.7);
        page.publish(|page| {
            let place_of_first_box = page.boxes[0];
            page.tree.spatial_nodes[place_of_first_box.0 as usize].parent = page.boxes[2];
            page.tree.structural_epoch += 1;
        });
        assert_eq!(page.boxes_kept_moving(), [1]);
        assert_eq!(page.changes.nodes_the_page_keeps_changing().effects, page.groups);
    }
}
