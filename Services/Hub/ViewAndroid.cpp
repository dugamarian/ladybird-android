/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What a view forwards to the UI of what the Android port added. It's built on every platform, as the messages are.

#include <Hub/ConnectionFromUI.h>
#include <Hub/View.h>

namespace Hub {

void View::did_receive_frame_acquire_fence(Badge<WebView::WebContentPage>, u64 page_id, i32 bitmap_id, IPC::File fence, i64 frame_timeline)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->async_view_frame_acquire_fence(view_id(), page_id, bitmap_id, move(fence), frame_timeline);
}

void View::forward_android_callbacks_to_ui()
{
    on_theme_color_change = [this](auto const&... arguments) {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_theme_color_change(view_id(), arguments...);
    };

    on_received_page_content = [this](auto const&... arguments) {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_page_content(view_id(), arguments...);
    };

    on_autofill_form_change = [this](auto const& form) {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_autofill_form_change(view_id(), form);
    };

    on_autofill_form_submit = [this](auto const& form) {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_autofill_form_submit(view_id(), form);
    };

    on_scrolled_to_top_change = [this](bool scrolled_to_top) {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_scrolled_to_top_change(view_id(), scrolled_to_top);
    };

    on_scroll_gesture_route = [this](Web::MouseEvent const& event, bool goes_to_the_page) {
        // NB: Input that the Hub came up with itself, such as WebDriver's, is nothing the UI knows about.
        auto input_id = ConnectionFromUI::input_id_of(event.browser_data.ptr());
        if (!input_id.has_value())
            return;
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_scroll_gesture_route(view_id(), *input_id, goes_to_the_page);
    };

    on_top_bar_color_change = [this](Gfx::Color color) {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_top_bar_color_change(view_id(), color);
    };

    on_address_bar_visibility_change = [this](bool visible) {
        if (auto* ui = ConnectionFromUI::the())
            ui->async_view_address_bar_visibility_change(view_id(), visible);
    };
}

}
