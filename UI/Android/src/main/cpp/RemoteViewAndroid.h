/*
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include "SurfaceControlPresenter.h"
#include "SurfacePresenter.h"
#include <AK/HashMap.h>
#include <AK/Optional.h>
#include <Hub/HubClientEndpoint.h>
#include <LibGfx/Size.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/PageBackingStores.h>
#include <android/native_window.h>
#include <jni.h>

namespace Ladybird {

// The UI's side of a tab. The view itself lives in the Hub: this shows its frames in the tab's Surface, sends it the
// user's input, and passes what the Hub says about it on to the Kotlin WebViewImplementation.
class RemoteViewAndroid {
public:
    static void cache_java_methods(JNIEnv*, jclass);
    static RemoteViewAndroid* find(u64 view_id);

    // Gives the views the dark or the light system theme, and the ones made later too.
    static void set_websites_prefer_dark(bool);

    // Makes a new view in the Hub, or with a view ID, shows one that the Hub made (as for window.open()).
    RemoteViewAndroid(jobject java_instance, WebView::IsPrivate, Optional<u64> existing_view_id, double device_pixel_ratio, double refresh_rate);

    bool is_private() const { return m_is_private == WebView::IsPrivate::Yes; }
    ~RemoteViewAndroid();

    u64 view_id() const { return m_view_id; }
    Hub::ViewState const& state() const { return m_state; }

    // Calls from Kotlin.
    void load(StringView url);
    void load_html(String const& html);
    void reload();
    void stop_loading();
    void traverse_history(int delta);
    void zoom(int direction);
    void pinch(float focus_x, float focus_y, float scale_delta, bool continues_gesture);
    void find_in_page(Utf16String const& query);
    void find_in_page_next();
    void find_in_page_previous();
    void find_in_page_end();
    void alert_closed();
    void confirm_closed(bool accepted);
    void prompt_closed(Optional<Utf16String> response);
    void select_dropdown_closed(Optional<u32> item_id);
    void file_picker_closed(u64 picker_id, Vector<Web::HTML::SelectedFile>);
    void color_picker_update(u64 picker_id, Color);
    void color_picker_closed(u64 picker_id, Optional<Color>);
    void date_picker_closed(u64 picker_id, Optional<Utf16String> value);
    void answer_permission_request(u64 answer_id, Web::Permissions::PromptOutcome);
    void answer_passkey_choice(u64 answer_id, Optional<u32> index);
    void commit_text(Utf16String const& text);
    void paste();
    void select_all();
    void allow_host_without_https(String host);
    // The answers to did_request_fullscreen_window(): whether the window fills the screen now, a refusal, or the user
    // leaving the page's full screen.
    void set_is_fullscreen(bool);
    void deny_fullscreen_window();
    void exit_fullscreen();
    // A picture of the whole page, which comes back to did_take_full_screenshot().
    void take_full_screenshot(u64 request_id);
    // The text that's selected in the page, which comes back to did_receive_selected_text().
    void request_selected_text(u64 request_id);
    void autofill(Web::HTML::CrossProcessId document_id, Vector<Web::HTML::AutofillValue>);

    void set_surface(ANativeWindow*);
    void set_presentation_paused(bool);
    // The page reaches under the status bar at the top. The window also reaches under the address bar at the bottom,
    // so the window's buffer keeps its size when the page grows or shrinks to make room for the address bar.
    void set_viewport_geometry(int width, int window_height, int page_height, int shown_above_viewport);
    void set_device_pixel_ratio(double);
    void set_screen_size(int width, int height);
    void set_has_focus(bool);
    void set_visible(bool);

    u64 mouse_event(Web::MouseEvent::Type, float x, float y, float screen_x, float screen_y, Web::UIEvents::MouseButton, int wheel_delta_x, int wheel_delta_y, bool is_touch, int click_count);
    void scroll_gesture_step(float x, float y, float screen_x, float screen_y, double delta_x, double delta_y);
    void end_scroll_gesture(float x, float y, float screen_x, float screen_y, Web::ScrollFlick);
    void key_event(Web::KeyEvent::Type, Web::UIEvents::KeyCode, Web::UIEvents::KeyModifier, u32 code_point);

    // Copies the frame on display into RGBA memory, such as an Android bitmap. Returns false if there is none yet.
    bool copy_frame_to_rgba(u8* destination, size_t destination_pitch, int width, int height) const;

    // Messages from the Hub.
    void did_install_backing_stores(u64 page_id, Vector<i32> bitmap_ids, Vector<Gfx::SharedImage>);
    void did_add_backing_stores(Vector<i32> bitmap_ids, Vector<Gfx::SharedImage>);
    void did_retire_backing_stores(Vector<i32> bitmap_ids);
    void did_receive_frame_acquire_fence(u64 page_id, i32 bitmap_id, IPC::File, i64 frame_timeline);
    void did_present_backing_store(u64 page_id, i32 bitmap_id, Gfx::IntSize, double device_pixel_ratio);
    void did_accept_presented_backing_store();
    void keep_front_backing_store_as_backup() { m_backing_stores.keep_front_as_backup(); }
    void clear_backup_backing_store() { m_backing_stores.clear_backup(); }
    void clear_backing_stores() { m_backing_stores.clear(); }

    void did_change_state(Hub::ViewState);
    void did_start_loading();
    void did_finish_loading(URL::URL const&);
    void did_change_title(Utf16String const&);
    void did_change_url(URL::URL const&);
    void did_change_favicon(Optional<Gfx::ShareableBitmap> const&);
    void did_change_theme_color(Gfx::Color);
    void did_change_scrolled_to_top(bool);
    void did_handle_touch_drag(u64 input_id, bool keep_touch);
    // Whether the touch scroll gesture that the input is part of goes to the page itself, rather than to a frame or a box
    // in it.
    void did_route_scroll_gesture(u64 input_id, bool goes_to_the_page);
    void did_change_top_bar_color(Gfx::Color);
    void did_change_address_bar_visibility(bool);
    void did_change_input_method_state();
    void did_change_autofill_form(Optional<WebView::AutofillFormOfSite> const&);
    void did_submit_autofill_form(WebView::AutofillFormOfSite const&);
    String did_request_new_view(u64 new_view_id, Web::HTML::ActivateTab);
    void did_request_activation();
    void did_request_close();
    void did_request_context_menu(WebView::ContextMenuRequest const&);
    void did_request_alert(Utf16String const&);
    void did_request_confirm(Utf16String const&);
    void did_request_prompt(Utf16String const&, Utf16String const& default_value);
    void did_request_select_dropdown(u64 request_id, Vector<Web::HTML::SelectItem> const&);
    void did_request_file_picker(u64 picker_id, Web::HTML::FileFilter const&, Web::HTML::AllowMultipleFiles);
    void did_request_color_picker(u64 picker_id, Color current_color);
    void did_request_date_picker(u64 picker_id, Utf16String const& input_type, Utf16String const& value, Utf16String const& minimum, Utf16String const& maximum);
    void did_withdraw_color_picker();
    void did_withdraw_date_picker();
    void did_request_permission(u64 answer_id, WebView::PermissionPromptRequest const&);
    void did_cancel_permission_prompt();
    void did_request_passkey_choice(u64 answer_id, WebView::PasskeyChoiceKind, String const& rp_id, Vector<Utf16String> const& options);
    void did_dismiss_passkey_prompt();
    void did_find_in_page(size_t current_match_index, Optional<size_t> total_match_count);
    void did_crash();
    void did_request_discard();
    void did_request_fullscreen_window();
    void did_exit_fullscreen_window();
    void did_take_full_screenshot(u64 request_id, Optional<ByteString> const& path);
    void did_receive_selected_text(u64 request_id, Optional<ByteString> const& text);
    void request_page_content(u64 request_id, bool rendered_text);
    // Asks the page for the image of the last image context menu, which comes back as a PNG through the Hub's
    // app_insert_clipboard_item.
    void request_context_menu_image();
    // Has the Hub download a link or an image of the page into the downloads, with the cookies of the link's site, as
    // the page's own downloads are. An image of the last image context menu gets the extension of its type.
    void download_url(StringView url);
    void translate_to(String const& language);
    void show_original();
    void download_translation_languages(String const& language);
    void did_change_translation_state();
    void did_receive_page_content(u64 request_id, Optional<URL::URL> const& url, Optional<URL::URL> const& manifest_url, String const& title, String const& html);
    // What the compositor says of the page's layers while the developer tools show them, which the app shows as text.
    void did_change_compositor_layers(Compositing::CompositorLayersDescription const&);
    // Zeroes the counts that this tells of.
    void reset_compositor_layer_raster_counts();
    // When the display showed the page's frames since this was last asked, see TimesOfShownFrames.
    Vector<i64> take_times_of_shown_frames() { return m_times_of_shown_frames.take(); }

    // The answers to that. Keeping the state has the Hub check once more that the user would miss nothing.
    Optional<u64> keep_state_for_discarding();
    void restore_state_of_discarded_tab(u64 state_id);
    void decline_discard();

private:
    void present();
    void tell_page_its_window_size();
    void copy_frame_into_window();
    // Gives the backing store back to the Compositor to paint into, once the system's compositor no longer reads it.
    void release_backing_store_once_not_shown(u64 page_id, i32 bitmap_id);
    void did_stop_showing(SurfaceControlPresenter::BufferID);
    // Where a point of the view is in the page's viewport, which starts below the bars the view shows the page under.
    Gfx::IntPoint viewport_position(float x, float y) const;
    void call_java(jmethodID, ...) const;
    void call_java_with_string(jmethodID, StringView) const;
    void call_java_with_autofill_form(WebView::AutofillFormOfSite const&, bool is_submitted) const;

    jobject m_java_instance { nullptr };
    u64 m_view_id { 0 };
    u64 m_select_dropdown_request_id { 0 };
    // The image of the last context menu, and its type, which names a download of it.
    Optional<URL::URL> m_context_menu_image_url;
    Optional<String> m_context_menu_image_mime_type;
    WebView::IsPrivate m_is_private { WebView::IsPrivate::No };
    Hub::ViewState m_state;

    WebView::PageBackingStores m_backing_stores;
    Optional<u64> m_backing_stores_page_id;

    ANativeWindow* m_window { nullptr };
    SurfacePresenter m_presenter;
    // The size of the frame last copied into the window, which its own buffer has.
    Gfx::IntSize m_window_buffer_size;
    // The window includes both bars. The viewport excludes them.
    Gfx::IntSize m_window_size;
    Gfx::IntSize m_viewport_size;
    int m_shown_above_viewport { 0 };
    Gfx::IntSize m_screen_size;
    // What the page reads as outerWidth and outerHeight, in CSS pixels.
    Gfx::IntSize m_window_size_for_page;
    double m_device_pixel_ratio { 1.0 };
    bool m_presentation_paused { false };
    bool m_input_method_enabled { false };
    Utf16String m_input_method_type;
    u64 m_next_input_id { 1 };
    // The touch scroll gesture in progress, or the last one, starts with this input.
    u64 m_first_input_id_of_scroll_gesture { 0 };
    bool m_scroll_gesture_is_open { false };

    TimesOfShownFrames m_times_of_shown_frames;
    // Frames the GPU painted are shown in their backing stores themselves. The others are copied into the window.
    SurfaceControlPresenter m_surface_control_presenter;
    Vector<SurfaceControlPresenter::BufferID> m_backing_stores_to_release_once_not_shown;
    // The fences that signal once the GPU has painted the frames that come next in these backing stores, and the frame
    // timelines that Android is to show those frames at.
    struct AcquireFence {
        SurfaceControlPresenter::BufferID buffer;
        IPC::File fence;
        Optional<i64> frame_timeline;
    };
    Vector<AcquireFence> m_acquire_fences;
};

}
