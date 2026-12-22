/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What a view forwards to the UI of what the Android port added. It's built on every platform, as the messages are.

#include <AK/LexicalPath.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/View.h>
#include <LibCore/StandardPaths.h>
#include <LibWebView/BrowsingSession.h>

namespace Hub {

void View::did_receive_frame_acquire_fence(Badge<WebView::WebContentPage>, u64 page_id, i32 bitmap_id, IPC::File fence)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewFrameAcquireFence>(view_id(), page_id, bitmap_id, move(fence));
}

void View::forward_android_callbacks_to_ui()
{
    on_theme_color_change = [this](auto const&... arguments) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewThemeColorChange>(view_id(), arguments...);
    };

    on_received_page_content = [this](auto const&... arguments) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewPageContent>(view_id(), arguments...);
    };

    on_autofill_form_change = [this](auto const& form) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewAutofillFormChange>(view_id(), form);
    };

    on_autofill_form_submit = [this](auto const& form) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewAutofillFormSubmit>(view_id(), form);
    };

    on_scrolled_to_top_change = [this](bool scrolled_to_top) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewScrolledToTopChange>(view_id(), scrolled_to_top);
    };
}

void View::allow_host_without_https(String host)
{
    session().hosts_allowed_without_https.set(host.bytes_as_string_view().trim("."sv, TrimMode::Right).to_ascii_lowercase_string());
}

void View::take_full_screenshot(u64 request_id)
{
    // NB: The picture goes to the cache rather than the downloads, where the UI deletes it once it has printed it.
    auto destination = LexicalPath::join(Core::StandardPaths::cache_directory(), ByteString::formatted("page-{}-{}.png", view_id(), request_id));
    take_screenshot(WebView::ViewImplementation::ScreenshotType::Full, move(destination))
        ->when_resolved([view_id = view_id(), request_id](auto const& path) {
            if (auto* ui = ConnectionFromUI::the())
                ui->send<Messages::HubClient::ViewDidTakeFullScreenshot>(view_id, request_id, Optional<ByteString> { path.string() });
        })
        .when_rejected([view_id = view_id(), request_id](auto const& error) {
            dbgln("Unable to picture the page: {}", error);
            if (auto* ui = ConnectionFromUI::the())
                ui->send<Messages::HubClient::ViewDidTakeFullScreenshot>(view_id, request_id, Optional<ByteString> {});
        });
}

}
