/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <LibTest/TestCase.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/ViewImplementation.h>

using View = WebView::HeadlessWebView;

static void hide(View& view)
{
    view.set_system_visibility_state(Web::HTML::VisibilityState::Hidden);
    view.set_current_tab_of_window(false);
}

static void show(View& view)
{
    view.set_system_visibility_state(Web::HTML::VisibilityState::Visible);
    view.set_current_tab_of_window(true);
}

// Opens a pop-up of another site, as a page does to have the user sign in.
static NonnullOwnPtr<View> open_popup(View& opener, String const& url, StringView features)
{
    OwnPtr<View> popup;
    bool loaded = false;
    opener.on_new_web_view = [&](auto, auto, WebView::CanonicalTraversable& traversable) {
        popup = View::create_child(opener, traversable);
        popup->on_title_change = [&](Utf16String const& title) { loaded |= title == "popup"sv; };
        return popup->handle();
    };
    opener.run_javascript(MUST(String::formatted("window.open('{}', '_blank', '{}')", url, features)));
    VERIFY(Test::spin_until([&] { return loaded; }));
    opener.on_new_web_view = {};
    popup->on_title_change = {};
    return popup.release_nonnull();
}

TEST_CASE(tab_stays_loaded_while_a_popup_it_opened_was_seen_after_it)
{
    Test::HeadlessTestEnvironment environment { "TestTabDiscarding"sv };
    Array arguments { "--allow-popups"sv };
    auto app = TRY_OR_FAIL(environment.create_application(arguments));
    Test::PageServer server { [](StringView path) -> Test::PageResponse {
        if (path == "/popup"sv)
            return { .body = "<!DOCTYPE html><title>popup</title>"sv };
        return { .body = "<!DOCTYPE html><title>opener</title>"sv };
    } };

    auto opener = Test::create_view();
    bool loaded = false;
    opener->on_title_change = [&](Utf16String const& title) { loaded |= title == "opener"sv; };
    opener->load_from_browser_ui(server.url("127.0.0.1"sv, "/opener"sv));
    VERIFY(Test::spin_until([&] { return loaded; }));
    auto popup_url = server.url("localhost"sv, "/popup"sv).serialize();

    auto unrelated = open_popup(*opener, popup_url, "noopener"sv);
    hide(*opener);
    EXPECT(!opener->is_reachable_from_a_tab_seen_since());

    show(*opener);
    OwnPtr<View> popup = open_popup(*opener, popup_url, ""sv);
    EXPECT(!opener->is_reachable_from_a_tab_seen_since());
    hide(*opener);
    EXPECT(opener->is_reachable_from_a_tab_seen_since());
    EXPECT(!popup->is_reachable_from_a_tab_seen_since());

    // The user looks at another tab or app, such as for the code to sign in with.
    hide(*popup);
    EXPECT(opener->is_reachable_from_a_tab_seen_since());
    EXPECT(!popup->is_reachable_from_a_tab_seen_since());

    show(*opener);
    hide(*opener);
    EXPECT(!opener->is_reachable_from_a_tab_seen_since());
    EXPECT(popup->is_reachable_from_a_tab_seen_since());

    popup = nullptr;
    EXPECT(!opener->is_reachable_from_a_tab_seen_since());
}
