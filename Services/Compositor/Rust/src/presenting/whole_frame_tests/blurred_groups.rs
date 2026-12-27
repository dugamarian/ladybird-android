/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Frames of groups that a blur spreads past the clips inside them and into the viewport from past its edge, and that
//! the clips around them cut only once they are blurred.

use super::*;
use libcompositing_rust::display_list::commands::EffectNodeIndex;

// The blur of the software raster host spreads it by 5 pixels.
const BLUR: f32 = 1.5;
const REACH_OF_BLUR: i32 = 5;

fn effects_composited_in_latest_frame(presented: &PresentedPage) -> Vec<EffectNodeIndex> {
    let stack = presented.stack_of_latest_plan.as_ref().expect("the frame has a stack");
    stack.groups().map(|group| group.effect).collect()
}

/// The inside of a box that is held at the top of the viewport while the page scrolls, whose raster the frame clips.
fn held_box(page: &mut PageBuilder, rect: IntRect, context: ContextRef) -> ContextRef {
    page.stuck_to_top(context, rect, 5.0, rect.inflated_edges(0, 0, 600, 0))
}

fn add_held_box(page: &mut PageBuilder, rect: IntRect, part: i32, context: ContextRef) {
    let inside = held_box(page, rect, context);
    page.fill(rect, color_of_part(part), inside);
}

fn assert_frames_show_page_scrolled_by_single_pixels(page: PageBuilder, frame_count: i32, when: &str) {
    let document = page.document.spatial;
    let page = page.finish();
    let mut presented = PresentedPage::new(&page, LayersOverlay::Off);
    for offset in 0..frame_count {
        presented.scroll_to(document, offset);
        presented.present();
        presented.assert_latest_frame_shows_page(&format!("{when}, scrolled by {offset}"));
    }
    let composited_effects = effects_composited_in_latest_frame(&presented);
    assert_eq!(composited_effects.len(), page.tree.effect_nodes.len() - 1, "{when}");
}

// The held box is in a raster space of its own, so the frame clips its layer, and it clips the group once more.
#[test]
fn a_frame_clips_a_group_once_and_after_it_blurs_it() {
    let bounds_of_clip = IntRect::new(40, 60, 200, 200);
    for radius_of_clip in [0, 12] {
        for blurs in [true, false] {
            let mut page = PageBuilder::new(SMALL_VIEWPORT, 1500);
            let document = page.document;
            let clipped = page.clipped(document, bounds_of_clip, radius_of_clip);
            let group = if blurs {
                page.blurred(clipped, BLUR)
            } else {
                page.group(clipped, 0.5)
            };
            page.fill(IntRect::new(0, 20, 300, 300), color_of_part(1), group);
            add_held_box(&mut page, IntRect::new(20, 40, 60, 60), 2, group);
            let when = format!("a clip with corners of {radius_of_clip} px, and a group that blurs: {blurs}");
            assert_frames_show_page_scrolled_by_single_pixels(page, 24, &when);
        }
    }
}

#[test]
fn a_frame_shows_what_a_blur_spreads_into_the_viewport_from_a_clip_past_its_edge() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1500);
    let document = page.document;
    let blurred = page.blurred(document, BLUR);
    page.fill(IntRect::new(0, 500, 300, 50), color_of_part(1), blurred);
    let bounds_of_clip = IntRect::new(40, SMALL_VIEWPORT.height + 2 * REACH_OF_BLUR, 200, 100);
    let clipped = page.clipped(blurred, bounds_of_clip, 0);
    add_held_box(&mut page, bounds_of_clip, 2, clipped);
    assert_frames_show_page_scrolled_by_single_pixels(page, 3 * REACH_OF_BLUR, "a clip that comes into view");
}

const CLIP_AROUND_BLUR: IntRect = IntRect::new(40, 100, 200, 100);
const RIGHT_BELOW_CLIP_AROUND_BLUR: IntRect = IntRect::new(60, 202, 160, 100);

