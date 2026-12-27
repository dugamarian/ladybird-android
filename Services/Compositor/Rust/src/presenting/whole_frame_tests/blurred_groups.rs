/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Frames of groups that a blur spreads past the clips inside them and into the viewport from past its edge, and that
//! the clips around them cut only once they are blurred.

use super::*;

// The blur of the software raster host spreads it by 5 pixels.
const BLUR: f32 = 1.5;
const REACH_OF_BLUR: i32 = 5;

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

// A clip above another shares nothing with it, and still shows what the blur spreads from there.
#[test]
fn a_clip_around_a_blurred_group_shows_what_the_blur_spreads_from_a_clip_beside_it() {
    let mut page = PageBuilder::new(SMALL_VIEWPORT, 1500);
    let document = page.document;
    let clip_around = IntRect::new(40, 100, 200, 100);
    let clipped = page.clipped(document, clip_around, 0);
    let blurred = page.blurred(clipped, BLUR);
    page.fill(IntRect::new(40, 100, 200, 50), color_of_part(1), blurred);
    let clip_inside = IntRect::new(60, clip_around.bottom() + 2, 160, 100);
    let clipped_inside = page.clipped(blurred, clip_inside, 0);
    add_held_box(&mut page, clip_inside, 2, clipped_inside);
    assert_frames_show_page_scrolled_by_single_pixels(page, 10, "a clip below another");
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
