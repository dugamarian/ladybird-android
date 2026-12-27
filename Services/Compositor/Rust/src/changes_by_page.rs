/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which nodes of its tree a page keeps changing from one tree to the next, as a script does that moves boxes, fades
//! them or clips them otherwise with each step of a scroll. Layers are planned with these, so that a frame shows each
//! step by compositing what is in the boxes otherwise, rather than by having it rastered again.

use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::{
    ClipNodeIndex, EffectNodeIndex, SpatialNodeIndex, VISUAL_VIEWPORT_NODE_INDEX,
};
use libcompositing_rust::visual_context::{
    ClipNodeData, EntriesWorkedOutAsRead, NodesThePageKeepsChanging, SpatialData, SpatialNodeTransforms,
    VisualContextTree, WorldTransformsWorkedOutAsRead,
};
use libgfx_rust::{FloatPoint, FloatRect, IntSize};
use std::cell::LazyCell;
use std::sync::Arc;

/// A page keeps changing a node that it changes again within this time: longer than between two trees of a page that
/// is slow to publish them, and shorter than between two clicks.
const TIME_WITHIN_WHICH_A_NODE_CHANGES_AGAIN: Duration = Duration::from_milliseconds(250);

/// Longer than a finger rests on its way or a busy page takes for a tree, so that a box is rastered as it comes to
/// rest only where it does.
const TIME_UNTIL_A_TRANSFORM_IS_AT_REST: Duration = Duration::from_milliseconds(500);

/// How long after its last change a node stays one that the page keeps changing where another needs its place.
const TIME_A_NODE_KEEPS_ITS_PLACE: Duration = Duration::from_milliseconds(1_000);

/// How many nodes of each kind can be ones that the page keeps changing. What a frame composites and holds in memory
/// grows with each. Of a page that changes more at a time, those nearest to the viewport are. Where more than these are
/// in the viewport, as with a page that draws particles with boxes, no more of them are, as each change has the rest
/// rastered with what is around them in any case.
const MAXIMUM_COUNT_OF_NODES_THE_PAGE_KEEPS_CHANGING: usize = 16;

/// How much nearer to the viewport than a node with a place another has to be to take it, in device pixels, so that no
/// two of them take it from each other as a finger moves the page back and forth.
const DISTANCE_BY_WHICH_A_NODE_IS_NEARER: f32 = 256.0;

