/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Scroll anchoring of the viewport: where a layout moves what the viewport shows, the viewport scrolls along with it,
//! so that the page stays where it is on the screen.
//! https://drafts.csswg.org/css-scroll-anchoring/
//!
//! A layout round selects an anchor node among the boxes the viewport shows before it changes the layout, and scrolls
//! the viewport by as much as the layout it committed moved that node. This is the render side's work, which the host
//! hears of as it pays the round. The compositor meanwhile scrolls frames of older layouts, so each scroll offset that
//! goes to it or comes from it says which layout it is an offset in: by the anchoring total, all that scroll anchoring
//! moved the viewport by until then.
//!
//! FIXME: Anchor the scroll containers of elements too, and the horizontal axis where the root element has a vertical
//!        writing mode.
//! FIXME: Prefer the priority candidates: the focused element that is editable, and the active match of a search in the
//!        page.

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{overflow, overflow_anchor, positioning};
use crate::css::css_pixels::{CssPixelPoint, CssPixelRect, CssPixels};
use crate::css::style::tree::StyleNodeID;
use crate::fast_hash::FastSet;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::{LayoutStyleRef, NodeKind, NodeSlotId};
use crate::layout::node_facts::{self, NodeShape};
use crate::painting::paint_read::{GeometryRead, PaintRead, PaintRow};
use crate::painting::paintable_geometry::{
    absolute_border_box_rect, absolute_padding_box_rect, scrollable_overflow_rect,
};
use crate::painting::paintable_rows::PaintableRowsRef;
use crate::painting::scroll_snap::scroll_snapport_rect;
use crate::painting::text_fragment;
use std::time::{Duration, Instant};

/// Where the viewport is scrolled to. It keeps the offset the viewport was last scrolled to and the anchoring total as
/// of then, so that however often scroll anchoring moves the viewport on from there, the offset is rounded once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ViewportScrollPosition {
    scrolled_to: CssPixelPoint,
    anchoring_total_when_scrolled: f64,
    anchoring_total: f64,
}

impl ViewportScrollPosition {
    pub(crate) fn offset(&self) -> CssPixelPoint {
        self.offset_as_of(self.anchoring_total)
    }

    /// All that scroll anchoring moved the viewport down by since the document was made, in CSS pixels. Each
    /// adjustment is a whole number of device pixels, so what the compositor shows moves by none of its rounding.
    pub(crate) fn anchoring_total(&self) -> f64 {
        self.anchoring_total
    }

    fn offset_as_of(&self, anchoring_total: f64) -> CssPixelPoint {
        let moved_by = anchoring_total - self.anchoring_total_when_scrolled;
        CssPixelPoint::new(
            self.scrolled_to.x,
            CssPixels::nearest_value_for(self.scrolled_to.y.to_double() + moved_by),
        )
    }

    /// Scrolls the viewport to `offset`, an offset in the layout as of `anchoring_total`. Answers whether that scrolls
    /// it: The viewport may be there already, as when the host hands back what scroll anchoring moved it to.
    pub(crate) fn scroll_to(&mut self, offset: CssPixelPoint, anchoring_total: f64) -> bool {
        if self.offset_as_of(anchoring_total) == offset {
            return false;
        }
        self.scrolled_to = offset;
        self.anchoring_total_when_scrolled = anchoring_total;
        true
    }

    /// Moves the viewport to where scroll anchoring, having moved it by `anchoring_total` in all, has it. Answers
    /// whether that moves it.
    pub(crate) fn take_anchoring_total(&mut self, anchoring_total: f64) -> bool {
        std::mem::replace(&mut self.anchoring_total, anchoring_total) != anchoring_total
    }
}

/// What the layout rounds of a document keep to anchor its viewport.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScrollAnchoring {
    viewport: ViewportScrollPosition,
    anchor: Option<AnchorNode>,
    /// Whether a round selected the anchor node of a layout that no round committed yet. The rounds of that layout keep
    /// the node: the first of them may have built its box again, which then has no place until the last.
    awaits_layout: bool,
    triggers: SuppressionTriggers,
    turns: Turns,
}

/// https://drafts.csswg.org/css-scroll-anchoring/#anchor-node
#[derive(Clone, Copy, Debug, PartialEq)]
struct AnchorNode {
    node: StyleNodeID,
    /// Where the top edge of the node's box was in the document, in the layout committed last.
    top: CssPixels,
}

/// The style changes since the last layout that suppress the adjustment for the next one.
/// https://drafts.csswg.org/css-scroll-anchoring/#suppression-triggers
#[derive(Clone, Debug, Default)]
struct SuppressionTriggers {
    /// Whether an element left the flow or joined it.
    flow_changed: bool,
    /// The elements that suppress the adjustment where the path from the anchor node to the viewport leads through them.
    changed_elements: FastSet<StyleNodeID>,
}

/// How a style change suppresses the adjustment for the next layout: whatever the anchor node is, or where the box that
/// changes is on the path from it to the viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SuppressionTrigger {
    ChangesFlow,
    ChangesPath,
}

