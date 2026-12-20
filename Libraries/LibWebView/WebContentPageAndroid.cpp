/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A page's handlers of the messages that the Android port added to WebContentClient.ipc. They're built on every
// platform, as the endpoint has them.

#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

void WebContentPage::did_receive_frame_acquire_fence(i32 bitmap_id, IPC::File fence, i64 frame_timeline)
{
    if (displays_tab())
        view().did_receive_frame_acquire_fence({}, m_id.value(), bitmap_id, move(fence), frame_timeline);
}

// NB: The origin is the browser process's own word on the document, so a compromised WebContent process can't have a
//     password manager fill the passwords of another site. Documents of opaque origins have no site to fill for.
Optional<AutofillFormOfSite> WebContentPage::autofill_form_of_site(Web::HTML::AutofillForm form) const
{
    auto document = hosted_document_with_id(form.document_id);
    if (!document || document->origin().is_opaque())
        return {};
    auto const& scheme = document->origin().scheme();
    if (!scheme.has_value() || !first_is_one_of(*scheme, "http"sv, "https"sv))
        return {};

    if (form.fields.size() > Web::HTML::maximum_autofill_fields)
        return {};
    auto offset = view().traversable().focused_navigable_host_offset();
    for (auto& field : form.fields) {
        for (auto const* text : { &field.type, &field.name, &field.html_id, &field.autocomplete, &field.placeholder, &field.value }) {
            if (text->length_in_code_units() > Web::HTML::maximum_autofill_text_length)
                return {};
        }
        field.rect.translate_by(offset);
    }
    return AutofillFormOfSite { move(form), *scheme, document->origin().host().serialize() };
}

void WebContentPage::did_update_autofill_form(Optional<Web::HTML::AutofillForm> form)
{
    // Only the page hosting the tab's focused navigable has the field with the focus.
    if (view().traversable().focused_navigable_host() != *this)
        return;
    if (!view().on_autofill_form_change)
        return;
    Optional<AutofillFormOfSite> form_of_site;
    if (form.has_value())
        form_of_site = autofill_form_of_site(form.release_value());
    view().on_autofill_form_change(form_of_site);
}

void WebContentPage::did_submit_autofill_form(Web::HTML::AutofillForm form)
{
    if (!view().on_autofill_form_submit)
        return;
    if (auto form_of_site = autofill_form_of_site(move(form)); form_of_site.has_value())
        view().on_autofill_form_submit(*form_of_site);
}

void WebContentPage::did_change_scrolled_to_top(bool scrolled_to_top)
{
    if (displays_tab() && view().on_scrolled_to_top_change)
        view().on_scrolled_to_top_change(scrolled_to_top);
}

void WebContentPage::did_route_scroll_gesture_in_compositor(u64 event_id, bool goes_to_the_page)
{
    if (displays_tab()) {
        view().did_route_scroll_gesture_in_compositor({}, event_id, goes_to_the_page);
        return;
    }

    // The view displaying the tab handed the event down; it hears where the gesture goes.
    if (auto display_page = traversable().display_page(); display_page) {
        if (display_page->is_open() && display_page.ptr() != this)
            display_page->did_route_scroll_gesture_in_compositor(event_id, goes_to_the_page);
    }
}

void WebContentPage::did_change_top_bar_color(Gfx::Color color)
{
    if (displays_tab() && view().on_top_bar_color_change)
        view().on_top_bar_color_change(color);
}

void WebContentPage::did_change_address_bar_visibility(bool visible)
{
    if (displays_tab() && view().on_address_bar_visibility_change)
        view().on_address_bar_visibility_change(visible);
}

void WebContentPage::did_get_page_content(u64 request_id, Optional<URL::URL> url, Optional<URL::URL> manifest_url, String title, String html)
{
    // NB: Whoever asked waits for an answer, so the page answers even if another one is showing by now.
    if (view().on_received_page_content)
        view().on_received_page_content(request_id, url, manifest_url, title, html);
}

void WebContentPage::did_update_input_type(Utf16String input_type)
{
    m_input_type = move(input_type);
}

}
