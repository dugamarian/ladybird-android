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

// What the UI hears of a request about a view that is gone, which the Rust endpoint answers with.
extern "C" void hub_android_view_page_content_unavailable(u64 view_id, u64 request_id);
extern "C" void hub_android_view_page_content_unavailable(u64 view_id, u64 request_id)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewPageContent>(view_id, request_id, Optional<URL::URL> {}, Optional<URL::URL> {}, String {}, String {});
}

extern "C" void hub_android_view_full_screenshot_unavailable(u64 view_id, u64 request_id);
extern "C" void hub_android_view_full_screenshot_unavailable(u64 view_id, u64 request_id)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewDidTakeFullScreenshot>(view_id, request_id, Optional<ByteString> {});
}

void View::did_receive_frame_acquire_fence(Badge<WebView::WebContentPage>, u64 page_id, i32 bitmap_id, IPC::File fence, i64 frame_timeline)
{
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::ViewFrameAcquireFence>(view_id(), page_id, bitmap_id, move(fence), frame_timeline);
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

    on_scroll_gesture_route = [this](Web::MouseEvent const& event, bool goes_to_the_page) {
        // NB: Input that the Hub came up with itself, such as WebDriver's, is nothing the UI knows about.
        auto input_id = ConnectionFromUI::input_id_of(event.browser_data.ptr());
        if (!input_id.has_value())
            return;
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewScrollGestureRoute>(view_id(), *input_id, goes_to_the_page);
    };

    on_top_bar_color_change = [this](Gfx::Color color) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewTopBarColorChange>(view_id(), color);
    };

    on_address_bar_visibility_change = [this](bool visible) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::ViewAddressBarVisibilityChange>(view_id(), visible);
    };
}

}