impl SuppressionTrigger {
    fn of_style_change(old: ComputedValuesView<'_>, new: ComputedValuesView<'_>) -> Option<Self> {
        // - Any change to the computed value of the position property on any element inside the scrollable area that
        //   takes the element out of the flow, or puts it into the flow.
        if old.is_absolutely_positioned() != new.is_absolutely_positioned() {
            return Some(Self::ChangesFlow);
        }

        // - Any change to the computed value of any of the following properties on any element in the path from the
        //   anchor node to the scrollable element (or document), inclusive of both: top, left, right, or bottom; margin
        //   or padding; any of the width or height-related properties; transform and the individual transform
        //   properties; position.
        let (old_surround, new_surround) = (old.surround(), new.surround());
        let (old_transform, new_transform) = (old.transform(), new.transform());
        let surround_is_same = std::ptr::eq(old_surround, new_surround)
            || (old_surround.inset == new_surround.inset
                && old_surround.top_anchor_inset == new_surround.top_anchor_inset
                && old_surround.right_anchor_inset == new_surround.right_anchor_inset
                && old_surround.bottom_anchor_inset == new_surround.bottom_anchor_inset
                && old_surround.left_anchor_inset == new_surround.left_anchor_inset
                && old_surround.margin == new_surround.margin
                && old_surround.padding == new_surround.padding);
        let sizing_is_same = std::ptr::eq(old.sizing(), new.sizing()) || old.sizing() == new.sizing();
        let transform_is_same = std::ptr::eq(old_transform, new_transform)
            || (old_transform.transformations == new_transform.transformations
                && old_transform.translate == new_transform.translate
                && old_transform.rotate == new_transform.rotate
                && old_transform.scale == new_transform.scale);
        if old.position() == new.position() && surround_is_same && sizing_is_same && transform_is_same {
            return None;
        }
        Some(Self::ChangesPath)
    }
}

/// How often in a row scroll anchoring turns around, each time less than `QUICK_TURN` after the last and with no scroll
/// in between, before it leaves the viewport alone until the next scroll.
const MOST_QUICK_TURNS: u32 = 10;
const QUICK_TURN: Duration = Duration::from_millis(500);

/// The turns the adjustments since the last scroll made. A page may answer each adjustment with a change of the layout
/// that calls for the opposite one, as one does whose header grows as the page scrolls up and shrinks as it scrolls
/// down, and would go back and forth without an end.
#[derive(Clone, Copy, Debug, Default)]
struct Turns {
    last_moved_down: bool,
    last_turn: Option<Instant>,
    quick_turns: u32,
}

impl Turns {
    /// Notes an adjustment at `now` that scrolls the viewport down or up, and answers whether it may.
    fn allow(&mut self, moves_down: bool, now: Instant) -> bool {
        if self.quick_turns == MOST_QUICK_TURNS {
            return false;
        }
        if self.last_turn.is_none() || self.last_moved_down != moves_down {
            let is_quick = self
                .last_turn
                .is_some_and(|last_turn| now.saturating_duration_since(last_turn) < QUICK_TURN);
            self.quick_turns = if is_quick { self.quick_turns + 1 } else { 0 };
            self.last_turn = Some(now);
            self.last_moved_down = moves_down;
        }
        self.quick_turns < MOST_QUICK_TURNS
    }
}

impl ScrollAnchoring {
    pub(crate) fn viewport(&self) -> &ViewportScrollPosition {
        &self.viewport
    }

    /// Scrolls the viewport as [`ViewportScrollPosition::scroll_to`] does. A scroll shows other boxes, so the next
    /// layout selects an anchor node anew.
    pub(crate) fn scroll_viewport_to(&mut self, offset: CssPixelPoint, anchoring_total: f64) -> bool {
        let scrolled = self.viewport.scroll_to(offset, anchoring_total);
        if scrolled {
            self.anchor = None;
            self.turns = Turns::default();
        }
        scrolled
    }

    /// Forgets a node whose identity another node may get.
    pub(crate) fn forget_style_node(&mut self, node: StyleNodeID) {
        self.anchor = self.anchor.filter(|anchor| anchor.node != node);
        self.triggers.changed_elements.remove(&node);
    }
}

impl LayoutNodeArena {
    /// Selects the anchor node of the viewport in the layout the document has, for the round that is about to change it.
    /// The node of the layout before stays the anchor node while it has a box, as nothing scrolled the viewport since.
    /// https://drafts.csswg.org/css-scroll-anchoring/#anchor-node-selection
    pub(crate) fn select_scroll_anchor(&mut self) {
        if self.scroll_anchoring.awaits_layout {
            return;
        }
        self.scroll_anchoring.awaits_layout = true;
        let scroll_offset = self.scroll_anchoring.viewport.offset();
        // NB: Anchoring the viewport at its very top would hide what a page adds there.
        if scroll_offset.y == CssPixels::default() {
            self.scroll_anchoring.anchor = None;
            return;
        }
        let rows = self.paintable_rows();
        if let Some(anchor) = self.scroll_anchoring.anchor
            && top_edge(&rows, self.bound_row(anchor.node)).is_some()
        {
            return;
        }
        let viewport = self.bound_viewport_row();
        let anchor = rows
            .paintable_row_is_populated(viewport)
            .then(|| {
                let scrollport = absolute_padding_box_rect(&rows, viewport).translated_by(scroll_offset);
                let search = AnchorSearch {
                    rows: &rows,
                    viewport,
                    // https://drafts.csswg.org/css-scroll-snap-1/#optimal-viewing-region
                    visible: scroll_snapport_rect(&rows, viewport, scrollport),
                };
                let row = search.find_in(viewport)?;
                Some(AnchorNode {
                    node: self.node_style_node(row)?,
                    top: top_edge(&rows, row)?,
                })
            })
            .flatten();
        drop(rows);
        self.scroll_anchoring.anchor = anchor;
    }

