/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Page/Page.h>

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

void LocalNavigable::will_hand_off_navigation_to_external_software(Utf16String const& navigation_id)
{
    m_navigations_handed_off_to_external_software.set(navigation_id);
}

bool LocalNavigable::take_navigation_handed_off_to_external_software(Utf16String const& navigation_id)
{
    return m_navigations_handed_off_to_external_software.remove(navigation_id);
}

}
