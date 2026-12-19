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

// A page that is scrolled to its top refreshes when pulled down, but a frame or a scrollable box in it that is not at
// its own top scrolls up instead, such as the article that Google News shows in a frame below its own bar. The
// compositor latches the gesture to whatever it scrolls, which is the viewport when the page itself is pulled down.
// NB: A gesture that went into a frame of another process latches a scroller of that frame's document, whose id may
//     happen to match the viewport's here. That pull then refreshes the page, as all of them did before.
static bool scroll_gesture_went_elsewhere(LocalNavigable const& navigable)
{
    auto latched_scroller = navigable.wheel_latched_scroller();
    if (!latched_scroller.has_value())
        return false;
    if (latched_scroller->kind != Web::AsyncScrollNodeKind::Viewport && latched_scroller->kind != Web::AsyncScrollNodeKind::VisualViewport)
        return true;
    auto document = navigable.active_document();
    return !document || latched_scroller->node_id != document->unique_id();
}

void LocalNavigable::report_whether_scrolled_to_top(bool even_if_unchanged)
{
    if (!is_top_level_traversable())
        return;
    bool scrolled_to_top = m_viewport_scroll_offset.y() < 1;
    bool went_elsewhere = scroll_gesture_went_elsewhere(*this);
    if (!even_if_unchanged && scrolled_to_top == m_reported_scrolled_to_top && went_elsewhere == m_reported_scroll_gesture_went_elsewhere)
        return;
    m_reported_scrolled_to_top = scrolled_to_top;
    m_reported_scroll_gesture_went_elsewhere = went_elsewhere;
    page().client().page_did_change_scrolled_to_top(scrolled_to_top, went_elsewhere);
}

// The UI hears where each gesture went as soon as the compositor routed its first step, even if it went where the one
// before went, so that a pull down that scrolls a frame up never refreshes the page.
void LocalNavigable::report_where_wheel_gesture_went(Optional<u64> wheel_gesture_id)
{
    bool starts_gesture = wheel_gesture_id.has_value() && wheel_gesture_id != m_reported_wheel_gesture_id;
    if (starts_gesture)
        m_reported_wheel_gesture_id = wheel_gesture_id;
    report_whether_scrolled_to_top(starts_gesture);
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

// Measure the painted position, including transforms. A bottom panel can be much taller than a header,
// but a floating chat button or a full-screen background should count as neither.
static bool spans_edge(Layout::NodeWithStyle const& box, CSSPixelSize viewport, BarEdge edge)
{
    if (!box.is_box() || !Painting::has_committed_box(box))
        return false;
    auto rect = Painting::rect_to_viewport(box, Painting::absolute_border_box_rect(box), Layout::RustFFI::ViewportSpace::VisualViewport);
    CSSPixels margin = viewport.width() / (edge == BarEdge::Top ? 10 : 5);
    if (rect.left() > margin || rect.right() < viewport.width() - margin)
        return false;
    if (edge == BarEdge::Bottom)
        return rect.bottom() >= viewport.height() - bottom_bar_inset && rect.top() >= viewport.height() / 4 && rect.height() >= 12;
    return rect.top() <= 1 && rect.bottom() >= 12 && rect.height() <= 160 && rect.height() <= viewport.height() / 2;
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

// The hit may be on a label or button inside the bar. Walking just its ancestors also works for bars made
// of divs and avoids searching the whole page on every scroll.
static Layout::NodeWithStyle const* pinned_bar(Layout::Node const* target, CSSPixelSize viewport, BarEdge edge)
{
    Layout::NodeWithStyle const* bar = nullptr;
    for (auto const* node = target; node && !node->is_viewport(); node = node->parent_ptr()) {
        auto const* box = as_if<Layout::NodeWithStyle>(node);
        if (!box)
            continue;
        if (box->opacity() == 0)
            return nullptr;
        if (!bar && is_pinned_to_viewport(*box, edge) && spans_edge(*box, viewport, edge))
            bar = box;
    }
    return bar;
}

static Color top_bar_color(Layout::BegunRead const& read, DOM::Document& document, Painting::HitTestQuery const& query, CSSPixelSize viewport)
{
    auto hit = query.hit_test(read, { viewport.width() / 2, 1 });
    if (!hit.has_value())
        return Color::Transparent;
    auto const* target = hit->layout_node(read);
    auto const* bar = pinned_bar(target, viewport, BarEdge::Top);
    if (!bar)
        return Color::Transparent;

    // A transparent fixed wrapper often has a full-width child that supplies the bar's color.
    auto color = bar->background_color();
    if (!color.alpha()) {
        for (auto const* node = target; node && node != bar; node = node->parent_ptr()) {
            auto const* box = as_if<Layout::NodeWithStyle>(node);
            if (box && box->background_color().alpha() && spans_edge(*box, viewport, BarEdge::Top)) {
                color = box->background_color();
                break;
            }
        }
    }
    return color.alpha() == 255 ? color : document.canvas_background_color(read).blend(color);
}

static bool has_bottom_bar(Layout::BegunRead const& read, Painting::HitTestQuery const& query, CSSPixelSize viewport)
{
    // A thin footer at the edge and one with a gap below it may not cover the same point.
    for (int distance : { 8, 20 }) {
        auto hit = query.hit_test(read, { viewport.width() / 2, viewport.height() - distance });
        if (hit.has_value() && pinned_bar(hit->layout_node(read), viewport, BarEdge::Bottom))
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

}
