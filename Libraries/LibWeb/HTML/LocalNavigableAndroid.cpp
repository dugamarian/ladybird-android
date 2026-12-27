/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCompositing/RustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/HitTestQuery.h>
#include <LibWeb/Painting/HitTestResult.h>
#include <LibWeb/Painting/Scrolling.h>

namespace Web::HTML {

void LocalNavigable::report_whether_scrolled_to_top(bool even_if_unchanged)
{
    if (!is_top_level_traversable())
        return;
    bool scrolled_to_top = m_viewport_scroll_offset.y() < 1;
    if (!even_if_unchanged && scrolled_to_top == m_reported_scrolled_to_top)
        return;
    m_reported_scrolled_to_top = scrolled_to_top;
    page().client().page_did_change_scrolled_to_top(scrolled_to_top);
}

void LocalNavigable::note_viewport_gesture(CSSPixelPoint previous_offset)
{
    if (!is_top_level_traversable())
        return;
    auto distance = m_address_bar_scroll_distance + (m_viewport_scroll_offset.y() - previous_offset.y());
    m_address_bar_scroll_distance = m_reported_address_bar_visibility.value_or(true) ? max(CSSPixels {}, distance) : min(CSSPixels {}, distance);
}

enum class BarEdge {
    Top,
    Bottom,
};

// Allow a small gap above the bottom of the viewport, e.g. around a floating checkout panel.
static constexpr CSSPixels bottom_bar_inset = 16;

// Measure the painted position, including transforms.
static CSSPixelRect viewport_rect(Layout::NodeWithStyle const& box)
{
    if (!box.is_box() || !Painting::has_committed_box(box))
        return {};
    return Painting::rect_to_viewport(box, Painting::absolute_border_box_rect(box), Layout::RustFFI::ViewportSpace::VisualViewport);
}

// A bottom panel can be much taller than a header, but a floating chat button or a full-screen
// background should count as neither.
static bool spans_edge(CSSPixelRect const& rect, CSSPixelSize viewport, BarEdge edge, CSSPixels top_limit)
{
    CSSPixels margin = viewport.width() / (edge == BarEdge::Top ? 10 : 5);
    if (rect.left() > margin || rect.right() < viewport.width() - margin)
        return false;
    if (edge == BarEdge::Bottom)
        return rect.bottom() >= viewport.height() - bottom_bar_inset && rect.top() >= viewport.height() / 4 && rect.height() >= 12;
    // A tall sticky masthead can slide all but its navigation row above the viewport.
    auto visible_height = rect.bottom() - max(rect.top(), CSSPixels {});
    return rect.top() <= top_limit && visible_height >= 12
        && visible_height <= 160 && visible_height <= viewport.height() / 2;
}

// A reading progress track must span the whole screen. Don't mistake the last few pixels of a
// sliding menu, a hairline or a partially filled indicator without a track for a pinned bar.
static bool is_progress_track(CSSPixelRect const& rect, CSSPixelSize viewport)
{
    return rect.left() <= 1 && rect.right() >= viewport.width() - 1
        && rect.top() >= -1 && rect.top() <= 1 && rect.height() >= 2 && rect.height() < 12 && rect.bottom() >= 2;
}

static bool is_pinned_to_viewport(Layout::NodeWithStyle const& box, BarEdge edge)
{
    if (box.is_fixed_position()) {
        auto const* container = box.containing_block();
        return container && container->is_viewport();
    }
    if (!box.is_sticky_position())
        return false;
    auto const& inset = box.style_group<CSS::ComputedValues::SurroundValues>().inset;
    return edge == BarEdge::Top ? !inset.top.is_auto : !inset.bottom.is_auto;
}

struct PinnedBar {
    Layout::NodeWithStyle const* box { nullptr };
    CSSPixels track_bottom {};
};

// The box that paints the row and the box that pins it need not be the same. In particular,
// a transparent fixed shell can fill the screen or collapse to zero height. Neither its size nor
// which of its controls accepts input tells us how much of the top edge the toolbar covers.
static PinnedBar top_bar_at(Layout::BegunRead const& read, DOM::Document& document, Painting::HitTestQuery const& query, CSSPixelSize viewport, CSSPixelPoint point)
{
    for (auto slot : query.box_backgrounds_at_point(read, point)) {
        auto const* box = as_if<Layout::NodeWithStyle>(Painting::layout_node_for_committed_slot(read, document.layout_node_arena(), slot));
        if (!box || !box->is_box() || box->opacity() == 0)
            continue;
        bool pinned = is_pinned_to_viewport(*box, BarEdge::Top);
        auto color = box->background_color();
        if (!pinned && !color.alpha())
            continue;

        auto rect = viewport_rect(*box);
        bool track = pinned && color.alpha() && is_progress_track(rect, viewport);
        bool row = spans_edge(rect, viewport, BarEdge::Top, point.y());
        // A button or the moving fill of a progress track must not hide the row it belongs to.
        bool covers_top = color.alpha() == 255 && rect.bottom() >= 12 && rect.left() <= 1 && rect.right() >= viewport.width() - 1;
        if (!track && !row && !covers_top)
            continue;

        bool visible = true;
        bool scrolls_inside_wrapper = false;
        for (auto const* node = box->parent_ptr(); node && !node->is_viewport(); node = node->parent_ptr()) {
            auto const* ancestor = as_if<Layout::NodeWithStyle>(node);
            if (!ancestor)
                continue;
            if (ancestor->opacity() == 0) {
                visible = false;
                break;
            }
            if (pinned || !row || scrolls_inside_wrapper)
                continue;
            // A normal article row in a fixed scrolling pane still moves with the article.
            if (ancestor->is_box() && ancestor->is_scroll_container() && Painting::has_committed_box(*ancestor)
                && Painting::wheel_scrollable_axes(*ancestor).vertical)
                scrolls_inside_wrapper = true;
            else if (is_pinned_to_viewport(*ancestor, BarEdge::Top))
                pinned = true;
        }
        if (!visible)
            continue;
        if (track)
            return { box, rect.bottom() };
        if (pinned && row)
            return { box, {} };
        // Don't pick up a pinned row behind an opaque sheet or ordinary page content.
        if (covers_top)
            break;
    }
    return {};
}

static Color top_bar_color(Layout::BegunRead const& read, DOM::Document& document, Painting::HitTestQuery const& query, CSSPixelSize viewport)
{
    auto bar_at = [&](CSSPixels x, CSSPixels y) {
        return top_bar_at(read, document, query, viewport, { x, y });
    };

    auto bar = bar_at(viewport.width() / 2, 1);
    // A floating control can cover the center, or a separator can sit above the toolbar.
    // Probe inside the row, away from the center, before letting the article show behind the clock.
    if (!bar.box)
        bar = bar_at(viewport.width() / 4, 8);
    if (!bar.box)
        return Color::Transparent;

    // Some articles pin a poll or navigation panel immediately below the reading progress track.
    // Its own background stays constant as the fill moves.
    if (bar.track_bottom > 0) {
        if (auto panel = bar_at(viewport.width() / 2, bar.track_bottom + 1); panel.box)
            bar = panel;
    }

    auto color = bar.box->background_color();
    return color.alpha() == 255 ? color : document.canvas_background_color(read).blend(color);
}

static bool has_bottom_bar(Layout::BegunRead const& read, Painting::HitTestQuery const& query, CSSPixelSize viewport)
{
    // A thin footer at the edge and one with a gap below it may not cover the same point.
    for (int distance : { 8, 20 }) {
        auto hit = query.hit_test(read, { viewport.width() / 2, viewport.height() - distance });
        if (!hit.has_value())
            continue;
        bool pinned = false;
        for (auto const* node = hit->layout_node(read); node && !node->is_viewport(); node = node->parent_ptr()) {
            auto const* box = as_if<Layout::NodeWithStyle>(node);
            if (!box)
                continue;
            if (box->opacity() == 0) {
                pinned = false;
                break;
            }
            if (!pinned && is_pinned_to_viewport(*box, BarEdge::Bottom))
                pinned = spans_edge(viewport_rect(*box), viewport, BarEdge::Bottom, 0);
        }
        if (pinned)
            return true;
    }
    return false;
}

void LocalNavigable::report_viewport_bars(Layout::BegunRead const& read, DOM::Document& document, PaintConfig const& config)
{
    auto viewport = viewport_size();
    auto query = document.prepare_hit_test_query(read);
    auto color = query.has_value() && !viewport.is_empty() ? top_bar_color(read, document, *query, viewport) : Color::Transparent;
    if (color.alpha() && config.force_dark_enabled)
        color = Color::from_bgra(Compositing::RustFFI::ladybird_web_force_dark_background_color(color.value(), config.force_dark_background_threshold));
    if (m_reported_top_bar_color != color) {
        m_reported_top_bar_color = color;
        page().client().page_did_change_top_bar_color(color);
    }

    // Wait for a deliberate downward scroll, but make the address easy to recover in the other direction.
    // While hidden, check again on each commit: a page can pin a panel or stop scrolling without a gesture.
    // Report the first frame of a new document even after a process swap. A cancelled load keeps
    // the old document and its scroll state.
    bool was_visible = m_reported_address_bar_visibility.value_or(true);
    bool show = !m_reported_address_bar_visibility.has_value() || m_viewport_scroll_offset.y() < 1 || m_address_bar_scroll_distance <= -8;
    if (!show && was_visible && m_address_bar_scroll_distance < 36)
        return;
    if (!show) {
        if (document.layout_is_known_stale())
            return;
        auto const* root = document.layout_node(read);
        show = !query.has_value() || viewport.is_empty() || !root || !Painting::has_committed_box(*root)
            || !Painting::wheel_scrollable_axes(*root).vertical
            // A page that would fit with the toolbar gone must not oscillate between the two sizes.
            || (was_visible && Painting::maximum_scroll_offset(*root).y() <= 60)
            || has_bottom_bar(read, *query, viewport);
    }
    if (show || was_visible)
        m_address_bar_scroll_distance = 0;
    if (m_reported_address_bar_visibility == show)
        return;
    m_reported_address_bar_visibility = show;
    page().client().page_did_change_address_bar_visibility(show);
}

void LocalNavigable::will_hand_off_navigation_to_external_software(Utf16String const& navigation_id)
{
    m_navigations_handed_off_to_external_software.set(navigation_id);
}

// INTEROP: Step 25.3 of navigate aborts the active document, but not for a URL with a scheme that isn't a fetch scheme,
//          which is handed off to external software and never replaces the document. Aborting it would stop its loading
//          for nothing: a page that tries to open its app while it loads (e.g. Instagram navigating to instagram://)
//          would lose its scripts and preloads, and never finish loading. Chromium and Gecko hand such a URL off without
//          stopping the document's loading.
bool LocalNavigable::take_navigation_handed_off_to_external_software(Utf16String const& navigation_id)
{
    return m_navigations_handed_off_to_external_software.remove(navigation_id);
}

}
