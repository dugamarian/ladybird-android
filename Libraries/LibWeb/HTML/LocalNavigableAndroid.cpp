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

// The hit may be on a label or button inside the bar. Walking just its ancestors also works for bars made
// of divs and avoids searching the whole page on every scroll.
static PinnedBar pinned_bar(Layout::Node const* target, CSSPixelSize viewport, BarEdge edge, CSSPixels top_limit = 1)
{
    PinnedBar bar;
    for (auto const* node = target; node && !node->is_viewport(); node = node->parent_ptr()) {
        auto const* box = as_if<Layout::NodeWithStyle>(node);
        if (!box)
            continue;
        if (box->opacity() == 0)
            return {};
        if (bar.box || !is_pinned_to_viewport(*box, edge))
            continue;
        auto rect = viewport_rect(*box);
        if (spans_edge(rect, viewport, edge, top_limit)) {
            bar.box = box;
            if (edge == BarEdge::Bottom || box->background_color().alpha())
                continue;
        } else if (edge == BarEdge::Bottom || rect.height() >= 12) {
            continue;
        } else if (is_progress_track(rect, viewport) && box->background_color().alpha()) {
            bar = { box, rect.bottom() };
            continue;
        }

        // A transparent wrapper can even have zero height when its toolbar is absolutely positioned.
        // Use the painted row on the hit path, still requiring it to span the top of the viewport.
        for (auto const* child = target; child && child != box; child = child->parent_ptr()) {
            auto const* row = as_if<Layout::NodeWithStyle>(child);
            if (row && row->background_color().alpha() && spans_edge(viewport_rect(*row), viewport, edge, top_limit)) {
                bar.box = row;
                break;
            }
        }
    }
    return bar;
}

static Color top_bar_color(Layout::BegunRead const& read, DOM::Document& document, Painting::HitTestQuery const& query, CSSPixelSize viewport)
{
    auto bar_at = [&](CSSPixels x, CSSPixels y) {
        auto hit = query.hit_test(read, { x, y });
        return pinned_bar(hit.has_value() ? hit->layout_node(read) : nullptr, viewport, BarEdge::Top, y);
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
        if (hit.has_value() && pinned_bar(hit->layout_node(read), viewport, BarEdge::Bottom).box)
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
