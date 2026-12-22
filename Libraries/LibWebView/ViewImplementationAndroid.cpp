/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What the Android port added to a view. It's built on every platform.

#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

void ViewImplementation::request_page_content(u64 request_id, bool rendered_text)
{
    page().async_get_page_content(request_id, rendered_text);
}

void ViewImplementation::did_route_scroll_gesture_in_compositor(Badge<WebContentPage>, u64 event_id, bool goes_to_the_page)
{
    // NB: The compositor tells of the route before it forwards the event, so the event still waits here for the page.
    auto index = m_pending_input_events.find_first_index_if([&](auto const& pending) { return Web::input_event_id(pending.event) == event_id; });
    if (!index.has_value())
        return;
    auto const* event = m_pending_input_events[*index].event.get_pointer<Web::MouseEvent>();
    if (event && on_scroll_gesture_route)
        on_scroll_gesture_route(*event, goes_to_the_page);
}

void ViewImplementation::autofill(Web::HTML::CrossProcessId document_id, Vector<Web::HTML::AutofillValue> values)
{
    RefPtr<WebContentPage> host;
    traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        auto document = navigable.document_with_id(document_id);
        if (!document || &navigable.active_document() != document.ptr())
            return IterationDecision::Continue;
        host = document->host();
        return IterationDecision::Break;
    });
    if (host && host->is_open())
        host->async_autofill(document_id, move(values));
}

}