fn page_with_group_blurred_in_clip() -> (PageBuilder, ContextRef) {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1500);
    let document = page.document;
    let clipped = page.clipped(document, CLIP_AROUND_BLUR, 0);
    let blurred = page.blurred(clipped, BLUR);
    page.fill(CLIP_AROUND_BLUR, color_of_part(1), blurred);
    (page, blurred)
}

// A clip above another shares nothing with it, and still shows what the blur spreads from there.
#[test]
fn a_clip_around_a_blurred_group_shows_what_the_blur_spreads_from_a_clip_beside_it() {
    let (mut page, blurred) = page_with_group_blurred_in_clip();
    let clipped = page.clipped(blurred, RIGHT_BELOW_CLIP_AROUND_BLUR, 0);
    add_held_box(&mut page, RIGHT_BELOW_CLIP_AROUND_BLUR, 2, clipped);
    assert_frames_show_page_scrolled_by_single_pixels(page, 10, "a clip right below the clip around the blur");
}

#[test]
fn a_blur_reads_what_is_beside_the_clip_around_it_in_paint_order() {
    let (mut page, blurred) = page_with_group_blurred_in_clip();
    let clipped = page.clipped(blurred, RIGHT_BELOW_CLIP_AROUND_BLUR, 0);
    add_held_box(&mut page, RIGHT_BELOW_CLIP_AROUND_BLUR, 2, clipped);
    page.fill(IntRect::new(100, 195, 60, 40), color_of_part(3), blurred);
    assert_frames_show_page_scrolled_by_single_pixels(page, 10, "a box painted over another below the clip");
}

#[test]
fn a_blur_reads_as_much_through_each_clip_inside_it_as_the_clip_shows() {
    let (mut page, blurred) = page_with_group_blurred_in_clip();
    let upper_clip = IntRect::new(60, 150, 160, 52);
    let lower_clip = IntRect::new(60, 150, 160, 80);
    let upper = page.clipped(blurred, upper_clip, 0);
    let held = held_box(&mut page, lower_clip, upper);
    page.fill(IntRect::new(60, 150, 80, 80), color_of_part(2), held);
    let lower = ContextRef {
        clip: page.clipped(blurred, lower_clip, 0).clip,
        ..held
    };
    page.fill(IntRect::new(140, 150, 80, 80), color_of_part(3), lower);
    assert_frames_show_page_scrolled_by_single_pixels(page, 10, "two clips that end below the one around the blur");
}

#[test]
fn a_blur_reads_past_the_clip_around_it_through_a_blur_inside_it() {
    let (mut page, blurred) = page_with_group_blurred_in_clip();
    let clipped = page.clipped(blurred, RIGHT_BELOW_CLIP_AROUND_BLUR, 0);
    let blurred_twice = page.blurred(clipped, BLUR);
    let bounds_of_box = IntRect::new(80, 180, 80, 21);
    let clipped_in_box = page.clipped(blurred_twice, bounds_of_box, 0);
    add_held_box(&mut page, bounds_of_box, 2, clipped_in_box);
    assert_frames_show_page_scrolled_by_single_pixels(page, 10, "a blur right below the clip around another");
}

// The two clips have nothing in common, and the box of the page's own space draws what is read as well as the held box.
#[test]
fn a_blur_reads_a_group_blurred_in_a_clip_beside_the_clip_around_it() {
    let (mut page, blurred) = page_with_group_blurred_in_clip();
    let clipped = page.clipped(blurred, RIGHT_BELOW_CLIP_AROUND_BLUR, 0);
    let blurred_twice = page.blurred(clipped, BLUR);
    page.fill(IntRect::new(60, 202, 80, 60), color_of_part(2), blurred_twice);
    add_held_box(&mut page, IntRect::new(140, 202, 80, 60), 3, blurred_twice);
    assert_frames_show_page_scrolled_by_single_pixels(page, 10, "a blurred group right below the clip");
}

const BOUNDS_OF_PANE: IntRect = IntRect::new(80, 190, 60, 70);