    /// Scrolls the viewport by as much as the layout a round just committed moved the anchor node, unless a style change
    /// suppresses that. `now` is when.
    /// https://drafts.csswg.org/css-scroll-anchoring/#scroll-adjustment
    pub(crate) fn adjust_viewport_to_scroll_anchor(&mut self, now: Instant) {
        self.scroll_anchoring.awaits_layout = false;
        let triggers = std::mem::take(&mut self.scroll_anchoring.triggers);
        let Some(anchor) = self.scroll_anchoring.anchor.take() else {
            return;
        };
        let rows = self.paintable_rows();
        let row = self.bound_row(anchor.node);
        // FIXME: Go by the next box the viewport showed where the anchor node has no box anymore.
        let Some(top) = top_edge(&rows, row) else {
            return;
        };
        if triggers.flow_changed || triggers.suppress_on_path_from(&rows, row) {
            return;
        }
        drop(rows);
        self.scroll_anchoring.anchor = Some(AnchorNode { top, ..anchor });

        // NB: Each layout goes by the device pixel the anchor node starts at, so that what the adjustments round off
        //     does not add up.
        let device_pixels_per_css_pixel = self
            .paint_state()
            .visual_context
            .last_tree_inputs
            .map_or(1.0, |inputs| inputs.device_pixels_per_css_pixel);
        let device_pixel_at = |y: CssPixels| (y.to_double() * device_pixels_per_css_pixel).round();
        let distance = device_pixel_at(top) - device_pixel_at(anchor.top);
        if distance == 0.0 || !self.scroll_anchoring.turns.allow(distance > 0.0, now) {
            return;
        }
        let viewport = &mut self.scroll_anchoring.viewport;
        viewport.take_anchoring_total(viewport.anchoring_total + distance / device_pixels_per_css_pixel);
        self.note_scroll_offsets_moved();
        // The layout may have moved the end of the scroll range by another distance.
        let viewport = self.bound_viewport_row();
        self.scrollable_overflow.scroll_offset_clamp_candidates.push(viewport);
    }

    /// Heeds the style that the laid out box in `row` was given in place of `old`, which the caller keeps pinned.
    pub(crate) fn heed_restyle_in_scroll_anchoring(&mut self, row: NodeSlotId, old: Option<LayoutStyleRef>) {
        // A table is given the style its element published, and then hands what places it to its wrapper again.
        if self.heeds_styles_in_scroll_anchoring() && self.table_wrapper_of(row).is_none() {
            self.note_suppression_trigger(row, old);
        }
    }

    /// Heeds the style of the box in `row`, which the build made for a node that may have had another one so far.
    pub(crate) fn heed_rebuild_in_scroll_anchoring(&mut self, row: NodeSlotId) {
        if self.heeds_styles_in_scroll_anchoring()
            && let Some(replaced) = self.next_row_sharing_dom_node_with(row, row)
        {
            let replaced = self.table_wrapper_of(replaced).unwrap_or(replaced);
            self.note_suppression_trigger(row, self.data(replaced).style.get());
        }
    }

    /// Whether a style change may suppress an adjustment, which only a viewport that is scrolled down gets.
    fn heeds_styles_in_scroll_anchoring(&self) -> bool {
        !self.scroll_anchoring.triggers.flow_changed
            && self.scroll_anchoring.viewport.offset().y != CssPixels::default()
    }

    fn note_suppression_trigger(&mut self, row: NodeSlotId, old: Option<LayoutStyleRef>) {
        let (Some(old), Some(new)) = (old, self.node_style_if_live(row)) else {
            return;
        };
        // SAFETY: The callers keep the old style pinned through these comparisons.
        let old = unsafe { old.view() };
        let excludes_others = old.misc_interaction().overflow_anchor != new.misc_interaction().overflow_anchor;
        let trigger = SuppressionTrigger::of_style_change(old, new);
        if excludes_others {
            self.scroll_anchoring.anchor = None;
        }
        match trigger {
            Some(SuppressionTrigger::ChangesFlow) => self.scroll_anchoring.triggers.flow_changed = true,
            Some(SuppressionTrigger::ChangesPath) => {
                if let Some(element) = self.element_on_path_through(row) {
                    self.scroll_anchoring.triggers.changed_elements.insert(element);
                }
            }
            None => {}
        }
    }

    /// The element whose box the box in `row` is, or is the table wrapper of.
    fn element_on_path_through(&self, row: NodeSlotId) -> Option<StyleNodeID> {
        let row = if self.data(row).kind.get() == NodeKind::TableWrapper {
            self.children(row)
                .find(|&child| self.table_wrapper_of(child) == Some(row))?
        } else {
            row
        };
        self.dom_node_style_node(row)
    }
}

impl SuppressionTriggers {
    /// Whether a style change on the path from the anchor node in `row` to the viewport suppresses the adjustment.
    fn suppress_on_path_from(&self, arena: &impl PaintRead, row: NodeSlotId) -> bool {
        if self.changed_elements.is_empty() {
            return false;
        }
        std::iter::successors(Some(row), |&row| {
            if is_absolutely_positioned(arena, row) {
                arena.node_containing_block_if_live(row)
            } else {
                arena.node_parent_if_live(row)
            }
        })
        .any(|row| {
            arena
                .node_style_node(row)
                .is_some_and(|element| self.changed_elements.contains(&element))
        })
    }
}

fn is_absolutely_positioned(arena: &impl PaintRead, row: NodeSlotId) -> bool {
    arena.node(row).is_some_and(|node| {
        // NB: The row of a text node has the style of its parent.
        !node_facts::kind_is_text(node.kind()) && node.style().is_some_and(|style| style.is_absolutely_positioned())
    })
}

