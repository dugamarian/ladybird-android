/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <Hub/HubClientEndpoint.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibWebCommon/MediaSession/MediaSessionState.h>
#include <LibWebCommon/NotificationsAPI/NotificationData.h>

namespace Ladybird {

// What the Hub asks of the app as a whole, which LadybirdActivity.kt does.
struct AndroidApplication {
    static void open_url_in_new_tab(String const& url, bool activate, bool is_private);
    static void set_clipboard_text(String const&);
    static String clipboard_text();
    // A PNG of an image that the browser copied, which Kotlin copies or shares if the user asked for it.
    static void did_copy_image(ReadonlyBytes png);

    // How the app hears of a download of the Hub, mirrored in DownloadCenter.kt: one that the Hub had when the app
    // connected to it (such as one it took up again, paused, from before the app last ended), a new one, or a change.
    enum class DownloadEvent : int {
        Existing,
        Added,
        Updated,
    };
    static void download_changed(Hub::DownloadState const&, DownloadEvent);
    // The Hub forgot a download that had ended, such as one the user removed from the list.
    static void download_removed(u64 id);
    static void did_upgrade_to_https(String const& host, bool is_private);
    static void media_playing_changed(bool is_any_playing);
    // What plays now, for Android's media controls: that of the page that last started playing, or none.
    static void media_session_changed(Optional<Web::MediaSession::MediaSessionState> const&);

    // What the Hub asks of the location, mirrored in LadybirdActivity.kt.
    enum class GeolocationRequest : int {
        Start,
        Position,
        CancelPosition,
        Watch,
        StopWatching,
    };
    static void geolocation_request(GeolocationRequest, u64 id);

    static void show_notification(u64 id, Optional<u64> replaces, Web::NotificationsAPI::NotificationData const&, String const& attribution, Optional<Gfx::ShareableBitmap> const& icon);
    static void close_notification(u64 id);

    // Android's translator, which Kotlin's PageTranslator works.
    static void translator_detect_language(u64 request_id, Web::TranslationLanguageSample const&);
    static void translator_target_languages(u64 request_id, String const& source_language, Vector<String> const& candidates);
    static void translator_create_session(u64 session_id, String const& source_language, String const& target_language);
    static void translator_close_session(u64 session_id);
    static void translator_translate(u64 request_id, u64 session_id, Web::TranslationUnit const&);
    static void translator_open_language_download_settings();

    // The built-in passkey authenticator: Kotlin's Passkeys keeps the credentials with the Keystore and verifies the
    // user with the system's prompt.
    static void platform_authenticator_verify_user(u64 verification_id, String const& action);
    static void platform_authenticator_cancel_user_verification(u64 verification_id);
    static void platform_authenticator_save_credentials(ByteString const& credentials_json);

    // The Hub started a helper in one of the isolated processes that the app keeps ready.
    static void isolated_process_launcher_taken();

    static void request_capture_authorization(WebView::CaptureDevice);
    static void make_default_browser();

    // Links of schemes that other apps open, such as mailto: and tel:. Answered with external_url_handler_resolved,
    // external_url_launched and view_answer.
    static void resolve_external_url_handler(u64 request_id, String const& url);
    static void launch_external_url(u64 handler_id, u64 request_id, String const& url);
    static void release_external_url_handler(u64 handler_id);
    static void request_external_url_confirmation(u64 view_id, u64 answer_id, String const& url, String const& initiator, String const& application_name, bool is_private);
    // A link of such a scheme that the page tried to open without the user's tap, which the UI may offer to open.
    static void offer_refused_external_url(u64 view_id, String const& url);

    // Extensions, which Kotlin's Extensions shows: their buttons, popups and prompts, and what they ask of the tabs.
    static void extension_actions_changed(Vector<Hub::ExtensionAction> const&, bool has_loaded_extensions);
    static void extension_popup_open(u64 view_id, u64 owner_view_id, String const& extension_name, Gfx::IntSize);
    static void extension_popup_resize(u64 view_id, Gfx::IntSize);
    static void extension_popup_show(u64 view_id);
    static void extension_popup_close(u64 view_id);
    // An install prompt or a permission prompt, as a title and a message of plain text.
    static void extension_prompt(u64 request_id, bool is_install, String const& title, String const& message);
    static void extension_prompt_close(u64 request_id);
    static void extension_notice(String const& title, String const& text);
    static void choose_extension_to_install();
    static void window_request(WebView::WindowRequest const&);
};

}
