/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Frames of pages put together at random, of boxes in boxes that scripts and the compositor move, fade and scroll,
//! that clip what is in them, to rects and paths that scripts change, stick to the viewport and filter what is below
//! them.

use super::*;
use crate::presenting::layers::PAINTS_STRAIGHT_FOR_ANY_TILE;
use libcompositing_rust::display_list::layers::{LayerIndex, NodeNamesFromIndices};

/// Numbers that look random and are the same in every run for a seed.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mix = self.0;
        mix = (mix ^ (mix >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mix = (mix ^ (mix >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mix ^ (mix >> 31)
    }

    fn below(&mut self, end: i32) -> i32 {
        (self.next() % end.max(1) as u64) as i32
    }

    fn one_in(&mut self, count: i32) -> bool {
        self.below(count) == 0
    }

    /// A multiple of the unit of the places on a page from `from` to `to`.
    fn place(&mut self, from: i32, to: i32) -> i32 {
        from + self.below((to - from) / UNIT + 1) * UNIT
    }
}

// What is in boxes that shrink it, to `SMALLEST_SCALE` at most, is on whole pixels where its places and how far it moves
// are multiples of this. A raster of a box that is shown between pixels differs from the page a little.
const UNIT: i32 = 4;
const SMALLEST_SCALE: f32 = 0.25;

const VIEWPORT: IntSize = IntSize {
    width: 240,
    height: 360,
};
const PAGE_HEIGHT: i32 = 1440;

struct MovedBox {
    context: ContextRef,
    matrix_at_rest: FloatMatrix4x4,
    offset: FloatPoint,
    step: FloatPoint,
}

struct ChangedClip {
    context: ContextRef,
    path: Option<CornersOfPath>,
    rect_at_first: IntRect,
    /// How far the clip is inside its first rect, and how much more with each frame.
    insets: [i32; 4],
    steps: [i32; 4],
    radius: i32,
    step_of_radius: i32,
}

impl ChangedClip {
    fn go_on(&mut self) {
        let IntRect { width, height, .. } = self.rect_at_first;
        let farthest_insets = [height, width, height, width];
        for ((inset, step), farthest) in self.insets.iter_mut().zip(self.steps).zip(farthest_insets) {
            *inset = (*inset + step).clamp(-10 * UNIT, farthest);
        }
        self.radius = (self.radius + self.step_of_radius).clamp(0, 10 * UNIT);
    }

    fn apply(&self, tree: &mut VisualContextTree) {
        let [top, right, bottom, left] = self.insets.map(|inset| -inset);
        let rect = self.rect_at_first.inflated_edges(top, right, bottom, left);
        let rect = IntRect::new(rect.x, rect.y, rect.width.max(0), rect.height.max(0));
        let radius = self.radius.min(rect.width / 2).min(rect.height / 2);
        match self.path {
            Some(corners) => set_clip_path(tree, self.context, rect.to_float(), radius as f32, corners),
            None => set_clip_rect(tree, self.context, rect, radius),
        }
    }
}

struct RandomPage {
    random: Random,
    page: PageBuilder,
    part: i32,
    has_scaled_boxes: bool,
    moved_boxes: Vec<MovedBox>,
    changed_clips: Vec<ChangedClip>,
    faded_groups: Vec<ContextRef>,
    /// The scrollers in the page with how far each scrolls.
    scrollers: Vec<(ContextRef, i32)>,
    has_frosted_pills: bool,
    /// What is in the page, for whoever looks into a frame that is wrong.
    lines: Vec<String>,
    blurs: Blurs,
    /// How many times a script gave some of the page new colors.
    recolored: i32,
}

/// Which boxes of a random page blur something.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blurs {
    Any,
    /// Only pills, which blur what is below them.
    OfBackdrops,
    None,
}

impl RandomPage {
    fn new(seed: u64) -> Self {
        Self::recolored(seed, Blurs::Any, 0)
    }

    /// The page of the seed once a script gave two in three of its parts new colors, `recolored` times.
    fn recolored(seed: u64, blurs: Blurs, recolored: i32) -> Self {
        let mut random = Random(seed);
        let has_scaled_boxes = random.one_in(3);
        let page = PageBuilder::new(VIEWPORT, PAGE_HEIGHT);
        let document = page.document;
        let mut page = Self {
            random,
            page,
            part: 0,
            has_scaled_boxes,
            moved_boxes: Vec::new(),
            changed_clips: Vec::new(),
            faded_groups: Vec::new(),
            scrollers: Vec::new(),
            has_frosted_pills: false,
            lines: Vec::new(),
            blurs,
            recolored,
        };
        for section in 0..4 {
            let bounds = IntRect::new(
                0,
                section * PAGE_HEIGHT / 4,
                VIEWPORT.width,
                PAGE_HEIGHT / 4 + 20 * UNIT,
            );
            page.add_boxes(document, bounds, 1.0, 4);
        }
        page
    }

    fn rect_drawn_alike_into_tiles_and_frames(&self) -> IntRect {
        // A pill that is drawn in a tile reads what is past the edge of the viewport as well, where one that is drawn
        // into the frame reads what is within the edge mirrored there.
        let edge_left_out = if self.has_frosted_pills { 10 * UNIT } else { 0 };
        IntRect::new(0, 0, VIEWPORT.width, VIEWPORT.height).inflated_edges(
            -edge_left_out,
            -edge_left_out,
            -edge_left_out,
            -edge_left_out,
        )
    }

    fn next_color(&mut self) -> Color {
        self.part += 1;
        let recolored = if self.part % 3 == 0 { 0 } else { self.recolored };
        let color = color_of_part(8000 + self.part + 1000 * recolored);
        if self.random.one_in(4) {
            Color::from_rgba(color.red(), color.green(), color.blue(), 128)
        } else {
            color
        }
    }

    fn rect_near(&mut self, bounds: IntRect) -> IntRect {
        let (width, height) = (
            self.random.place(6 * UNIT, bounds.width.max(6 * UNIT)),
            self.random.place(6 * UNIT, bounds.height.max(6 * UNIT)),
        );
        let past_edge = 5 * UNIT;
        let mut rect = IntRect::new(
            self.random
                .place(bounds.x - past_edge, (bounds.right() - width).max(bounds.x) + past_edge),
            self.random.place(
                bounds.y - past_edge,
                (bounds.bottom() - height).max(bounds.y) + past_edge,
            ),
            width,
            height,
        );
        if self.random.one_in(4) {
            // Right beside the bounds, as far as a blur of what is in them reads.
            let gap = self.random.place(0, UNIT);
            match self.random.below(4) {
                0 => rect.x = bounds.x - width - gap,
                1 => rect.x = bounds.right() + gap,
                2 => rect.y = bounds.y - height - gap,
                _ => rect.y = bounds.bottom() + gap,
            }
        }
        rect
    }

    fn clipped(&mut self, parent: ContextRef, rect: IntRect) -> ContextRef {
        let radius = if self.random.one_in(2) { 0 } else { 3 * UNIT };
        let path = match self.random.below(4) {
            0 => Some(CornersOfPath::Rounded),
            1 => Some(CornersOfPath::CutOff),
            _ => None,
        };
        let context = match path {
            Some(corners) => self
                .page
                .clipped_to_path(parent, rect.to_float(), radius as f32, corners),
            None => self.page.clipped(parent, rect, radius),
        };
        if self.random.one_in(2) {
            self.lines.push(format!("c{} is changed", context.clip.0));
            self.changed_clips.push(ChangedClip {
                context,
                path,
                rect_at_first: rect,
                insets: [0; 4],
                steps: [0; 4],
                radius,
                step_of_radius: 0,
            });
        }
        context
    }

    fn note(&mut self, what: &str, bounds: IntRect, context: ContextRef) {
        let IntRect { x, y, width, height } = bounds;
        self.lines.push(format!(
            "{what} at {x},{y} {width}x{height} in s{} c{} e{}",
            context.spatial.0, context.clip.0 as i32, context.effect.0 as i32
        ));
    }

    fn fill(&mut self, rect: IntRect, context: ContextRef) {
        let color = self.next_color();
        self.note(&format!("{color:?}"), rect, context);
        if self.random.one_in(4) {
            self.page.fill_rounded(rect, 2 * UNIT, color, context);
        } else {
            self.page.fill(rect, color, context);
        }
    }

    /// Adds what is in a box, which the page shows `scale` times as large as it is, and in which others can be up to
    /// `depth` deep.
    fn add_boxes(&mut self, parent: ContextRef, bounds: IntRect, scale: f32, depth: u32) {
        for _ in 0..1 + self.random.below(3) {
            let rect = self.rect_near(bounds);
            let kind = if depth == 0 { 0 } else { self.random.below(17) };
            let kind = match (kind, self.blurs) {
                (13 | 15, Blurs::OfBackdrops) | (11 | 13 | 15, Blurs::None) => 0,
                _ => kind,
            };
            let mut scale_inside = scale;
            let inside = match kind {
                0..=2 => {
                    self.fill(rect, parent);
                    continue;
                }
                3..=6 => {
                    let scale_of_box = self.scale_of_moved_box(scale);
                    scale_inside *= scale_of_box;
                    self.moved_box(parent, rect, scale_of_box)
                }
                7 => {
                    let animated = self.page.box_to_move_without_a_word(parent, rect);
                    let step_count = 5 + self.random.below(10);
                    let step = self.random.place(UNIT, 4 * UNIT);
                    self.page
                        .animate_down_in_steps(animated, (step * step_count) as f32, step_count);
                    animated
                }
                8 | 9 => self.clipped(parent, rect),
                10 => {
                    let group = self.page.group(parent, 0.5);
                    match self.random.below(3) {
                        0 => self.page.animate_opacity(group),
                        1 => self.faded_groups.push(group),
                        _ => {}
                    }
                    group
                }
                11 => {
                    let height = rect.height.min(10 * UNIT);
                    let rect = IntRect::new(rect.x, rect.y, rect.width.max(3 * height), height);
                    let pill = self.page.frosted_pill(parent, rect, 3.0);
                    self.note("frosted pill", rect, pill);
                    self.has_frosted_pills = true;
                    continue;
                }
                12 => self.page.multiplied(parent),
                13 => self.page.blurred(parent, 1.5),
                15 => {
                    let clipped = self.clipped(parent, rect);
                    self.page.blurred(clipped, 1.5)
                }
                14 => {
                    let container = bounds.inflated_edges(0, 0, 40 * UNIT, 0);
                    let inset = UNIT as f32;
                    if self.random.one_in(2) {
                        self.page.stuck_to_top(parent, rect, inset, container)
                    } else {
                        self.page.stuck_to_bottom(parent, rect, inset, container)
                    }
                }
                _ => {
                    let largest_offset = 40 * UNIT;
                    let clipped = self.page.clipped(parent, rect, 0);
                    let scroller = self.page.scroller(
                        clipped,
                        rect,
                        FloatPoint {
                            x: 0.0,
                            y: largest_offset as f32,
                        },
                    );
                    self.scrollers.push((scroller, largest_offset));
                    let content = rect.inflated_edges(0, 0, largest_offset, 0);
                    self.fill(content, scroller);
                    self.add_boxes(scroller, content, scale, depth - 1);
                    continue;
                }
            };
            self.note(&format!("box of kind {kind}"), rect, inside);
            // A clip or a group can hold nothing but others.
            if !self.random.one_in(4) {
                self.fill(rect, inside);
            }
            self.add_boxes(inside, rect, scale_inside, depth - 1);
        }
    }

    fn scale_of_moved_box(&mut self, scale_around: f32) -> f32 {
        if !self.has_scaled_boxes || self.random.one_in(2) {
            1.0
        } else if self.random.one_in(2) && scale_around > SMALLEST_SCALE {
            0.5
        } else {
            2.0
        }
    }

    fn moved_box(&mut self, parent: ContextRef, bounds: IntRect, scale: f32) -> ContextRef {
        let context = if self.random.one_in(3) {
            self.page.box_to_move(parent, bounds)
        } else {
            self.page.box_to_move_without_a_word(parent, bounds)
        };
        let corner = bounds.to_float();
        let matrix_at_rest = translation_matrix(corner.x - scale * corner.x, corner.y - scale * corner.y, 0.0)
            .multiplied(scale_matrix(scale, scale, 1.0));
        set_matrix(&mut self.page.tree, context, matrix_at_rest);
        self.moved_boxes.push(MovedBox {
            context,
            matrix_at_rest,
            offset: FloatPoint::default(),
            step: FloatPoint::default(),
        });
        context
    }
}

/// How the page and its boxes go on from one frame to the next.
struct RandomScript {
    random: Random,
    document: SpatialNodeIndex,
    moved_boxes: Vec<MovedBox>,
    changed_clips: Vec<ChangedClip>,
    faded_groups: Vec<ContextRef>,
    scrollers: Vec<(ContextRef, i32)>,
    unit_of_scrolling: i32,
    scroll_offset: i32,
    scroll_step: i32,
}

/// Something that the script of a random page changes.
#[derive(Clone, Copy, Debug)]
enum ChangedThing {
    PlaceOfBox(usize),
    InsetsOfClip(usize),
    CornersOfClip(usize),
    OpacityOfGroup(usize),
}

impl RandomScript {
    fn run_step(&mut self, presented: &mut PresentedPage) {
        let random = &mut self.random;
        if random.one_in(8) {
            self.scroll_step = (random.below(31) - 15) * self.unit_of_scrolling;
        }
        self.scroll_offset = (self.scroll_offset + self.scroll_step).clamp(0, PAGE_HEIGHT - VIEWPORT.height);
        presented.scroll_to(self.document, self.scroll_offset);
        for &(scroller, largest_offset) in &self.scrollers {
            if random.one_in(4) {
                presented.scroll_to(scroller.spatial, random.place(0, largest_offset));
            }
        }
        for moved_box in &mut self.moved_boxes {
            if random.one_in(8) {
                moved_box.step = match random.below(4) {
                    0 => FloatPoint::default(),
                    1 => FloatPoint {
                        x: (random.place(-10 * UNIT, 10 * UNIT)) as f32,
                        y: 0.0,
                    },
                    _ => FloatPoint {
                        x: 0.0,
                        y: (random.place(-10 * UNIT, 10 * UNIT)) as f32,
                    },
                };
            }
        }
        for changed_clip in &mut self.changed_clips {
            if random.one_in(8) {
                let changes = random.below(4) != 0;
                for step in &mut changed_clip.steps {
                    let moves = changes && random.one_in(2);
                    *step = if moves { random.place(-6 * UNIT, 6 * UNIT) } else { 0 };
                }
                let rounds = random.one_in(4);
                changed_clip.step_of_radius = if rounds { random.place(-UNIT, UNIT) } else { 0 };
            }
        }
        let opacities: Vec<(ContextRef, f32)> = self
            .faded_groups
            .iter()
            .filter_map(|&group| {
                let opacity = random.below(9) as f32 / 8.0;
                random.one_in(2).then_some((group, opacity))
            })
            .collect();
        self.go_on(presented, &opacities);
    }

    /// Has the page change a frame further, with its groups of `opacities` faded to them.
    fn go_on(&mut self, presented: &mut PresentedPage, opacities: &[(ContextRef, f32)]) {
        for moved_box in &mut self.moved_boxes {
            let farthest = (100 * UNIT) as f32;
            moved_box.offset.x = (moved_box.offset.x + moved_box.step.x).clamp(-farthest, farthest);
            moved_box.offset.y = (moved_box.offset.y + moved_box.step.y).clamp(-farthest, farthest);
        }
        for changed_clip in &mut self.changed_clips {
            changed_clip.go_on();
        }
        let (moved_boxes, changed_clips) = (&self.moved_boxes, &self.changed_clips);
        presented.change_tree(|tree| {
            for changed_clip in changed_clips {
                changed_clip.apply(tree);
            }
            for moved_box in moved_boxes {
                let moved = translation_matrix(moved_box.offset.x, moved_box.offset.y, 0.0);
                set_matrix(tree, moved_box.context, moved.multiplied(moved_box.matrix_at_rest));
            }
            for &(group, opacity) in opacities {
                set_opacity(tree, group, opacity);
            }
        });
    }

    /// Picks something that the page changes, if it changes anything.
    fn something_to_change(&mut self) -> Option<ChangedThing> {
        let clips = 0..self.changed_clips.len();
        let things: Vec<ChangedThing> = (0..self.moved_boxes.len())
            .map(ChangedThing::PlaceOfBox)
            .chain(clips.clone().map(ChangedThing::InsetsOfClip))
            .chain(clips.map(ChangedThing::CornersOfClip))
            .chain((0..self.faded_groups.len()).map(ChangedThing::OpacityOfGroup))
            .collect();
        (!things.is_empty()).then(|| things[self.random.below(things.len() as i32) as usize])
    }

    /// Has the page change nothing but `thing`, which a frame then repaints nothing else for.
    fn change_alone(&mut self, presented: &mut PresentedPage, thing: ChangedThing) {
        self.rest();
        let random = &mut self.random;
        let mut opacities = Vec::new();
        match thing {
            ChangedThing::PlaceOfBox(index) => {
                self.moved_boxes[index].step = FloatPoint {
                    x: random.place(-4 * UNIT, 4 * UNIT) as f32,
                    y: random.place(-4 * UNIT, 4 * UNIT) as f32,
                };
            }
            ChangedThing::InsetsOfClip(index) => {
                self.changed_clips[index].steps = std::array::from_fn(|_| random.place(-2 * UNIT, 2 * UNIT));
            }
            ChangedThing::CornersOfClip(index) => {
                self.changed_clips[index].step_of_radius = random.place(-2 * UNIT, 2 * UNIT);
            }
            ChangedThing::OpacityOfGroup(index) => {
                opacities.push((self.faded_groups[index], random.below(9) as f32 / 8.0));
            }
        }
        self.go_on(presented, &opacities);
    }

    fn rest(&mut self) {
        self.scroll_step = 0;
        for moved_box in &mut self.moved_boxes {
            moved_box.step = FloatPoint::default();
        }
        for changed_clip in &mut self.changed_clips {
            changed_clip.steps = [0; 4];
            changed_clip.step_of_radius = 0;
        }
    }
}

/// Whether a stack had a space of a moved box in one of another, and one that a layer was in inside a clip.
struct SpacesOfRandomPage {
    moved_box_in_moved_box: bool,
    layer_inside_changed_clip: bool,
}

fn assert_frames_of_random_page_show_its_list(seed: u64) -> SpacesOfRandomPage {
    const FRAMES_UNTIL_AT_REST: i32 = 64;
    let mut random_page = RandomPage::new(seed);
    let script_seed = random_page.random.next();
    let document = random_page.page.document.spatial;
    let unit_of_scrolling = if random_page.has_scaled_boxes { UNIT } else { 1 };
    let lines = std::mem::take(&mut random_page.lines);
    let rect_compared = random_page.rect_drawn_alike_into_tiles_and_frames();
    let page = random_page.page.finish();
    let mut script = RandomScript {
        random: Random(script_seed),
        document,
        moved_boxes: random_page.moved_boxes,
        changed_clips: random_page.changed_clips,
        faded_groups: random_page.faded_groups,
        scrollers: random_page.scrollers,
        unit_of_scrolling,
        scroll_offset: 0,
        scroll_step: 5 * UNIT,
    };
    let mut presented = PresentedPage::new(&page, LayersOverlay::Off);
    let mut spaces = SpacesOfRandomPage {
        moved_box_in_moved_box: false,
        layer_inside_changed_clip: false,
    };
    let mut check = |presented: &mut PresentedPage, frame: &str| {
        let differing = presented.difference_of_latest_frame_from_page_within(rect_compared);
        let stack = presented.stack_of_latest_plan.as_ref();
        assert!(
            differing.is_empty(),
            "frame {frame} of the page of seed {seed} differs from its list within {differing:?}:\n{}\n{}",
            lines.join("\n"),
            stack.map_or_else(String::new, |stack| lines_of_stack(stack).join("\n")),
        );
        spaces.moved_box_in_moved_box |= stack.is_some_and(|stack| holds_moved_box_in_moved_box(stack));
        spaces.layer_inside_changed_clip |= stack.is_some_and(|stack| holds_layer_inside_changed_clip(stack));
    };
    for frame in 0..30 {
        script.run_step(&mut presented);
        presented.present();
        check(&mut presented, &frame.to_string());
    }
    script.rest();
    for _ in 0..FRAMES_UNTIL_AT_REST {
        presented.present();
    }
    check(&mut presented, "at rest");
    for frame in 0..10 {
        script.run_step(&mut presented);
        presented.present();
        check(&mut presented, &format!("{frame} after the rest"));
    }
    for _ in 0..4 {
        let Some(thing) = script.something_to_change() else {
            break;
        };
        for frame in 0..4 {
            script.change_alone(&mut presented, thing);
            presented.present();
            check(&mut presented, &format!("{frame} that changes {thing:?} alone"));
        }
    }
    spaces
}

/// Has a script of the page of the seed give much of it new colors in most frames, next to all that a random script
/// changes, and answers how many of the frames were painted straight from the list somewhere.
fn assert_frames_of_random_page_that_changes_its_colors_show_its_list(seed: u64) -> usize {
    let blurs = match seed % 4 {
        0 => Blurs::Any,
        1 => Blurs::OfBackdrops,
        _ => Blurs::None,
    };
    let mut random_page = RandomPage::recolored(seed, blurs, 0);
    let mut random = Random(random_page.random.next());
    // What is drawn into the frame and what is drawn into a tile differ a little where a box is scaled down.
    if random_page.has_scaled_boxes {
        return 0;
    }
    let rect_compared = random_page.rect_drawn_alike_into_tiles_and_frames();
    let document = random_page.page.document.spatial;
    let lines = std::mem::take(&mut random_page.lines);
    let mut script = RandomScript {
        random: Random(random.next()),
        document,
        moved_boxes: random_page.moved_boxes,
        changed_clips: random_page.changed_clips,
        faded_groups: random_page.faded_groups,
        scrollers: random_page.scrollers,
        unit_of_scrolling: 1,
        scroll_offset: 0,
        scroll_step: 0,
    };
    PAINTS_STRAIGHT_FOR_ANY_TILE.set(true);
    let mut presented = PresentedPage::new(&random_page.page.finish(), LayersOverlay::Off);
    let mut frames_painted_straight = 0;
    let (mut recolored, mut changes_colors, mut moves) = (0, true, false);
    for frame in 0..80 {
        if random.one_in(10) {
            changes_colors = !changes_colors;
        }
        if random.one_in(6) {
            moves = !moves;
            script.rest();
        }
        if moves {
            script.run_step(&mut presented);
        }
        if changes_colors && !random.one_in(4) {
            recolored += 1;
            presented.publish_list_of(RandomPage::recolored(seed, blurs, recolored).page);
        }
        for _ in 0..if random.one_in(12) { 15 } else { 0 } {
            presented.present();
        }
        presented.present_until_page_shows();
        let tiles_painted_straight = presented.presenting.layers.tiles.count_of_tiles_only_in_latest_frame();
        frames_painted_straight += usize::from(tiles_painted_straight != 0);
        let differing = presented.difference_of_latest_frame_from_page_within(rect_compared);
        assert!(
            differing.is_empty(),
            "frame {frame} of the page of seed {seed}, with {tiles_painted_straight} tiles painted straight, differs \
             from its list within {differing:?}:\n{}\n{}",
            lines.join("\n"),
            presented
                .stack_of_latest_plan
                .as_ref()
                .map_or_else(String::new, |stack| lines_of_stack(stack).join("\n")),
        );
    }
    frames_painted_straight
}

fn holds_moved_box_in_moved_box(stack: &LayerStack) -> bool {
    let is_of_moved_box = |space: usize| {
        matches!(
            stack.spaces[space].anchor_kind,
            RasterSpaceAnchorKind::AnimatedTransform { .. }
        )
    };
    stack
        .spaces
        .iter()
        .enumerate()
        .any(|(index, space)| is_of_moved_box(index) && is_of_moved_box(space.parent_index.0))
}

fn holds_layer_inside_changed_clip(stack: &LayerStack) -> bool {
    stack.layers().any(|layer| {
        matches!(
            stack.spaces[layer.placement.raster_space_index.0].anchor_kind,
            RasterSpaceAnchorKind::InsideClip { .. }
        )
    })
}

fn lines_of_stack(stack: &LayerStack) -> Vec<String> {
    (0..stack.layers().len())
        .map(|layer| stack.name_of_layer(LayerIndex(layer), &NodeNamesFromIndices))
        .collect()
}

#[test]
fn frames_of_random_pages_show_their_lists() {
    let mut pages_with_moved_box_in_moved_box = 0;
    let mut pages_with_layer_inside_changed_clip = 0;
    for seed in 0..8 {
        let spaces = assert_frames_of_random_page_show_its_list(seed);
        pages_with_moved_box_in_moved_box += i32::from(spaces.moved_box_in_moved_box);
        pages_with_layer_inside_changed_clip += i32::from(spaces.layer_inside_changed_clip);
    }
    assert!(
        pages_with_moved_box_in_moved_box >= 4 && pages_with_layer_inside_changed_clip >= 4,
        "{pages_with_moved_box_in_moved_box}, {pages_with_layer_inside_changed_clip}"
    );
}

#[test]
fn frames_of_random_pages_that_change_their_colors_show_their_lists() {
    let frames_painted_straight: usize = (0..12)
        .map(assert_frames_of_random_page_that_changes_its_colors_show_its_list)
        .sum();
    assert!(frames_painted_straight >= 40, "{frames_painted_straight}");
}

/// Checks the pages of the seeds from `FIRST_SEED` on, `SEED_COUNT` of them, and tells of all that go wrong.
#[test]
#[ignore = "checks more random pages than each run of the tests does"]
fn check_many_random_pages() {
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let (first_seed, seed_count) = (number("FIRST_SEED", 1000), number("SEED_COUNT", 200));
    let mut failed_seeds = Vec::new();
    let (mut pages_with_moved_box_in_moved_box, mut pages_with_layer_inside_changed_clip) = (0, 0);
    for seed in first_seed..first_seed + seed_count {
        match std::panic::catch_unwind(|| assert_frames_of_random_page_show_its_list(seed)) {
            Ok(spaces) => {
                pages_with_moved_box_in_moved_box += u64::from(spaces.moved_box_in_moved_box);
                pages_with_layer_inside_changed_clip += u64::from(spaces.layer_inside_changed_clip);
            }
            Err(_) => failed_seeds.push(seed),
        }
    }
    let mut frames_painted_straight = 0;
    for seed in first_seed..first_seed + seed_count {
        match std::panic::catch_unwind(|| assert_frames_of_random_page_that_changes_its_colors_show_its_list(seed)) {
            Ok(frame_count) => frames_painted_straight += frame_count,
            Err(_) => failed_seeds.push(seed),
        }
    }
    println!("{frames_painted_straight} frames of pages that changed their colors were painted straight");
    println!(
        "of {seed_count} pages, {pages_with_moved_box_in_moved_box} had a moved box in a moved box and \
         {pages_with_layer_inside_changed_clip} a layer inside a changed clip"
    );
    assert!(
        failed_seeds.is_empty(),
        "{} failed: {failed_seeds:?}",
        failed_seeds.len()
    );
}
