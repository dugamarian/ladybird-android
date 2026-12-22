/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The Hub's operations for the messages that the Android port added to HubServer.ipc, which the Rust connection calls.
// Operations.cpp includes this file at its end, as these use the arguments that only it may decode. They're built on
// every platform, as the endpoint has them, but only the Android UI sends these messages. The messages about a view
// call View's methods of the same names, in ViewAndroid.cpp.

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <Hub/PlatformAuthenticatorInUI.h>
#include <LibURL/Parser.h>
#include <LibWebView/MediaSessionCoordinator.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/RequestServerManager.h>

namespace Hub::FFI {

void hub_platform_authenticator_set_state(bool can_verify_user, Arguments::PlatformAuthenticatorSetState& arguments)
{
    PlatformAuthenticatorInUI::set_state(can_verify_user, move(arguments.credentials_json));
}

void hub_platform_authenticator_user_verified(u64 verification_id, bool is_verified)
{
    if (auto* authenticator = PlatformAuthenticatorInUI::the())
        authenticator->did_verify_user(verification_id, is_verified);
}

void hub_set_upgrades_to_https(bool upgrades)
{
    auto& request_server_manager = WebView::RequestServerManager::the();
    request_server_manager.set_upgrades_to_https(upgrades);
    request_server_manager.on_upgrade_to_https = [](WebView::BrowsingSession const& session, String const& host) {
        if (auto* ui = ConnectionFromUI::the())
            ui->send<Messages::HubClient::DidUpgradeToHttps>(host, session.is_private() == WebView::IsPrivate::Yes);
    };
}

void hub_media_pause_all(bool resume_later)
{
    using ResumeLater = WebView::MediaSessionCoordinator::ResumeLater;
    Application::the().media_session_coordinator().pause_all(resume_later ? ResumeLater::Yes : ResumeLater::No);
}

void hub_media_resume_paused()
{
    Application::the().media_session_coordinator().resume_paused();
}

static StringView permission_decision_name(WebView::PermissionDecision decision)
{
    switch (decision) {
    case WebView::PermissionDecision::Allow:
        return "allow"sv;
    case WebView::PermissionDecision::AllowOnce:
        return "allow-once"sv;
    case WebView::PermissionDecision::Block:
        return "block"sv;
    }
    VERIFY_NOT_REACHED();
}

void hub_site_permission_decisions(void* reply)
{
    JsonArray decisions;
    for (auto name : Web::Permissions::PERMISSION_NAMES) {
        for (auto const& site : WebView::Application::default_session().permission_manager->site_decisions(name)) {
            JsonObject entry;
            entry.set("origin"sv, site.origin.serialize());
            entry.set("permission"sv, Web::Permissions::to_string(name));
            entry.set("decision"sv, permission_decision_name(site.decision));
            decisions.must_append(move(entry));
        }
    }
    return respond(reply, JsonValue { move(decisions) }.serialized().to_byte_string());
}

void hub_set_site_permission_decision(Arguments::SetSitePermissionDecision& arguments)
{
    auto& [origin, permission, decision] = arguments;
    auto url = URL::Parser::basic_parse(origin);
    auto name = Web::Permissions::permission_name_from_string(permission);
    if (!url.has_value() || !name.has_value())
        return;

    Optional<WebView::PermissionDecision> new_decision;
    if (decision == "allow"sv)
        new_decision = WebView::PermissionDecision::Allow;
    else if (decision == "block"sv)
        new_decision = WebView::PermissionDecision::Block;
    else if (!decision.is_empty())
        return;

    WebView::Application::default_session().permission_manager->set_decision(*name, url->origin(), new_decision);
    // The pages' permission rows show the change.
    WebView::ViewImplementation::for_each_view([](WebView::ViewImplementation& view) {
        static_cast<View&>(view).push_state_to_ui();
        return IterationDecision::Continue;
    });
}

void hub_clear_browsing_data(i64 since_milliseconds, bool history, bool cached_files, bool site_data)
{
    using Delete = WebView::Application::ClearBrowsingDataOptions::Delete;
    WebView::Application::ClearBrowsingDataOptions options;
    options.since = since_milliseconds > 0 ? UnixDateTime::from_milliseconds_since_epoch(since_milliseconds) : UnixDateTime::earliest();
    options.delete_history = history ? Delete::Yes : Delete::No;
    options.delete_cached_files = cached_files ? Delete::Yes : Delete::No;
    options.delete_site_data = site_data ? Delete::Yes : Delete::No;
    WebView::Application::the().clear_browsing_data(options)->when_rejected([](Error const& error) {
        dbgln("Unable to clear browsing data: {}", error);
    });
}

}