/// What a context shows of its page, which tells the boxes in view from those farther down.
#[derive(Clone, Copy, Default)]
pub struct ViewOfPage<'a> {
    /// The size of the layout viewport, in device pixels.
    pub viewport_size: IntSize,
    /// The offset of each spatial node that scrolls or sticks.
    pub scroll_offsets: &'a [FloatPoint],
}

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
        distance_from_viewport: impl Fn(Index) -> f32,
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
        if nodes_to_keep_changing.is_empty() {
            return;
        }
        if self.make_place_for(nodes_to_keep_changing.len(), now) {
            for changed in &mut self.nodes {
                changed.page_keeps_changing_it |= nodes_to_keep_changing.binary_search(&changed.node).is_ok();
            }
        } else {
            self.give_places_to_nearest_of(&nodes_to_keep_changing, distance_from_viewport);
        }
    }

    /// Gives the places to those nearest to the viewport of `nodes`, which are in the order of their indices, and of
    /// the nodes that have one. Leaves everything as it was where more of them are in the viewport than there are places.
    fn give_places_to_nearest_of(&mut self, nodes: &[Index], distance_from_viewport: impl Fn(Index) -> f32) {
        let mut distances: Vec<(bool, f32, Index)> = Vec::with_capacity(nodes.len());
        let mut count_in_viewport = 0;
        for changed in &self.nodes {
            if !changed.page_keeps_changing_it && nodes.binary_search(&changed.node).is_err() {
                continue;
            }
            let distance = distance_from_viewport(changed.node);
            let is_outside_viewport = distance > 0.0;
            if !is_outside_viewport {
                count_in_viewport += 1;
                if count_in_viewport > MAXIMUM_COUNT_OF_NODES_THE_PAGE_KEEPS_CHANGING {
                    return;
                }
            }
            let lead = if changed.page_keeps_changing_it {
                DISTANCE_BY_WHICH_A_NODE_IS_NEARER
            } else {
                0.0
            };
            distances.push((is_outside_viewport, distance - lead, changed.node));
        }
        distances.sort_unstable_by(|a, b| {
            (a.0.cmp(&b.0))
                .then_with(|| a.1.total_cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        distances.truncate(MAXIMUM_COUNT_OF_NODES_THE_PAGE_KEEPS_CHANGING);
        for changed in &mut self.nodes {
            changed.page_keeps_changing_it = distances.iter().any(|(_, _, node)| *node == changed.node);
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

/// How far outside the viewport `rect` of `node` is, along the axis on which it is farther. Zero where it is partly
/// inside.
fn distance_from_viewport_of_rect(
    node: SpatialNodeIndex,
    rect: FloatRect,
    transforms_to_viewport: &impl SpatialNodeTransforms,
    viewport_size: IntSize,
) -> f32 {
    let shown = transforms_to_viewport.map_rect_to_root(node, rect);
    let beside = (-shown.right()).max(shown.x - viewport_size.width as f32);
    let above_or_below = (-shown.bottom()).max(shown.y - viewport_size.height as f32);
    let distance = beside.max(above_or_below).max(0.0);
    if distance.is_finite() { distance } else { 0.0 }
}

/// How far outside the viewport the nearest box around `node` is that its tree has the bounds of. Zero where there is
/// none.
fn distance_from_viewport_of_box_around(
    node: SpatialNodeIndex,
    tree: &VisualContextTree,
    transforms_to_viewport: &impl SpatialNodeTransforms,
    viewport_size: IntSize,
) -> f32 {
    let mut around = node;
    while around != VISUAL_VIEWPORT_NODE_INDEX {
        let node = &tree.spatial_nodes[around.0 as usize];
        if let SpatialData::Transform(transform) = &node.data
            && !transform.bounds.is_empty()
        {
            return distance_from_viewport_of_rect(around, transform.bounds, transforms_to_viewport, viewport_size);
        }
        around = node.parent;
    }
    0.0
}

/// How far outside the viewport what `clip` leaves of its content is.
fn distance_from_viewport_of_clip(
    clip: ClipNodeIndex,
    tree: &VisualContextTree,
    transforms_to_viewport: &impl SpatialNodeTransforms,
    viewport_size: IntSize,
) -> f32 {
    let node = &tree.clip_nodes[clip.0 as usize];
    let rect = match &node.data {
        ClipNodeData::Rect(clip) => clip.rect,
        ClipNodeData::Path(clip) => clip.bounding_rect.to_float(),
        ClipNodeData::Dead => return 0.0,
    };
    // A clip that leaves nothing of its content is at one place all the same.
    let rect = FloatRect::new(rect.x, rect.y, rect.width.max(0.0), rect.height.max(0.0));
    distance_from_viewport_of_rect(node.spatial, rect, transforms_to_viewport, viewport_size)
}

/// What the page of a scene changes from one tree to the next.
#[derive(Default)]
pub struct ChangesByPage {
    transforms: ChangedNodes<SpatialNodeIndex>,
    effects: ChangedNodes<EffectNodeIndex>,
    clips: ChangedNodes<ClipNodeIndex>,
    nodes_the_page_keeps_changing: Arc<NodesThePageKeepsChanging>,
}

impl ChangesByPage {
    pub fn nodes_the_page_keeps_changing(&self) -> &Arc<NodesThePageKeepsChanging> {
        &self.nodes_the_page_keeps_changing
    }

    /// Takes in that the page replaced the tree `earlier` with `tree` at `now`, while `view` was shown of it.
    pub fn tree_was_replaced(
        &mut self,
        earlier: &VisualContextTree,
        tree: &VisualContextTree,
        view: ViewOfPage<'_>,
        now: MonotonicTime,
    ) {
        if earlier.structural_epoch == tree.structural_epoch {
            let changed = tree.nodes_with_other_values_than(earlier);
            let transforms_to_viewport = LazyCell::new(|| {
                WorldTransformsWorkedOutAsRead::new(
                    tree,
                    view.scroll_offsets,
                    None,
                    None,
                    EntriesWorkedOutAsRead::default(),
                )
            });
            let distance_from_viewport =
                |node| distance_from_viewport_of_box_around(node, tree, &*transforms_to_viewport, view.viewport_size);
            self.transforms
                .nodes_changed(&changed.transforms, |_| false, distance_from_viewport, now);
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
                |effect| distance_from_viewport(tree.effect_nodes[effect.0 as usize].spatial),
                now,
            );
            self.clips.nodes_changed(
                &changed.clips,
                |_| false,
                |clip| distance_from_viewport_of_clip(clip, tree, &*transforms_to_viewport, view.viewport_size),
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
            self.clips
                .nodes
                .retain(|changed| tree.has_clip_of_earlier_tree_at(earlier, changed.node));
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
            clips: self
                .clips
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
    use libcompositing_rust::display_list::commands::ClipMode;
    use libcompositing_rust::node_slot_id::NodeSlotId;
    use libcompositing_rust::visual_context::scroll_state::NO_SCROLL_STATE_SLOT;
    use libcompositing_rust::visual_context::{
        ClipData, EffectNodeData, EffectsData, ScrollData, TransformData, TransformDataRole,
    };
    use libgfx_rust::{CompositingAndBlendingOperator, CornerRadii, translation_matrix};

    // A page of boxes that a script moves and groups that it fades, with a new tree every 10 ms.
    struct Page {
        tree: VisualContextTree,
        document: SpatialNodeIndex,
        boxes: Vec<SpatialNodeIndex>,
        groups: Vec<EffectNodeIndex>,
        changes: ChangesByPage,
        milliseconds: i64,
        scrolled_by: f32,
    }

    const PLACE_COUNT: usize = MAXIMUM_COUNT_OF_NODES_THE_PAGE_KEEPS_CHANGING;
    const VIEWPORT_SIZE: IntSize = IntSize {
        width: 400,
        height: 800,
    };

    impl Page {
        fn with(box_count: usize, opacities: &[f32]) -> Self {
            Self::of_boxes(&vec![FloatRect::default(); box_count], opacities)
        }

        // A page of boxes 100 pixels high, one every 200 pixels down the page.
        fn of_boxes_down_the_page(box_count: usize) -> Self {
            let bounds: Vec<FloatRect> = (0..box_count)
                .map(|index| FloatRect::new(0.0, 200.0 * index as f32, 400.0, 100.0))
                .collect();
            Self::of_boxes(&bounds, &[])
        }

        fn of_boxes(bounds_of_boxes: &[FloatRect], opacities: &[f32]) -> Self {
            let mut tree = VisualContextTree::create_identity();
            let scroller = || {
                SpatialData::Scroll(ScrollData {
                    state_slot: NO_SCROLL_STATE_SLOT,
                    owner_paintable: NodeSlotId::INVALID,
                })
            };
            let document = tree.append_spatial(scroller(), VISUAL_VIEWPORT_NODE_INDEX);
            let boxes: Vec<SpatialNodeIndex> = bounds_of_boxes
                .iter()
                .map(|&bounds| {
                    let transform = TransformData {
                        matrix: translation_matrix(0.0, 0.0, 0.0),
                        origin: FloatPoint::default(),
                        sorting_context_root_index: None,
                        flattens_inherited_transform: false,
                        role: TransformDataRole::CssTransform,
                        synthetic_plane: false,
                        establishes_sorting_context: false,
                        bounds,
                    };
                    tree.append_spatial(SpatialData::Transform(transform), document)
                })
                .collect();
            // Each group is in a scroller in the box of its number, if there is one.
            let groups = (0..)
                .zip(opacities)
                .map(|(index, &opacity)| {
                    let around = boxes.get(index).copied().unwrap_or(document);
                    let scroller = tree.append_spatial(scroller(), around);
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
                        scroller,
                        ClipNodeIndex::NONE,
                    )
                })
                .collect();
            Self {
                tree,
                document,
                boxes,
                groups,
                changes: ChangesByPage::default(),
                milliseconds: 1_000,
                scrolled_by: 0.0,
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
            let mut scroll_offsets = vec![FloatPoint::default(); self.tree.spatial_nodes.len()];
            scroll_offsets[self.document.0 as usize].y = -self.scrolled_by;
            let view = ViewOfPage {
                viewport_size: VIEWPORT_SIZE,
                scroll_offsets: &scroll_offsets,
            };
            self.changes.tree_was_replaced(&earlier, &self.tree, view, now);
        }

        fn move_boxes(&mut self, boxes: std::ops::Range<usize>) {
            self.publish(|page| {
                for node in &page.boxes[boxes] {
                    let SpatialData::Transform(transform) = &mut page.tree.spatial_nodes[node.0 as usize].data else {
                        unreachable!("a box has a transform")
                    };
                    transform.matrix = translation_matrix(0.0, page.milliseconds as f32 / 1_000.0, 0.0);
                }
            });
        }

        fn fade(&mut self, group: usize, opacity: f32) {
            self.fade_groups(group..group + 1, opacity);
        }

        fn fade_groups(&mut self, groups: std::ops::Range<usize>, opacity: f32) {
            self.publish(|page| {
                for node in &page.groups[groups] {
                    let EffectNodeData::Effects(effects) = &mut page.tree.effect_nodes[node.0 as usize].data else {
                        unreachable!("a group has effects")
                    };
                    effects.opacity = opacity;
                }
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
    fn a_page_that_moves_more_boxes_in_the_viewport_than_get_layers_is_taken_to_keep_moving_none_of_them() {
        let count = PLACE_COUNT;
        let bounds: Vec<FloatRect> = (0..count + 1)
            .map(|index| FloatRect::new(0.0, 40.0 * index as f32, 400.0, 30.0))
            .collect();
        for mut page in [Page::of_boxes(&bounds, &[]), Page::with(count + 1, &[])] {
            for _ in 0..5 {
                page.move_boxes(0..count + 1);
            }
            assert_eq!(page.boxes_kept_moving(), []);
            page.move_boxes(1..count + 1);
            assert_eq!(page.boxes_kept_moving(), (1..=count).collect::<Vec<_>>());
        }
    }

    // As a page does whose script moves every picture and heading with each step of a scroll, wherever they are.
    #[test]
    fn of_more_boxes_than_get_layers_a_page_is_taken_to_keep_moving_those_nearest_to_the_viewport() {
        let mut page = Page::of_boxes_down_the_page(60);
        page.move_boxes(0..60);
        assert_eq!(page.boxes_kept_moving(), []);
        page.move_boxes(0..60);
        assert_eq!(page.boxes_kept_moving(), (0..PLACE_COUNT).collect::<Vec<_>>());

        // The viewport shows the boxes from 20 to 23.
        page.scrolled_by = 4_050.0;
        page.move_boxes(0..60);
        page.move_boxes(0..60);
        let boxes_around_viewport = page.boxes_kept_moving();
        assert_eq!(boxes_around_viewport.len(), PLACE_COUNT);
        assert!(
            (17..=27).all(|index| boxes_around_viewport.contains(&index)),
            "{boxes_around_viewport:?}"
        );
        // A finger that moves the page back and forth has no box give its place to another.
        for scrolled_by in [4_150.0, 4_000.0, 4_170.0, 4_050.0] {
            page.scrolled_by = scrolled_by;
            page.move_boxes(0..60);
            assert_eq!(page.boxes_kept_moving(), boxes_around_viewport);
        }
    }

    #[test]
    fn a_box_in_the_viewport_takes_the_place_of_one_right_below_it_once_the_page_moves_it_again() {
        let count = PLACE_COUNT;
        let below_viewport = FloatRect::new(0.0, VIEWPORT_SIZE.height as f32 + 20.0, 400.0, 100.0);
        let mut bounds = vec![below_viewport; count];
        bounds.extend([FloatRect::new(0.0, 100.0, 400.0, 100.0); 2]);
        let mut page = Page::of_boxes(&bounds, &[]);
        page.move_boxes(0..count);
        page.move_boxes(0..count);
        page.move_boxes(0..count + 1);
        assert_eq!(page.boxes_kept_moving(), (0..count).collect::<Vec<_>>());
        page.move_boxes(0..count + 2);
        let first_boxes = |box_count: usize| (0..box_count).collect::<Vec<_>>();
        assert_eq!(page.boxes_kept_moving(), [first_boxes(count - 1), vec![count]].concat());
        page.move_boxes(0..count + 2);
        assert_eq!(
            page.boxes_kept_moving(),
            [first_boxes(count - 2), vec![count, count + 1]].concat()
        );
    }

    #[test]
    fn of_more_groups_than_get_layers_a_page_is_taken_to_keep_fading_those_in_the_boxes_nearest_to_the_viewport() {
        let bounds: Vec<FloatRect> = (0..30)
            .map(|index| FloatRect::new(500.0 * index as f32, 0.0, 400.0, 100.0))
            .collect();
        let mut page = Page::of_boxes(&bounds, &[0.5; 30]);
        page.fade_groups(0..30, 0.6);
        page.fade_groups(0..30, 0.7);
        assert_eq!(
            page.changes.nodes_the_page_keeps_changing().effects,
            page.groups[..PLACE_COUNT]
        );
    }

    #[test]
    fn a_box_the_page_moves_now_takes_the_place_of_the_one_it_left_alone_longest() {
        let count = PLACE_COUNT;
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

    // Clips `clips` to rects 100 pixels high, one every 200 pixels down the page, that are `width` wide.
    fn clip_down_the_page_to(page: &mut Page, clips: &[ClipNodeIndex], width: f32) {
        page.publish(|page| {
            for (index, clip) in clips.iter().enumerate() {
                page.tree.clip_nodes[clip.0 as usize].data = ClipNodeData::Rect(ClipData {
                    rect: FloatRect::new(0.0, 200.0 * index as f32, width, 100.0),
                    corner_radii: CornerRadii::default(),
                    mode: ClipMode::Intersect,
                });
            }
        });
    }

    fn page_with_clips(count: usize) -> (Page, Vec<ClipNodeIndex>) {
        let mut page = Page::with(0, &[]);
        let clips: Vec<ClipNodeIndex> = (0..count)
            .map(|_| {
                let clip = ClipNodeData::Rect(ClipData {
                    rect: FloatRect::default(),
                    corner_radii: CornerRadii::default(),
                    mode: ClipMode::Intersect,
                });
                page.tree.append_clip(clip, ClipNodeIndex::NONE, page.document)
            })
            .collect();
        clip_down_the_page_to(&mut page, &clips, 400.0);
        page.milliseconds += 1_000;
        (page, clips)
    }

    #[test]
    fn a_page_keeps_changing_a_clip_that_it_changes_again_within_a_short_while() {
        let (mut page, clips) = page_with_clips(3);
        let clips_kept_changing = |page: &Page| page.changes.nodes_the_page_keeps_changing().clips.clone();
        clip_down_the_page_to(&mut page, &clips[..2], 390.0);
        assert_eq!(clips_kept_changing(&page), []);
        clip_down_the_page_to(&mut page, &clips[..2], 380.0);
        assert_eq!(clips_kept_changing(&page), clips[..2]);
        // A clip that rests is still one that the page keeps changing, and no transform that comes to rest.
        assert_eq!(page.changes.time_until_a_transform_is_at_rest(page.now()), None);
        page.milliseconds += 60_000;
        clip_down_the_page_to(&mut page, &clips[..1], 370.0);
        assert_eq!(clips_kept_changing(&page), clips[..2]);
        // It is until the page has no such clip.
        page.publish(|page| {
            page.tree.clip_nodes[clips[0].0 as usize].parent = clips[2];
            page.tree.structural_epoch += 1;
        });
        assert_eq!(clips_kept_changing(&page), clips[1..2]);
    }

    #[test]
    fn of_more_clips_than_get_layers_a_page_is_taken_to_keep_changing_those_nearest_to_the_viewport() {
        let (mut page, clips) = page_with_clips(60);
        page.scrolled_by = 4_050.0;
        for width in [390.0, 380.0] {
            clip_down_the_page_to(&mut page, &clips, width);
        }
        // The viewport shows the clips from 20 to 23.
        let clips_around_viewport = page.changes.nodes_the_page_keeps_changing().clips.clone();
        assert_eq!(clips_around_viewport.len(), PLACE_COUNT);
        assert!(
            (17..=27).all(|index| clips_around_viewport.contains(&clips[index])),
            "{clips_around_viewport:?}"
        );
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
