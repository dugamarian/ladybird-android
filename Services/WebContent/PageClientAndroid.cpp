/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What the Android port added to a page's client. It's built on every platform.

#include <LibWeb/HTML/Autofill.h>
#include <WebContent/ConnectionFromClient.h>
#include <WebContent/PageClient.h>

namespace WebContent {

bool PageClient::set_autofill_form(Optional<Web::HTML::AutofillForm> const& form)
{
    if (m_autofill_form == form)
        return false;
    m_autofill_form = form;
    return true;
}

void PageClient::page_will_submit_form(Web::HTML::HTMLFormElement& form_element)
{
    // Only Android asks the UI for the forms that its password managers save.
#if defined(AK_OS_ANDROID)
    if (auto form = Web::HTML::autofill_form_to_save(form_element); form.has_value())
        client().async_did_submit_autofill_form(m_id, form.release_value());
#else
    (void)form_element;
#endif
}

void PageClient::page_did_change_scrolled_to_top(bool scrolled_to_top, bool scroll_gesture_went_elsewhere)
{
    client().async_did_change_scrolled_to_top(m_id, scrolled_to_top, scroll_gesture_went_elsewhere);
}

void PageClient::page_did_change_top_bar_color(Gfx::Color color)
{
    client().async_did_change_top_bar_color(m_id, color);
}

void PageClient::page_did_change_address_bar_visibility(bool visible)
{
    client().async_did_change_address_bar_visibility(m_id, visible);
}

}