/// Where the box in `row`, that of an element or a text node, starts in the document, if it is laid out.
fn top_edge(arena: &impl PaintRead, row: NodeSlotId) -> Option<CssPixels> {
    let kind = arena.node_kind_if_live(row)?;
    if node_facts::kind_is_text(kind) {
        return rect_of_text(arena, row).map(CssPixelRect::top);
    }
    arena
        .paintable_row_is_populated(row)
        .then(|| absolute_border_box_rect(arena, row).top())
}

/// What the text of the text node in `row` covers in the document, if any line holds some of it.
fn rect_of_text(arena: &impl PaintRead, row: NodeSlotId) -> Option<CssPixelRect> {
    let mut covered: Option<CssPixelRect> = None;
    let rows_of_text = arena.text_fragments(row);
    text_fragment::for_each_fragment_of_nodes(arena, rows_of_text.as_slice(), |_, _, fragment| {
        let rect = text_fragment::absolute_rect(arena, fragment);
        match &mut covered {
            Some(covered) => covered.unite(rect),
            None => covered = Some(rect),
        }
        true
    });
    covered
}

/// The search for the anchor node among the boxes in the viewport.
struct AnchorSearch<'a> {
    rows: &'a PaintableRowsRef<'a>,
    viewport: NodeSlotId,
    /// The part of the document that the viewport shows, in document coordinates.
    visible: CssPixelRect,
}

/// What a box is to the search for the anchor node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Candidate {
    /// Neither the box nor what is in it can be the anchor node.
    Excluded,
    /// The box can't be the anchor node, but what is in it can.
    PassedThrough,
    /// The box is the anchor node, unless something in it is.
    PartlyVisible,
    /// The box is the anchor node.
    FullyVisible,
}

