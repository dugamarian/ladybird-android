/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <Hub/HubClientEndpoint.h>
#include <Hub/HubServerEndpoint.h>
#include <Hub/HubClientDefaults.h>
#include <LibIPC/ConnectionToServer.h>

namespace Ladybird {

// The Android UI's end of its connection to the Hub, the process that holds the browser's state and runs its helper
// processes. Messages the UI doesn't act on fall through to HubClientDefaults.
class HubConnection final
    : public IPC::ConnectionToServer<HubClientEndpoint, HubServerEndpoint, HubClientDefaults> {
    C_OBJECT_ABSTRACT(HubConnection)

public:
    explicit HubConnection(NonnullOwnPtr<IPC::Transport>);
    virtual ~HubConnection() override;

    static HubConnection& the();
    static HubConnection* the_if_connected();

    // Starts the Hub from the APK's native library directory and connects to it.
    // Gives the Hub the connection to the launcher of an isolated process, on the channel it gets when it starts.
    // It may be given before the Hub starts.
    static bool give_isolated_process_launcher(int fd);

    static ErrorOr<NonnullRefPtr<HubConnection>> launch(ByteString const& native_library_directory, Hub::UIInfo const&, Vector<ByteString> extra_arguments);

    Hub::InitialState const& initial_state() const { return m_initial_state; }

    // The Hub's settings as JSON, as of its last word on them.
    ByteString const& settings_json() const { return m_settings_json; }

private:
    virtual void die() override;

    virtual void settings_changed(ByteString, u64) override;
    virtual void app_open_url_in_new_tab(URL::URL, Web::HTML::ActivateTab, Optional<u64>, WebView::IsPrivate) override;
    virtual void app_open_view_in_new_tab(u64, Optional<u64>, WebView::IsPrivate, Web::HTML::ActivateTab) override;
    virtual void app_set_clipboard_text(String, WebView::Application::ClipboardType) override;
    virtual void app_read_clipboard_text(u64, WebView::Application::ClipboardType) override;
    virtual void app_read_clipboard_item(u64) override;
    virtual void app_insert_clipboard_item(Web::Clipboard::SystemClipboardItem) override;
    virtual void download_added(Hub::DownloadState) override;
    virtual void download_updated(Hub::DownloadState) override;
    virtual void download_removed(u64, WebView::IsPrivate) override;
    virtual void media_is_any_playing_change(bool) override;
    virtual void media_session_update(Optional<Web::MediaSession::MediaSessionState>) override;
    virtual void view_fullscreen_window(u64) override;
    virtual void view_did_take_full_screenshot(u64, u64, Optional<ByteString>) override;
    virtual void view_selected_text(u64, u64, Optional<ByteString>) override;
    virtual void view_page_content(u64, u64, Optional<URL::URL>, Optional<URL::URL>, String, String) override;
    virtual void view_request_authentication(u64, u64, URL::URL, bool) override;
    virtual void view_compositor_layers_change(u64, Compositing::CompositorLayersDescription) override;
    virtual void view_exit_fullscreen_window(u64) override;
    virtual void did_upgrade_to_https(String, bool) override;
    virtual void notification_show(u64, u64, Optional<u64>, Web::NotificationsAPI::NotificationData, String, Optional<Gfx::ShareableBitmap>) override;
    virtual void notification_close(u64) override;
    virtual void app_focus_view_from_notification(u64) override;
    virtual void app_open_url_in_new_tab_from_notification(URL::URL, Optional<u64>, WebView::IsPrivate) override;
    virtual void capture_request_authorization(WebView::CaptureDevice) override;
    virtual void default_browser_make_default() override;
    virtual void external_url_resolve_handler(u64, URL::URL) override;
    virtual void translator_detect_language(u64, Web::TranslationLanguageSample) override;
    virtual void translator_target_languages(u64, String, Vector<String>) override;
    virtual void translator_create_session(u64, String, String, bool) override;
    virtual void translator_choose_session_model_again(u64, bool) override { }
    virtual void translator_close_session(u64) override;
    virtual void translator_translate(u64, u64, Web::TranslationUnit) override;
    virtual void translator_open_language_download_settings() override;
    virtual void platform_authenticator_verify_user(u64, String) override;
    virtual void platform_authenticator_cancel_user_verification(u64) override;
    virtual void platform_authenticator_save_credentials(ByteString) override;
    virtual void isolated_process_launcher_taken() override;
    virtual void external_url_launch(u64, u64, URL::URL) override;
    virtual void external_url_release_handler(u64) override;
    virtual void view_request_external_url_confirmation(u64, u64, URL::URL, URL::Origin, String) override;
    virtual void view_offer_refused_external_url(u64, URL::URL) override;
    virtual void geolocation_start() override;
    virtual void geolocation_request_position(u64) override;
    virtual void geolocation_cancel_position_request(u64) override;
    virtual void geolocation_start_watching(u64) override;
    virtual void geolocation_stop_watching(u64) override;

    virtual void view_install_backing_stores(u64, u64, Vector<i32>, Vector<Gfx::SharedImage>) override;
    virtual void view_add_backing_stores(u64, Vector<i32>, Vector<Gfx::SharedImage>) override;
    virtual void view_retire_backing_stores(u64, Vector<i32>) override;
    virtual void view_frame_acquire_fence(u64, u64, i32, IPC::File, i64) override;
    virtual void view_present_backing_store(u64, u64, i32, Gfx::IntSize, double) override;
    virtual void view_accept_presented_backing_store(u64, i32, Gfx::IntRect) override;
    virtual void view_keep_front_backing_store_as_backup(u64) override;
    virtual void view_clear_backup_backing_store(u64) override;
    virtual void view_clear_backing_stores(u64) override;

    virtual void view_state_changed(u64, Hub::ViewState) override;
    virtual void view_load_start(u64) override;
    virtual void view_load_finish(u64, URL::URL) override;
    virtual void view_title_change(u64, Utf16String) override;
    virtual void view_url_change(u64, URL::URL) override;
    virtual void view_loading_state_change(u64, bool) override;
    virtual void view_favicon_change(u64, Optional<Gfx::ShareableBitmap>, Optional<URL::URL>, Vector<URL::URL>) override;
    virtual void view_theme_color_change(u64, Gfx::Color) override;
    virtual void view_scrolled_to_top_change(u64, bool) override;
    virtual void view_finish_handling_mouse_event(u64, u64, Web::MouseEvent, Web::EventResult) override;
    virtual void view_scroll_gesture_route(u64, u64, bool) override;
    virtual void view_top_bar_color_change(u64, Gfx::Color) override;
    virtual void view_address_bar_visibility_change(u64, bool) override;
    virtual void view_input_method_state_change(u64) override;
    virtual void view_autofill_form_change(u64, Optional<WebView::AutofillFormOfSite>) override;
    virtual void view_autofill_form_submit(u64, WebView::AutofillFormOfSite) override;
    virtual void view_open_new_view(u64, u64, Hub::ViewState, Web::HTML::ActivateTab, Web::HTML::WebViewHints) override;
    virtual void view_activate_tab(u64) override;
    virtual void view_close(u64) override;
    virtual void view_request_context_menu(u64, WebView::ContextMenuRequest) override;
    virtual void view_request_alert(u64, Utf16String) override;
    virtual void view_request_confirm(u64, Utf16String) override;
    virtual void view_request_prompt(u64, Utf16String, Utf16String) override;
    virtual void view_request_select_dropdown(u64, u64, Gfx::IntRect, float, Vector<Web::HTML::SelectItem>) override;
    virtual void view_request_file_picker(u64, u64, Web::HTML::FileFilter, Web::HTML::AllowMultipleFiles) override;
    virtual void view_request_color_picker(u64, u64, Color) override;
    virtual void view_request_date_picker(u64, u64, Utf16String, Utf16String, Utf16String, Utf16String) override;
    virtual void view_withdraw_color_picker(u64) override;
    virtual void view_withdraw_date_picker(u64) override;
    virtual void view_request_permission(u64, u64, WebView::PermissionPromptRequest) override;
    virtual void view_cancel_permission_prompt(u64, WebView::PermissionPromptRequest) override;
    virtual void view_find_in_page(u64, size_t, Optional<size_t>) override;
    virtual void view_request_passkey_choice(u64, u64, WebView::PasskeyChoiceKind, String, Vector<Utf16String>) override;
    virtual void view_dismiss_passkey_prompt(u64) override;
    virtual void view_request_security_key_prompt(u64, u64, WebView::SecurityKeyPromptKind, String, ByteBuffer) override;
    virtual void view_request_pin(u64, u64, WebView::PinPromptReason, String) override;
    virtual void spell_checker_find_text_replacement(u64, i64, Utf16String) override;
    virtual void view_discard(u64) override;
    virtual void view_web_content_crashed(u64, WebView::ViewImplementation::WebContentCrashReason) override;

    virtual void extension_actions_changed(Vector<Hub::ExtensionAction>, bool) override;
    virtual void extension_popup_open(u64, u64, String, Gfx::IntSize) override;
    virtual void extension_popup_resize(u64, Gfx::IntSize) override;
    virtual void extension_popup_show(u64) override;
    virtual void extension_popup_close(u64) override;
    virtual void extension_install_prompt(Hub::ExtensionInstallPrompt) override;
    virtual void extension_permission_prompt(Hub::ExtensionPermissionPrompt) override;
    virtual void extension_permission_prompt_close(u64) override;
    virtual void extension_notice(String, String) override;
    virtual void choose_extension_to_install() override;
    virtual void extension_sidebar_open(u64, u64, String) override;
    virtual void window_request(WebView::WindowRequest) override;
    virtual void extension_history_search(WebView::ExtensionHistorySearch) override;
    virtual void extension_bookmarks_read(u64) override;
    virtual void extension_sessions_request(u64, bool, Optional<u64>) override;

    // The names of the extensions, as the Hub last told of their buttons, for the headers of their popups.
    HashMap<String, String> m_extension_names;

    Hub::InitialState m_initial_state;
    ByteString m_settings_json;
    bool m_did_initialize { false };
};

}
