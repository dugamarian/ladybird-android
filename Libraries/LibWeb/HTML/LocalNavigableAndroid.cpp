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
#include <LibWeb/Painting/HitTestResult.h>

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

// Allow narrow side gutters, but exclude floating buttons, progress lines and full-page overlays. Test the
// painted position, including scroll and transforms, so a sticky bar counts only once it reaches the top.
static bool spans_top_edge(Layout::NodeWithStyle const& box, CSSPixelSize viewport)
{
    if (!box.is_box() || !Painting::has_committed_box(box))
        return false;
    auto rect = Painting::rect_to_viewport(box, Painting::absolute_border_box_rect(box), Layout::RustFFI::ViewportSpace::VisualViewport);
    CSSPixels margin = viewport.width() / 10;
    return rect.left() <= margin && rect.right() >= viewport.width() - margin && rect.top() <= 1
        && rect.bottom() >= 12 && rect.height() <= 160 && rect.height() <= viewport.height() / 2;
}

static bool is_pinned_to_viewport(Layout::NodeWithStyle const& box)
{
    if (box.is_fixed_position()) {
        auto const* container = box.containing_block();
        return container && container->is_viewport();
    }
    return box.is_sticky_position() && !box.style_group<CSS::ComputedValues::SurroundValues>().inset.top.is_auto;
}

// The hit may be on a label or button inside the bar. Walking just its ancestors also works for bars made
// of divs and avoids searching the whole page on every scroll.
static Color top_bar_color(Layout::BegunRead const& read, DOM::Document& document, CSSPixelSize viewport)
{
    if (viewport.is_empty())
        return Color::Transparent;
    auto hit = document.hit_test(read, { viewport.width() / 2, 1 });
    if (!hit.has_value())
        return Color::Transparent;

    auto const* target = hit->layout_node(read);
    Layout::NodeWithStyle const* bar = nullptr;
    for (auto const* node = target; node && !node->is_viewport(); node = node->parent_ptr()) {
        auto const* box = as_if<Layout::NodeWithStyle>(node);
        if (!box)
            continue;
        if (box->opacity() == 0)
            return Color::Transparent;
        if (!bar && is_pinned_to_viewport(*box) && spans_top_edge(*box, viewport))
            bar = box;
    }
    if (!bar)
        return Color::Transparent;

    // A transparent fixed wrapper often has a full-width child that supplies the bar's color.
    auto color = bar->background_color();
    if (!color.alpha()) {
        for (auto const* node = target; node && node != bar; node = node->parent_ptr()) {
            auto const* box = as_if<Layout::NodeWithStyle>(node);
            if (box && box->background_color().alpha() && spans_top_edge(*box, viewport)) {
                color = box->background_color();
                break;
            }
        }
    }
    return color.alpha() == 255 ? color : document.canvas_background_color(read).blend(color);
}

void LocalNavigable::report_top_bar_color(Layout::BegunRead const& read, DOM::Document& document, PaintConfig const& config)
{
    auto color = top_bar_color(read, document, viewport_size());
    if (color.alpha() && config.force_dark_enabled)
        color = Color::from_bgra(Compositing::RustFFI::ladybird_web_force_dark_background_color(color.value(), config.force_dark_background_threshold));
    if (m_reported_top_bar_color == color)
        return;
    m_reported_top_bar_color = color;
    page().client().page_did_change_top_bar_color(color);
}

void LocalNavigable::will_hand_off_navigation_to_external_software(Utf16String const& navigation_id)
{
    m_navigations_handed_off_to_external_software.set(navigation_id);
}

}