impl AnchorSearch<'_> {
    /// Finds the anchor node in the box in `row` and what is in it.
    /// https://drafts.csswg.org/css-scroll-anchoring/#candidate-examination
    fn find_in(&self, row: NodeSlotId) -> Option<NodeSlotId> {
        let candidate = self.examine(row);
        match candidate {
            Candidate::Excluded => return None,
            Candidate::FullyVisible => return Some(row),
            Candidate::PassedThrough | Candidate::PartlyVisible => {}
        }
        // FIXME: Look at the absolutely positioned boxes that this box contains too where they are in a box that the
        //        viewport doesn't show.
        self.rows
            .children(row)
            .find_map(|child| self.find_in(child))
            .or((candidate == Candidate::PartlyVisible).then_some(row))
    }

    fn examine(&self, row: NodeSlotId) -> Candidate {
        if row == self.viewport {
            return Candidate::PassedThrough;
        }
        let Some(node) = self.rows.node(row) else {
            return Candidate::Excluded;
        };
        // Anonymous boxes, generated content and the slices of a first letter are not the box of a node.
        let is_box_of_node =
            PaintRead::node_style_node(self.rows, row).is_some_and(|style_node| self.rows.bound_row(style_node) == row);
        if node_facts::kind_is_text(node.kind()) {
            return if is_box_of_node {
                self.candidate_covering(rect_of_text(self.rows, row).unwrap_or_default())
            } else {
                Candidate::Excluded
            };
        }

        // https://drafts.csswg.org/css-scroll-anchoring/#excluded-subtrees
        // NB: A box that is fixed or sticky does not move along with what the viewport scrolls.
        let Some(style) = node.style() else {
            return Candidate::Excluded;
        };
        if style.misc_interaction().overflow_anchor == overflow_anchor::NONE
            || matches!(style.position(), positioning::FIXED | positioning::STICKY)
        {
            return Candidate::Excluded;
        }

        // An inline box is where the lines are that hold it, so what is on them says more of where it is.
        if node.kind() == NodeKind::InlineNode || !is_box_of_node {
            return Candidate::PassedThrough;
        }
        if !node_facts::kind_is_box(node.kind()) || !self.rows.paintable_row_is_populated(row) {
            return Candidate::Excluded;
        }

        let mut bounds = absolute_border_box_rect(self.rows, row);
        // A box that shows its overflow may hold something further down than it reaches itself, such as a float.
        if style.overflow_x() == overflow::VISIBLE
            && style.overflow_y() == overflow::VISIBLE
            && let Some(overflow) = scrollable_overflow_rect(self.rows, row)
        {
            bounds.set_bottom(bounds.bottom().max(overflow.bottom()));
        }
        let candidate = self.candidate_covering(bounds);
        // NB: What is in a scroll container that is scrolled, or in an SVG viewport, is not shown where its layout has
        //     it, so these are looked at from the outside only.
        if candidate == Candidate::PartlyVisible
            && (node.kind() == NodeKind::SVGSVGBox || self.rows.row_scroll_offset(row).y != CssPixels::default())
        {
            return Candidate::FullyVisible;
        }
        candidate
    }

    fn candidate_covering(&self, bounds: CssPixelRect) -> Candidate {
        if !self.visible.intersects(bounds) {
            Candidate::Excluded
        } else if self.visible.contains_rect(bounds) {
            Candidate::FullyVisible
        } else {
            Candidate::PartlyVisible
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::computed_value_types::{ComputedLengthPercentageOrAuto, ComputedStyleValueHandle};
    use crate::css::style::layout_style::{LayoutScratchStyle, ScratchGroups};
    use crate::layout::fragment_tree::FragmentLink;
    use crate::layout::node_data::NodeFlag;
    use crate::painting::host::FfiVisualContextTreeInputs;
    use crate::stage::MainThread;
    use std::sync::Arc;

    fn px(value: f64) -> CssPixels {
        CssPixels::nearest_value_for(value)
    }

    fn down_to(y: f64) -> CssPixelPoint {
        CssPixelPoint::new(CssPixels::default(), px(y))
    }

    fn fifty_percent() -> ComputedLengthPercentageOrAuto {
        ComputedLengthPercentageOrAuto::new(false, ComputedStyleValueHandle::percentage(50.0))
    }

    /// A page in a viewport of 400×600 CSS pixels whose boxes the tests lay out by hand.
    struct Page {
        arena: LayoutNodeArena,
        viewport: NodeSlotId,
        /// The styles, which the rows point at.
        styles: Vec<Box<LayoutScratchStyle>>,
        now: Instant,
    }

    impl Page {
        fn scrolled_to(y: f64) -> Self {
            let mut arena = LayoutNodeArena::new();
            let viewport = arena.allocate_for_test().slot;
            arena.write_shape(viewport).set_kind(NodeKind::Viewport);
            arena.populate_paintable_row(viewport);
            arena.bind_row(viewport);
            let mut page = Self {
                arena,
                viewport,
                styles: Vec::new(),
                now: Instant::now(),
            };
            page.set_style(viewport, |_| {});
            page.place(viewport, 0.0, 600.0);
            page.scroll_to(y);
            page
        }

        /// Adds a box with the style node `node` at the end of `parent`, `top` below where that starts.
        fn add(&mut self, node: u32, parent: NodeSlotId, top: f64, height: f64) -> NodeSlotId {
            self.add_styled(node, parent, top, height, |_| {})
        }

        fn add_styled(
            &mut self,
            node: u32,
            parent: NodeSlotId,
            top: f64,
            height: f64,
            style: impl FnOnce(&mut ScratchGroups),
        ) -> NodeSlotId {
            let row = self.arena.allocate_for_test().slot;
            self.arena.write_shape(row).set_kind(NodeKind::BlockContainer);
            self.arena.populate_paintable_row(row);
            self.arena.set_style_node_for_test(row, StyleNodeID::from_raw(node));
            self.arena.bind_row(row);
            self.arena.insert_child(parent, row, NodeSlotId::INVALID);
            self.arena.paintable_rows_mut().paintable_data_mut(row).containing_block = parent;
            self.set_style(row, style);
            self.place(row, top, height);
            row
        }

        fn set_style(&mut self, row: NodeSlotId, style: impl FnOnce(&mut ScratchGroups)) {
            let style = Box::new(LayoutScratchStyle::over_defaults(style));
            self.arena.write_shape(row).set_style(Some(style.style()));
            self.styles.push(style);
        }

        fn restyle(&mut self, row: NodeSlotId, style: impl FnOnce(&mut ScratchGroups)) {
            let old = self.arena.data(row).style.get();
            self.set_style(row, style);
            self.arena.heed_restyle_in_scroll_anchoring(row, old);
        }

        fn place(&mut self, row: NodeSlotId, top: f64, height: f64) {
            let mut link = FragmentLink::for_test(row);
            link.placement.containing_block = self.arena.paintable_rows().paintable_data(row).containing_block;
            link.offset = down_to(top).into();
            let fragment = Arc::get_mut(&mut link.fragment).unwrap();
            fragment.sides.content_size.width = px(400.0);
            fragment.sides.content_size.height = px(height);
            self.arena.set_committed_fragment_link(row, link, None);
            self.arena.clear_absolute_rect_memo();
        }

        fn scroll_to(&mut self, y: f64) {
            let anchoring_total = self.arena.scroll_anchoring.viewport().anchoring_total();
            self.arena.set_viewport_scroll_offset(down_to(y), anchoring_total);
        }

        /// Runs a layout round that makes `change`, and answers where it leaves the viewport.
        fn lay_out(&mut self, change: impl FnOnce(&mut Self)) -> f64 {
            self.arena.select_scroll_anchor();
            change(self);
            self.arena.adjust_viewport_to_scroll_anchor(self.now);
            self.scroll_offset()
        }

        fn scroll_offset(&self) -> f64 {
            self.arena.row_scroll_offset(self.viewport).y.to_double()
        }

        fn anchor(&self) -> Option<StyleNodeID> {
            self.arena.scroll_anchoring.anchor.map(|anchor| anchor.node)
        }
    }

    impl Drop for Page {
        fn drop(&mut self) {
            self.arena
                .free_subtree(self.viewport)
                .destroy_shells_and_invoke_callbacks(&MainThread::for_test());
        }
    }

    #[test]
    fn the_viewport_moves_along_with_what_it_shows() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let above = page.add(1, viewport, 0.0, 100.0);
        let shown = page.add(2, viewport, 100.0, 2000.0);

        let moved_to = page.lay_out(|page| {
            page.place(above, 0.0, 200.0);
            page.place(shown, 200.0, 2000.0);
        });
        assert_eq!(moved_to, 250.0);
        assert_eq!(page.anchor(), StyleNodeID::from_raw(2));
        assert_eq!(page.arena.scroll_anchoring.viewport().anchoring_total(), 100.0);
        assert!(page.arena.paint_state().visual_context.needs_to_refresh_scroll_state);
        // Clamping it into the scroll range, which the layout may have moved too, comes after.
        assert_eq!(
            page.arena.scrollable_overflow.scroll_offset_clamp_candidates,
            [viewport]
        );

        let moved_to = page.lay_out(|page| {
            page.place(above, 0.0, 70.0);
            page.place(shown, 70.0, 2000.0);
        });
        assert_eq!(moved_to, 120.0);
        assert_eq!(page.arena.scroll_anchoring.viewport().anchoring_total(), -30.0);
    }

    #[test]
    fn a_layout_that_keeps_what_the_viewport_shows_in_place_moves_nothing() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        page.add(1, viewport, 0.0, 100.0);
        let shown = page.add(2, viewport, 100.0, 300.0);
        let below = page.add(3, viewport, 400.0, 2000.0);

        let moved_to = page.lay_out(|page| {
            page.place(shown, 100.0, 500.0);
            page.place(below, 600.0, 2000.0);
        });
        assert_eq!(moved_to, 150.0);
        assert!(page.arena.scrollable_overflow.scroll_offset_clamp_candidates.is_empty());
    }

    #[test]
    fn a_viewport_at_its_top_stays_there() {
        let mut page = Page::scrolled_to(0.0);
        let viewport = page.viewport;
        let above = page.add(1, viewport, 0.0, 100.0);
        let shown = page.add(2, viewport, 100.0, 2000.0);

        let moved_to = page.lay_out(|page| {
            page.place(above, 0.0, 200.0);
            page.place(shown, 200.0, 2000.0);
        });
        assert_eq!(moved_to, 0.0);
        assert_eq!(page.anchor(), None);
    }

    #[test]
    fn a_box_shown_in_part_gives_way_to_the_first_box_shown_in_it() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let wrapper = page.add(1, viewport, 0.0, 2000.0);
        page.add(2, wrapper, 0.0, 100.0);
        // The second box is shown from its middle on, the third one whole.
        let second = page.add(3, wrapper, 100.0, 100.0);
        let third = page.add(4, wrapper, 200.0, 100.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(3));

        // The box the second one got meanwhile has nothing to show.
        page.scroll_to(151.0);
        page.add(5, second, 60.0, 0.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(3));

        page.scroll_to(200.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(4));
        let moved_to = page.lay_out(|page| {
            page.place(second, 100.0, 130.0);
            page.place(third, 230.0, 100.0);
        });
        assert_eq!(moved_to, 230.0);
    }

    #[test]
    fn boxes_that_do_not_scroll_along_and_those_the_page_leaves_out_are_no_anchor() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        page.add_styled(1, viewport, 150.0, 50.0, |style| {
            style.set_position(positioning::STICKY)
        });
        page.add_styled(2, viewport, 150.0, 50.0, |style| style.set_position(positioning::FIXED));
        let left_out = page.add_styled(3, viewport, 0.0, 2000.0, |style| {
            style.misc_interaction_mut().overflow_anchor = overflow_anchor::NONE;
        });
        page.add(4, left_out, 200.0, 100.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), None);

        page.add(5, viewport, 300.0, 100.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(5));
    }

    #[test]
    fn the_anchor_is_selected_anew_once_the_page_leaves_out_other_boxes() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let left_out = page.add(1, viewport, 100.0, 100.0);
        let shown = page.add(2, viewport, 200.0, 2000.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(1));

        page.restyle(left_out, |style| {
            style.misc_interaction_mut().overflow_anchor = overflow_anchor::NONE;
        });
        assert_eq!(page.lay_out(|page| page.place(shown, 230.0, 2000.0)), 180.0);
        assert_eq!(page.anchor(), StyleNodeID::from_raw(2));

        page.restyle(shown, |style| {
            style.misc_interaction_mut().overflow_anchor = overflow_anchor::NONE;
        });
        assert_eq!(page.lay_out(|page| page.place(shown, 260.0, 2000.0)), 180.0);
        assert_eq!(page.anchor(), None);
    }

    #[test]
    fn a_box_comes_in_the_order_of_the_tree_wherever_its_position_puts_it() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let wrapper = page.add(1, viewport, 0.0, 2000.0);
        let positioned = page.add_styled(2, wrapper, 300.0, 100.0, |style| {
            style.set_position(positioning::ABSOLUTE)
        });
        page.add(3, wrapper, 200.0, 100.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(2));

        page.scroll_to(160.0);
        page.place(positioned, 1000.0, 100.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(3));
    }

    #[test]
    fn a_box_that_ends_above_the_viewport_is_searched_for_what_overflows_it() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let wrapper = page.add(1, viewport, 0.0, 100.0);
        let float = page.add(2, wrapper, 50.0, 400.0);
        let overflow = CssPixelRect::new(px(0.0), px(0.0), px(400.0), px(450.0));
        let mut link = FragmentLink::for_test(wrapper);
        link.placement.containing_block = viewport;
        let fragment = Arc::get_mut(&mut link.fragment).unwrap();
        fragment.sides.content_size.width = px(400.0);
        fragment.sides.content_size.height = px(100.0);
        fragment.scrollable_overflow.rect_relative_to_padding_box = overflow;
        page.arena.set_committed_fragment_link(wrapper, link, None);
        page.arena.clear_absolute_rect_memo();

        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(2));
        assert_eq!(page.lay_out(|page| page.place(float, 80.0, 400.0)), 180.0);
    }

    #[test]
    fn what_a_scroller_has_scrolled_is_looked_at_from_the_outside_only() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        page.add_styled(1, viewport, 100.0, 300.0, |style| {
            style.set_overflow(overflow::AUTO, overflow::AUTO);
        });
        let scroller = page.arena.bound_row(StyleNodeID::from_raw(1).unwrap());
        page.add(2, scroller, 100.0, 100.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(2));

        page.scroll_to(160.0);
        page.arena
            .set_element_scroll_offset(StyleNodeID::from_raw(1).unwrap(), down_to(20.0));
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(1));
    }

    #[test]
    fn scroll_padding_hides_what_is_behind_it() {
        let mut page = Page::scrolled_to(150.0);
        let root = page.add_styled(1, page.viewport, 0.0, 2000.0, |style| {
            style.misc_interaction_mut().scroll_padding.top = fifty_percent();
        });
        page.arena.set_node_flag(root, NodeFlag::IsDocumentElement, true);
        page.add(2, root, 150.0, 300.0);
        page.add(3, root, 450.0, 300.0);
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), StyleNodeID::from_raw(3));
    }

    /// What scrolling to 150 and then moving the anchor node, a box in a box, 100 down with `change` leaves the viewport
    /// at. `change` is handed the anchor node, the box it is in and the box above that.
    fn moved_to_after(change: impl FnOnce(&mut Page, NodeSlotId, NodeSlotId, NodeSlotId)) -> f64 {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let above = page.add(1, viewport, 0.0, 100.0);
        let parent = page.add(2, viewport, 100.0, 2000.0);
        let anchor = page.add(3, parent, 60.0, 100.0);
        page.lay_out(|page| {
            page.place(above, 0.0, 200.0);
            page.place(parent, 200.0, 2000.0);
            change(page, anchor, parent, above);
        })
    }

    #[test]
    fn what_the_page_does_to_a_box_on_the_way_to_the_viewport_suppresses_the_adjustment() {
        assert_eq!(moved_to_after(|_, _, _, _| {}), 250.0);
        let edits: [fn(&mut ScratchGroups); 4] = [
            |style| style.surround_mut().margin.top = fifty_percent(),
            |style| style.surround_mut().padding.bottom = fifty_percent(),
            |style| style.surround_mut().inset.top = fifty_percent(),
            |style| style.set_position(positioning::RELATIVE),
        ];
        for edit in edits {
            assert_eq!(moved_to_after(|page, anchor, _, _| page.restyle(anchor, edit)), 150.0);
            assert_eq!(moved_to_after(|page, _, parent, _| page.restyle(parent, edit)), 150.0);
            // The box above is not on the way, and stays in its flow.
            assert_eq!(moved_to_after(|page, _, _, above| page.restyle(above, edit)), 250.0);
        }
        assert_eq!(
            moved_to_after(|page, _, parent, _| page.restyle(parent, |style| {
                style.misc_interaction_mut().overflow_anchor = overflow_anchor::AUTO;
            })),
            250.0
        );
    }

    #[test]
    fn a_box_that_leaves_its_flow_or_joins_it_suppresses_the_adjustment() {
        for position in [positioning::FIXED, positioning::ABSOLUTE] {
            assert_eq!(
                moved_to_after(|page, _, _, above| page.restyle(above, |style| style.set_position(position))),
                150.0
            );
        }

        // It suppresses that of the next layout only.
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let above = page.add(1, viewport, 0.0, 100.0);
        let shown = page.add(2, viewport, 100.0, 2000.0);
        let moved_to = page.lay_out(|page| {
            page.restyle(above, |style| style.set_position(positioning::FIXED));
            page.place(shown, 0.0, 2000.0);
        });
        assert_eq!(moved_to, 150.0);
        assert_eq!(page.lay_out(|page| page.place(shown, 30.0, 2000.0)), 180.0);
    }

    #[test]
    fn a_node_whose_box_is_built_again_stays_the_anchor() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let above = page.add(1, viewport, 0.0, 100.0);
        let shown = page.add(2, viewport, 100.0, 2000.0);
        page.arena.select_scroll_anchor();
        page.arena.remove_child(viewport, shown);
        page.add(2, viewport, 0.0, 0.0);
        // A round that goes on from the build of another one has no place of the new box to go by.
        page.arena.select_scroll_anchor();
        let rebuilt = page.arena.bound_row(StyleNodeID::from_raw(2).unwrap());
        page.place(above, 0.0, 140.0);
        page.place(rebuilt, 140.0, 2000.0);
        page.arena.adjust_viewport_to_scroll_anchor(page.now);
        assert_eq!(page.scroll_offset(), 190.0);
        page.arena
            .free_subtree(shown)
            .destroy_shells_and_invoke_callbacks(&MainThread::for_test());
    }

    #[test]
    fn an_anchor_without_a_box_moves_nothing() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let above = page.add(1, viewport, 0.0, 100.0);
        let shown = page.add(2, viewport, 100.0, 100.0);
        let below = page.add(3, viewport, 200.0, 2000.0);
        let moved_to = page.lay_out(|page| {
            page.arena.remove_child(page.viewport, shown);
            page.arena.unbind_row(shown);
            page.place(above, 0.0, 200.0);
            page.place(below, 200.0, 2000.0);
        });
        assert_eq!(moved_to, 150.0);
        assert_eq!(page.anchor(), None);
        page.arena
            .free_subtree(shown)
            .destroy_shells_and_invoke_callbacks(&MainThread::for_test());

        let node = StyleNodeID::from_raw(1).unwrap();
        page.lay_out(|_| {});
        assert_eq!(page.anchor(), Some(node));
        page.arena.scroll_anchoring.forget_style_node(node);
        assert_eq!(page.anchor(), None);
    }

    #[test]
    fn the_viewport_moves_by_whole_device_pixels_that_round_nothing_off_for_good() {
        let mut page = Page::scrolled_to(150.0);
        page.arena.paint_state_mut().visual_context.last_tree_inputs = Some(FfiVisualContextTreeInputs {
            device_pixels_per_css_pixel: 3.0,
            visual_viewport_offset_x: 0.0,
            visual_viewport_offset_y: 0.0,
            visual_viewport_scale: 1.0,
            force_dark: false,
        });
        let viewport = page.viewport;
        let shown = page.add(1, viewport, 100.0, 2000.0);
        for step in 1..=40 {
            let top = 100.0 + f64::from(step) * 0.4;
            page.lay_out(|page| page.place(shown, top, 2000.0));
            let device_pixels = page.arena.scroll_anchoring.viewport().anchoring_total() * 3.0;
            assert!((device_pixels - device_pixels.round()).abs() < 1e-9);
            assert!((device_pixels - (top - 100.0) * 3.0).abs() < 0.51);
        }
        assert_eq!(page.scroll_offset(), 166.0);
    }

    #[test]
    fn a_page_that_answers_each_adjustment_with_the_opposite_one_is_left_alone_until_the_next_scroll() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let shown = page.add(1, viewport, 100.0, 2000.0);
        let turn = |page: &mut Page, index: u32| {
            page.now += Duration::from_millis(100);
            let top = if index.is_multiple_of(2) { 136.0 } else { 100.0 };
            page.lay_out(|page| page.place(shown, top, 2000.0))
        };
        for index in 0..MOST_QUICK_TURNS {
            assert_eq!(
                turn(&mut page, index),
                if index.is_multiple_of(2) { 186.0 } else { 150.0 }
            );
        }
        for index in MOST_QUICK_TURNS..MOST_QUICK_TURNS + 6 {
            assert_eq!(turn(&mut page, index), 150.0);
        }
        // The next scroll starts over.
        page.scroll_to(160.0);
        assert_eq!(turn(&mut page, MOST_QUICK_TURNS + 6), 196.0);

        // Turns that take their time, as those of a user who scrolls back and forth do, are fine.
        for index in 1..40 {
            page.now += QUICK_TURN;
            assert_eq!(
                turn(&mut page, index),
                if index.is_multiple_of(2) { 196.0 } else { 160.0 }
            );
        }
    }

    #[test]
    fn a_scroll_in_the_layout_before_moves_along_with_the_adjustment_made_since() {
        let mut position = ViewportScrollPosition::default();
        assert!(position.scroll_to(down_to(150.0), 0.0));
        assert!(position.take_anchoring_total(100.0));
        assert_eq!(position.offset(), down_to(250.0));

        // The host scrolled the viewport as it was, and hears of the adjustment later.
        assert!(position.scroll_to(down_to(170.5), 0.0));
        assert_eq!(position.offset(), down_to(270.5));
        assert_eq!(position.anchoring_total(), 100.0);
        // It hands back what the adjustment made of that.
        assert!(!position.scroll_to(down_to(270.5), 100.0));
        assert!(!position.take_anchoring_total(100.0));

        // Adjustments that take each other back leave no trace of their rounding.
        let start = position.offset();
        for _ in 0..1000 {
            position.take_anchoring_total(100.0 + 1.0 / 3.0);
            position.take_anchoring_total(100.0);
        }
        assert_eq!(position.offset(), start);
    }

    #[test]
    fn a_scroll_while_a_round_lays_out_ends_up_in_its_layout_for_the_host_and_the_arena() {
        let host = crate::render_state::DocumentHost::for_test();
        let host_tables = host.host_tables();
        let mut page = Page::scrolled_to(0.0);
        let viewport = page.viewport;
        let above = page.add(1, viewport, 0.0, 100.0);
        let shown = page.add(2, viewport, 100.0, 2000.0);
        let total = host_tables.scroll_viewport_to(down_to(150.0));
        page.arena.set_viewport_scroll_offset(down_to(150.0), total);
        page.lay_out(|page| {
            page.place(above, 0.0, 200.0);
            page.place(shown, 200.0, 2000.0);
        });

        // The host scrolls the viewport before it hears of the layout, and stores what it hears.
        let total = host_tables.scroll_viewport_to(down_to(180.0));
        assert_eq!(host_tables.anchor_viewport(100.0), Some(down_to(280.0)));
        let total_after = host_tables.scroll_viewport_to(down_to(280.0));
        assert_eq!((total, total_after), (0.0, 100.0));
        assert_eq!(host_tables.anchor_viewport(100.0), None);
        assert_eq!(host_tables.viewport_anchoring_total(), 100.0);

        // The arena takes these writes in the same order.
        page.arena.set_viewport_scroll_offset(down_to(180.0), total);
        assert_eq!(page.scroll_offset(), 280.0);
        page.lay_out(|_| {});
        page.arena.set_viewport_scroll_offset(down_to(280.0), total_after);
        assert_eq!(page.scroll_offset(), 280.0);
        assert_eq!(page.anchor(), StyleNodeID::from_raw(2));
    }

    #[test]
    fn a_scroll_selects_the_anchor_anew_and_the_offset_handed_back_does_not() {
        let mut page = Page::scrolled_to(150.0);
        let viewport = page.viewport;
        let above = page.add(1, viewport, 0.0, 100.0);
        let shown = page.add(2, viewport, 100.0, 2000.0);
        page.lay_out(|page| {
            page.place(above, 0.0, 200.0);
            page.place(shown, 200.0, 2000.0);
        });
        page.arena.set_viewport_scroll_offset(down_to(250.0), 100.0);
        assert_eq!(page.anchor(), StyleNodeID::from_raw(2));
        page.arena.set_viewport_scroll_offset(down_to(251.0), 100.0);
        assert_eq!(page.anchor(), None);
        assert_eq!(page.scroll_offset(), 251.0);
    }
}