// A pane that the blur reads a part of past the clip around it. The frame composites the pane, as something fades in it.
fn add_frosted_pane(page: &mut PageBuilder, blurred: ContextRef, inside: ContextRef) {
    page.fill(IntRect::new(60, 194, 160, 30), color_of_part(2), blurred);
    let pane = page.frosted(inside, BOUNDS_OF_PANE, 0, BLUR);
    let fading_group = page.group(pane, 1.0);
    page.fill(IntRect::new(100, 240, 20, 10), color_of_part(3), fading_group);
    page.animate_opacity(fading_group);
}

#[test]
fn a_blur_reads_a_frosted_pane_beside_the_clip_around_it() {
    let (mut page, blurred) = page_with_group_blurred_in_clip();
    add_frosted_pane(&mut page, blurred, blurred);
    assert_frames_show_page_scrolled_by_single_pixels(page, 10, "a frosted pane across the lower edge of the clip");
}

// Each frame draws again only what is stale of the one before.
#[test]
fn a_blur_reads_a_frosted_pane_that_moves_beside_the_clip_around_it() {
    let (mut page, blurred) = page_with_group_blurred_in_clip();
    let moved = page.box_to_move(blurred, BOUNDS_OF_PANE);
    add_frosted_pane(&mut page, blurred, moved);
    let page = page.finish();
    let mut presented = PresentedPage::new(&page, LayersOverlay::Off);
    for step in 0..60 {
        presented.move_box(moved, FloatPoint { x: step as f32, y: 0.0 });
        presented.present();
        presented.assert_latest_frame_shows_page(&format!("a pane moved by {step}"));
    }
    assert_eq!(effects_composited_in_latest_frame(&presented).len(), 3);
}

// Each frame draws again only what is stale of the one before.
fn assert_frames_show_page_as_group_fades(mut page: PageBuilder, group: ContextRef) {
    page.animate_opacity(group);
    let page = page.finish();
    let mut presented = PresentedPage::new(&page, LayersOverlay::Off);
    for frame in 0..60 {
        presented.present();
        presented.assert_latest_frame_shows_page(&format!("frame {frame}"));
    }
}

#[test]
fn what_a_blur_spreads_past_a_clip_inside_it_fades_with_the_rest() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1500);
    let document = page.document;
    page.fill(IntRect::new(0, 80, 300, 200), color_of_part(1), document);
    let blurred = page.blurred(document, BLUR);
    let bounds_of_clip = IntRect::new(60, 100, 100, 100);
    let clipped = page.clipped(blurred, bounds_of_clip, 0);
    add_held_box(&mut page, bounds_of_clip, 2, clipped);
    assert_frames_show_page_as_group_fades(page, blurred);
}

#[test]
fn what_fades_in_a_clip_beside_the_clip_around_a_blur_is_drawn_as_far_as_the_blur_spreads_it() {
    let (mut page, blurred) = page_with_group_blurred_in_clip();
    let clipped = page.clipped(blurred, RIGHT_BELOW_CLIP_AROUND_BLUR, 0);
    let held = held_box(&mut page, RIGHT_BELOW_CLIP_AROUND_BLUR, clipped);
    let fading_group = page.group(held, 0.5);
    page.fill(RIGHT_BELOW_CLIP_AROUND_BLUR, color_of_part(2), fading_group);
    assert_frames_show_page_as_group_fades(page, fading_group);
}

#[test]
fn what_fades_in_a_clip_past_the_edge_of_the_viewport_is_drawn_as_far_as_a_blur_spreads_it() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1500);
    let blurred = page.blurred(page.document, BLUR);
    let bounds_of_clip = IntRect::new(60, SMALL_VIEWPORT.height + 1, 100, 100);
    let clipped = page.clipped(blurred, bounds_of_clip, 0);
    let held = held_box(&mut page, bounds_of_clip, clipped);
    let fading_group = page.group(held, 0.5);
    page.fill(bounds_of_clip, color_of_part(2), fading_group);
    assert_frames_show_page_as_group_fades(page, fading_group);
}
