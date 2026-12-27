/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "ALooperEventLoopImplementation.h"
#include "AndroidApplication.h"
#include <unistd.h>
#include "HubConnection.h"
#include "JNIHelpers.h"
#include "RemoteViewAndroid.h"
#include <AK/ByteString.h>
#include <AK/Format.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/OwnPtr.h>
#include <AK/Time.h>
#include <LibCore/EventLoop.h>
#include <LibCore/GeolocationAuthorization.h>
#include <LibCore/GeolocationProvider.h>
#include <LibCore/System.h>
#include <LibWebView/Utilities.h>
#include <jni.h>
#include <math.h>
#include <stdlib.h>
#include <sys/auxv.h>

JavaVM* global_vm;
static OwnPtr<Core::EventLoop> s_main_event_loop;
static RefPtr<Ladybird::HubConnection> s_hub_connection;
static jobject s_java_instance;
static jmethodID s_schedule_event_loop_method;
static jmethodID s_open_url_in_new_tab_method;
static jmethodID s_set_clipboard_text_method;
static jmethodID s_clipboard_text_method;
static jmethodID s_did_copy_image_method;
static jmethodID s_download_changed_method;
static jmethodID s_download_removed_method;
static jmethodID s_media_playing_changed_method;
static jmethodID s_media_session_changed_method;
static jmethodID s_did_upgrade_to_https_method;
static jmethodID s_geolocation_request_method;
static jmethodID s_location_authorization_method;
static jmethodID s_show_notification_method;
static jmethodID s_close_notification_method;
static jmethodID s_request_capture_method;
static jmethodID s_capture_authorization_method;
static jmethodID s_make_default_browser_method;
static jmethodID s_resolve_external_url_method;
static jmethodID s_launch_external_url_method;
static jmethodID s_release_external_url_method;
static jmethodID s_confirm_external_url_method;
static jmethodID s_offer_refused_external_url_method;
static jmethodID s_extension_actions_changed_method;
static jmethodID s_extension_popup_open_method;
static jmethodID s_extension_popup_resize_method;
static jmethodID s_extension_popup_show_method;
static jmethodID s_extension_popup_close_method;
static jmethodID s_extension_prompt_method;
static jmethodID s_extension_prompt_close_method;
static jmethodID s_extension_notice_method;
static jmethodID s_choose_extension_to_install_method;
static jmethodID s_window_request_method;
static jmethodID s_translator_detect_language_method;
static jmethodID s_translator_target_languages_method;
static jmethodID s_translator_create_session_method;
static jmethodID s_translator_close_session_method;
static jmethodID s_translator_translate_method;
static jmethodID s_translator_open_settings_method;
static jmethodID s_has_translator_method;
static jmethodID s_verify_user_method;
static jmethodID s_cancel_user_verification_method;
static jmethodID s_save_passkeys_method;
static jmethodID s_isolated_launcher_taken_method;
static jmethodID s_preferred_languages_method;
static Hub::UIInfo s_ui_info;
static u64 s_next_settings_change_id { 1 };

// In dark mode, the engine darkens the pages that have no dark color scheme of their own, as Chrome's auto dark mode
// does. Pages that list a dark color scheme keep their own colors.
static void set_force_dark(bool enabled)
{
    JsonObject content;
    content.set("enableForceDark"sv, enabled);
    JsonObject changes;
    changes.set("content"sv, move(content));
    s_hub_connection->async_update_settings(s_next_settings_change_id++, JsonValue { changes }.serialized().to_byte_string());
}

static ByteString byte_string_from_jstring(JNIEnv* env, jstring string)
{
    if (!string)
        return {};
    char const* raw = env->GetStringUTFChars(string, nullptr);
    ByteString result { raw };
    env->ReleaseStringUTFChars(string, raw);
    return result;
}

// NB: JNI's UTF-8 functions use Java's own form of it, in which an emoji is broken, so text goes over as UTF-16.
static Utf16String utf16_string_from_jstring(JNIEnv* env, jstring string)
{
    if (!string)
        return {};
    auto length = env->GetStringLength(string);
    jchar const* characters = env->GetStringChars(string, nullptr);
    auto result = Utf16String::from_utf16(Utf16View { reinterpret_cast<char16_t const*>(characters), static_cast<size_t>(length) });
    env->ReleaseStringChars(string, characters);
    return result;
}

static String string_from_jstring(JNIEnv* env, jstring string)
{
    return utf16_string_from_jstring(env, string).to_utf8_but_should_be_ported_to_utf16();
}

static jstring jstring_from_utf16(JNIEnv* env, Utf16View const& view)
{
    Vector<jchar> code_units;
    code_units.ensure_capacity(view.length_in_code_units());
    for (size_t i = 0; i < view.length_in_code_units(); ++i)
        code_units.unchecked_append(view.code_unit_at(i));
    return env->NewString(code_units.data(), static_cast<jsize>(code_units.size()));
}

static jobjectArray jstring_array(JNIEnv* env, Vector<String> const& strings)
{
    auto string_class = env->FindClass("java/lang/String");
    auto array = env->NewObjectArray(static_cast<jsize>(strings.size()), string_class, nullptr);
    for (size_t i = 0; i < strings.size(); ++i) {
        auto element = jstring_from_utf16(env, Utf16String::from_utf8(strings[i]));
        env->SetObjectArrayElement(array, static_cast<jsize>(i), element);
        env->DeleteLocalRef(element);
    }
    env->DeleteLocalRef(string_class);
    return array;
}

namespace Ladybird {

void AndroidApplication::translator_detect_language(u64 request_id, Web::TranslationLanguageSample const& sample)
{
    JavaEnvironment env(global_vm);
    auto declared = sample.declared_language.has_value() ? jstring_from_utf16(env.get(), Utf16String::from_utf8(*sample.declared_language)) : nullptr;
    auto text = jstring_from_utf16(env.get(), sample.text);
    env.get()->CallVoidMethod(s_java_instance, s_translator_detect_language_method, static_cast<jlong>(request_id), declared, text);
    if (declared)
        env.get()->DeleteLocalRef(declared);
    env.get()->DeleteLocalRef(text);
}

void AndroidApplication::translator_target_languages(u64 request_id, String const& source_language, Vector<String> const& candidates)
{
    JavaEnvironment env(global_vm);
    auto source = env.jstring_from_ak_string(source_language);
    auto jcandidates = jstring_array(env.get(), candidates);
    env.get()->CallVoidMethod(s_java_instance, s_translator_target_languages_method, static_cast<jlong>(request_id), source, jcandidates);
    env.get()->DeleteLocalRef(source);
    env.get()->DeleteLocalRef(jcandidates);
}

void AndroidApplication::translator_create_session(u64 session_id, String const& source_language, String const& target_language)
{
    JavaEnvironment env(global_vm);
    auto source = env.jstring_from_ak_string(source_language);
    auto target = env.jstring_from_ak_string(target_language);
    env.get()->CallVoidMethod(s_java_instance, s_translator_create_session_method, static_cast<jlong>(session_id), source, target);
    env.get()->DeleteLocalRef(source);
    env.get()->DeleteLocalRef(target);
}

void AndroidApplication::platform_authenticator_verify_user(u64 verification_id, String const& action)
{
    JavaEnvironment env(global_vm);
    auto jaction = jstring_from_utf16(env.get(), Utf16String::from_utf8(action));
    env.get()->CallVoidMethod(s_java_instance, s_verify_user_method, static_cast<jlong>(verification_id), jaction);
    env.get()->DeleteLocalRef(jaction);
}

void AndroidApplication::platform_authenticator_cancel_user_verification(u64 verification_id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_cancel_user_verification_method, static_cast<jlong>(verification_id));
}

void AndroidApplication::platform_authenticator_save_credentials(ByteString const& credentials_json)
{
    JavaEnvironment env(global_vm);
    auto* jni = env.get();
    auto bytes = jni->NewByteArray(static_cast<jsize>(credentials_json.length()));
    jni->SetByteArrayRegion(bytes, 0, static_cast<jsize>(credentials_json.length()), reinterpret_cast<jbyte const*>(credentials_json.characters()));
    jni->CallVoidMethod(s_java_instance, s_save_passkeys_method, bytes);
    jni->DeleteLocalRef(bytes);
}

void AndroidApplication::isolated_process_launcher_taken()
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_isolated_launcher_taken_method);
}

void AndroidApplication::translator_close_session(u64 session_id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_translator_close_session_method, static_cast<jlong>(session_id));
}

void AndroidApplication::translator_translate(u64 request_id, u64 session_id, Web::TranslationUnit const& unit)
{
    JavaEnvironment env(global_vm);
    auto* jni = env.get();
    auto count = static_cast<jsize>(unit.runs.size());
    auto string_class = jni->FindClass("java/lang/String");
    auto texts = jni->NewObjectArray(count, string_class, nullptr);
    auto tokens = jni->NewIntArray(count);
    auto keep = jni->NewBooleanArray(count);
    for (jsize i = 0; i < count; ++i) {
        auto const& run = unit.runs[i];
        auto text = jstring_from_utf16(jni, run.text);
        jni->SetObjectArrayElement(texts, i, text);
        jni->DeleteLocalRef(text);
        jint token = static_cast<jint>(run.token);
        jni->SetIntArrayRegion(tokens, i, 1, &token);
        jboolean keep_as_is = run.keep_as_is;
        jni->SetBooleanArrayRegion(keep, i, 1, &keep_as_is);
    }
    jni->CallVoidMethod(s_java_instance, s_translator_translate_method, static_cast<jlong>(request_id), static_cast<jlong>(session_id), texts, tokens, keep);
    jni->DeleteLocalRef(string_class);
    jni->DeleteLocalRef(texts);
    jni->DeleteLocalRef(tokens);
    jni->DeleteLocalRef(keep);
}

void AndroidApplication::translator_open_language_download_settings()
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_translator_open_settings_method);
}

void AndroidApplication::open_url_in_new_tab(String const& url, bool activate, bool is_private)
{
    JavaEnvironment env(global_vm);
    auto jurl = env.jstring_from_ak_string(url);
    env.get()->CallVoidMethod(s_java_instance, s_open_url_in_new_tab_method, jurl, activate, is_private);
    env.get()->DeleteLocalRef(jurl);
}

void AndroidApplication::set_clipboard_text(String const& text)
{
    JavaEnvironment env(global_vm);
    auto jtext = env.jstring_from_ak_string(text);
    env.get()->CallVoidMethod(s_java_instance, s_set_clipboard_text_method, jtext);
    env.get()->DeleteLocalRef(jtext);
}

String AndroidApplication::clipboard_text()
{
    JavaEnvironment env(global_vm);
    auto jtext = static_cast<jstring>(env.get()->CallObjectMethod(s_java_instance, s_clipboard_text_method));
    if (!jtext)
        return {};
    auto text = byte_string_from_jstring(env.get(), jtext);
    env.get()->DeleteLocalRef(jtext);
    return String::from_utf8_with_replacement_character(text);
}

void AndroidApplication::did_copy_image(ReadonlyBytes png)
{
    JavaEnvironment env(global_vm);
    auto* jni = env.get();
    auto bytes = jni->NewByteArray(static_cast<jsize>(png.size()));
    jni->SetByteArrayRegion(bytes, 0, static_cast<jsize>(png.size()), reinterpret_cast<jbyte const*>(png.data()));
    jni->CallVoidMethod(s_java_instance, s_did_copy_image_method, bytes);
    jni->DeleteLocalRef(bytes);
}

// Download states (WebView::FileDownloader::DownloadStatus), mirrored in DownloadCenter.kt. An unknown size or speed is -1.
void AndroidApplication::download_changed(Hub::DownloadState const& download, DownloadEvent event)
{
    JavaEnvironment env(global_vm);
    auto jurl = env.jstring_from_ak_string(download.url.to_string());
    auto jdestination = env.jstring_from_ak_string(String::from_utf8_with_replacement_character(download.destination));
    jstring jerror = download.error.has_value() ? env.jstring_from_ak_string(*download.error) : nullptr;
    auto total_size = download.total_size.has_value() ? static_cast<jlong>(*download.total_size) : -1;
    auto bytes_per_second = download.bytes_per_second.has_value() ? static_cast<jlong>(*download.bytes_per_second) : -1;
    env.get()->CallVoidMethod(s_java_instance, s_download_changed_method, static_cast<jint>(event),
        static_cast<jlong>(download.id), jurl, jdestination, static_cast<jint>(download.status),
        static_cast<jlong>(download.downloaded_size), total_size, download.is_private == WebView::IsPrivate::Yes, jerror,
        static_cast<jboolean>(download.can_resume), static_cast<jboolean>(download.can_retry), bytes_per_second,
        static_cast<jlong>(download.created_time.milliseconds_since_epoch()));
    env.get()->DeleteLocalRef(jurl);
    env.get()->DeleteLocalRef(jdestination);
    if (jerror)
        env.get()->DeleteLocalRef(jerror);
}

void AndroidApplication::download_removed(u64 id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_download_removed_method, static_cast<jlong>(id));
}

void AndroidApplication::did_upgrade_to_https(String const& host, bool is_private)
{
    JavaEnvironment env(global_vm);
    auto jhost = env.jstring_from_ak_string(host);
    env.get()->CallVoidMethod(s_java_instance, s_did_upgrade_to_https_method, jhost, static_cast<jboolean>(is_private));
    env.get()->DeleteLocalRef(jhost);
}

// The pixels of a bitmap as Java's ARGB ints, if it's no larger than maximum_size on either side.
static jintArray argb_pixels(JNIEnv* env, Gfx::Bitmap const& bitmap, int maximum_size)
{
    auto width = bitmap.width();
    auto height = bitmap.height();
    if (width <= 0 || height <= 0 || width > maximum_size || height > maximum_size)
        return nullptr;
    auto pixels = env->NewIntArray(width * height);
    auto* elements = env->GetIntArrayElements(pixels, nullptr);
    for (int y = 0; y < height; ++y) {
        for (int x = 0; x < width; ++x)
            elements[y * width + x] = static_cast<jint>(bitmap.get_pixel(x, y).value());
    }
    env->ReleaseIntArrayElements(pixels, elements, 0);
    return pixels;
}

void AndroidApplication::media_playing_changed(bool is_any_playing)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_media_playing_changed_method, static_cast<jboolean>(is_any_playing));
}

void AndroidApplication::media_session_changed(Optional<Web::MediaSession::MediaSessionState> const& state)
{
    JavaEnvironment env(global_vm);
    auto* jenv = env.get();
    if (!state.has_value()) {
        jenv->CallVoidMethod(s_java_instance, s_media_session_changed_method, JNI_FALSE, nullptr, nullptr, nullptr, nullptr, 0, 0, JNI_FALSE, -1ll, 0ll, 1.0f, 0);
        return;
    }

    jintArray artwork = nullptr;
    int artwork_width = 0;
    int artwork_height = 0;
    if (state->artwork) {
        artwork = argb_pixels(jenv, *state->artwork, Web::MediaSession::artwork_maximum_side);
        if (artwork) {
            artwork_width = state->artwork->width();
            artwork_height = state->artwork->height();
        }
    }

    auto playing = state->playback_state == Web::Bindings::MediaSessionPlaybackState::Playing;
    // Android takes the position at a time on its own clock, so this is the position now. Live streams have no end.
    jlong duration_ms = -1;
    jlong position_ms = 0;
    jfloat rate = 1.0f;
    if (state->position.has_value()) {
        auto const& position = *state->position;
        auto seconds = position.position;
        if (playing)
            seconds += (MonotonicTime::now().to_seconds_f64() - position.last_position_updated_time.to_seconds_f64()) * position.playback_rate;
        if (isfinite(position.duration) && position.duration >= 0) {
            duration_ms = static_cast<jlong>(position.duration * 1000);
            seconds = min(seconds, position.duration);
        }
        position_ms = static_cast<jlong>(max(seconds, 0.0) * 1000);
        rate = static_cast<jfloat>(position.playback_rate);
    }

    // Bit n is the action with the value n, as in LadybirdActivity.kt.
    jint actions = 0;
    for (auto action : state->supported_actions) {
        if (to_underlying(action) < 31)
            actions |= 1 << to_underlying(action);
    }

    auto title = env.jstring_from_ak_string(state->title);
    auto artist = env.jstring_from_ak_string(state->artist);
    auto album = env.jstring_from_ak_string(state->album);
    jenv->CallVoidMethod(s_java_instance, s_media_session_changed_method, JNI_TRUE, title, artist, album, artwork, artwork_width, artwork_height,
        static_cast<jboolean>(playing), duration_ms, position_ms, rate, actions);
    jenv->DeleteLocalRef(title);
    jenv->DeleteLocalRef(artist);
    jenv->DeleteLocalRef(album);
    if (artwork)
        jenv->DeleteLocalRef(artwork);
}

void AndroidApplication::geolocation_request(GeolocationRequest request, u64 id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_geolocation_request_method, static_cast<jint>(request), static_cast<jlong>(id));
}

void AndroidApplication::show_notification(u64 id, Optional<u64> replaces, Web::NotificationsAPI::NotificationData const& data, String const& attribution, Optional<Gfx::ShareableBitmap> const& icon)
{
    JavaEnvironment env(global_vm);
    auto* jenv = env.get();

    // The icon as ARGB pixels. A page picks its size, which Android shows small anyway.
    jintArray pixels = nullptr;
    int width = 0;
    int height = 0;
    if (icon.has_value() && icon->is_valid()) {
        pixels = argb_pixels(jenv, *icon->bitmap(), 512);
        if (pixels) {
            width = icon->bitmap()->width();
            height = icon->bitmap()->height();
        }
    }

    auto title = env.jstring_from_ak_string(data.title.to_utf8());
    auto body = env.jstring_from_ak_string(data.body.to_utf8());
    auto jattribution = env.jstring_from_ak_string(attribution);
    jint silent = data.silent.has_value() ? (*data.silent ? 1 : 0) : -1;
    jenv->CallVoidMethod(s_java_instance, s_show_notification_method, static_cast<jlong>(id), replaces.has_value() ? static_cast<jlong>(*replaces) : -1,
        title, body, jattribution, silent, static_cast<jboolean>(data.renotify), pixels, width, height);
    jenv->DeleteLocalRef(title);
    jenv->DeleteLocalRef(body);
    jenv->DeleteLocalRef(jattribution);
    if (pixels)
        jenv->DeleteLocalRef(pixels);
}

void AndroidApplication::request_capture_authorization(WebView::CaptureDevice device)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_request_capture_method, static_cast<jint>(device));
}

void AndroidApplication::make_default_browser()
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_make_default_browser_method);
}

void AndroidApplication::close_notification(u64 id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_close_notification_method, static_cast<jlong>(id));
}

void AndroidApplication::resolve_external_url_handler(u64 request_id, String const& url)
{
    JavaEnvironment env(global_vm);
    auto jurl = env.jstring_from_ak_string(url);
    env.get()->CallVoidMethod(s_java_instance, s_resolve_external_url_method, static_cast<jlong>(request_id), jurl);
    env.get()->DeleteLocalRef(jurl);
}

void AndroidApplication::launch_external_url(u64 handler_id, u64 request_id, String const& url)
{
    JavaEnvironment env(global_vm);
    auto jurl = env.jstring_from_ak_string(url);
    env.get()->CallVoidMethod(s_java_instance, s_launch_external_url_method, static_cast<jlong>(handler_id), static_cast<jlong>(request_id), jurl);
    env.get()->DeleteLocalRef(jurl);
}

void AndroidApplication::release_external_url_handler(u64 handler_id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_release_external_url_method, static_cast<jlong>(handler_id));
}

void AndroidApplication::request_external_url_confirmation(u64 view_id, u64 answer_id, String const& url, String const& initiator, String const& application_name, bool is_private)
{
    JavaEnvironment env(global_vm);
    auto jurl = env.jstring_from_ak_string(url);
    auto jinitiator = env.jstring_from_ak_string(initiator);
    auto jname = env.jstring_from_ak_string(application_name);
    env.get()->CallVoidMethod(s_java_instance, s_confirm_external_url_method, static_cast<jlong>(view_id), static_cast<jlong>(answer_id), jurl, jinitiator, jname, static_cast<jboolean>(is_private));
    env.get()->DeleteLocalRef(jurl);
    env.get()->DeleteLocalRef(jinitiator);
    env.get()->DeleteLocalRef(jname);
}

void AndroidApplication::offer_refused_external_url(u64 view_id, String const& url)
{
    JavaEnvironment env(global_vm);
    auto jurl = env.jstring_from_ak_string(url);
    env.get()->CallVoidMethod(s_java_instance, s_offer_refused_external_url_method, static_cast<jlong>(view_id), jurl);
    env.get()->DeleteLocalRef(jurl);
}

// NB: Kotlin shows each extension once, with what its button shows for any tab.
void AndroidApplication::extension_actions_changed(Vector<Hub::ExtensionAction> const& actions, bool has_loaded_extensions)
{
    JavaEnvironment env(global_vm);
    auto* jenv = env.get();
    Vector<String> ids;
    Vector<String> names;
    Vector<String> badges;
    for (auto const& action : actions) {
        ids.append(action.extension_id);
        names.append(action.display_name);
        badges.append(action.state.badge_text);
    }
    auto count = static_cast<jsize>(actions.size());
    auto jids = jstring_array(jenv, ids);
    auto jnames = jstring_array(jenv, names);
    auto jbadges = jstring_array(jenv, badges);
    auto jenabled = jenv->NewBooleanArray(count);
    auto jhas_options = jenv->NewBooleanArray(count);
    auto jruns_in_incognito = jenv->NewBooleanArray(count);
    auto object_class = jenv->FindClass("java/lang/Object");
    auto jicons = jenv->NewObjectArray(count, object_class, nullptr);
    jenv->DeleteLocalRef(object_class);
    auto jwidths = jenv->NewIntArray(count);
    auto jheights = jenv->NewIntArray(count);
    for (jsize i = 0; i < count; ++i) {
        auto const& action = actions[i];
        jboolean enabled = action.state.enabled;
        jboolean has_options = action.has_options_page;
        jenv->SetBooleanArrayRegion(jenabled, i, 1, &enabled);
        jenv->SetBooleanArrayRegion(jhas_options, i, 1, &has_options);
        jboolean runs_in_incognito = action.runs_in_private_windows;
        jenv->SetBooleanArrayRegion(jruns_in_incognito, i, 1, &runs_in_incognito);
        auto const& icon = action.state.icon;
        if (!icon.has_value() || !icon->is_valid())
            continue;
        if (auto pixels = argb_pixels(jenv, *icon->bitmap(), 256)) {
            jint width = icon->bitmap()->width();
            jint height = icon->bitmap()->height();
            jenv->SetObjectArrayElement(jicons, i, pixels);
            jenv->SetIntArrayRegion(jwidths, i, 1, &width);
            jenv->SetIntArrayRegion(jheights, i, 1, &height);
            jenv->DeleteLocalRef(pixels);
        }
    }
    jenv->CallVoidMethod(s_java_instance, s_extension_actions_changed_method, jids, jnames, jbadges, jenabled, jhas_options, jruns_in_incognito, jicons, jwidths, jheights, static_cast<jboolean>(has_loaded_extensions));
    for (jobject reference : { static_cast<jobject>(jids), static_cast<jobject>(jnames), static_cast<jobject>(jbadges), static_cast<jobject>(jenabled), static_cast<jobject>(jhas_options), static_cast<jobject>(jruns_in_incognito), static_cast<jobject>(jicons), static_cast<jobject>(jwidths), static_cast<jobject>(jheights) })
        jenv->DeleteLocalRef(reference);
}

void AndroidApplication::extension_popup_open(u64 view_id, u64 owner_view_id, String const& extension_name, Gfx::IntSize size)
{
    JavaEnvironment env(global_vm);
    auto jname = env.jstring_from_ak_string(extension_name);
    env.get()->CallVoidMethod(s_java_instance, s_extension_popup_open_method, static_cast<jlong>(view_id), static_cast<jlong>(owner_view_id), jname, size.width(), size.height());
    env.get()->DeleteLocalRef(jname);
}

void AndroidApplication::extension_popup_resize(u64 view_id, Gfx::IntSize size)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_extension_popup_resize_method, static_cast<jlong>(view_id), size.width(), size.height());
}

void AndroidApplication::extension_popup_show(u64 view_id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_extension_popup_show_method, static_cast<jlong>(view_id));
}

void AndroidApplication::extension_popup_close(u64 view_id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_extension_popup_close_method, static_cast<jlong>(view_id));
}

void AndroidApplication::extension_prompt(u64 request_id, bool is_install, String const& title, String const& message)
{
    JavaEnvironment env(global_vm);
    auto jtitle = env.jstring_from_ak_string(title);
    auto jmessage = env.jstring_from_ak_string(message);
    env.get()->CallVoidMethod(s_java_instance, s_extension_prompt_method, static_cast<jlong>(request_id), static_cast<jboolean>(is_install), jtitle, jmessage);
    env.get()->DeleteLocalRef(jtitle);
    env.get()->DeleteLocalRef(jmessage);
}

void AndroidApplication::extension_prompt_close(u64 request_id)
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_extension_prompt_close_method, static_cast<jlong>(request_id));
}

void AndroidApplication::extension_notice(String const& title, String const& text)
{
    JavaEnvironment env(global_vm);
    auto jtitle = env.jstring_from_ak_string(title);
    auto jtext = env.jstring_from_ak_string(text);
    env.get()->CallVoidMethod(s_java_instance, s_extension_notice_method, jtitle, jtext);
    env.get()->DeleteLocalRef(jtitle);
    env.get()->DeleteLocalRef(jtext);
}

void AndroidApplication::choose_extension_to_install()
{
    JavaEnvironment env(global_vm);
    env.get()->CallVoidMethod(s_java_instance, s_choose_extension_to_install_method);
}

// NB: Kotlin does what it can of the request and answers it with nativeWindowRequestDone().
void AndroidApplication::window_request(WebView::WindowRequest const& request)
{
    JavaEnvironment env(global_vm);
    auto view_id = request.view_id.has_value() ? static_cast<jlong>(*request.view_id) : -1;
    env.get()->CallVoidMethod(s_java_instance, s_window_request_method, static_cast<jlong>(request.id), static_cast<jint>(request.kind), view_id);
}

}

extern "C" JNIEXPORT jboolean JNICALL Java_org_serenityos_ladybird_LadybirdActivity_initNativeCode(JNIEnv*, jobject, jstring, jstring, jstring, jstring, jstring, jstring, jstring, jobject, jboolean);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_execMainEventLoop(JNIEnv*, jobject);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_setDarkMode(JNIEnv*, jobject, jboolean);
extern "C" JNIEXPORT jstring JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeSettingsJson(JNIEnv*, jobject);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeUpdateSettings(JNIEnv*, jobject, jstring);
extern "C" JNIEXPORT jstring JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeSitePermissionDecisions(JNIEnv*, jobject);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeSetSitePermissionDecision(JNIEnv*, jobject, jstring, jstring, jstring);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeClearBrowsingData(JNIEnv*, jobject, jlong, jboolean, jboolean, jboolean);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativePauseAllMedia(JNIEnv*, jobject, jboolean);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeSetUpgradesToHttps(JNIEnv*, jobject, jboolean);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeSetShowsCompositorLayers(JNIEnv*, jobject, jboolean);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeSetKeepsTimesOfShownFrames(JNIEnv*, jobject, jboolean);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeResumePausedMedia(JNIEnv*, jobject);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_DownloadCenter_nativeDownloadAction(JNIEnv*, jclass, jlong, jint);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeMediaSessionAction(JNIEnv*, jclass, jint, jdouble, jdouble);

extern "C" JNIEXPORT jboolean JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_initNativeCode(JNIEnv* env, jobject thiz, jstring native_library_dir, jstring resource_dir, jstring data_dir, jstring cache_dir, jstring downloads_dir, jstring certificates_path, jstring tag_name, jobject timer_service, jboolean dark_mode)
{
    // Android can destroy the activity and make it again in the same process, such as when the system's colors change.
    // The engine lives as long as the process does, and then talks to the new activity.
    if (s_java_instance)
        env->DeleteGlobalRef(s_java_instance);
    s_java_instance = env->NewGlobalRef(thiz);
    if (s_hub_connection)
        return true;

    auto native_library_directory = byte_string_from_jstring(env, native_library_dir);
    auto resource_directory = byte_string_from_jstring(env, resource_dir);
    auto data_directory = byte_string_from_jstring(env, data_dir);
    auto cache_directory = byte_string_from_jstring(env, cache_dir);

    // This was loaded before the environment was set up.
    AK::set_debug_enabled(getenv("LADYBIRD_DEBUG_LOG") != nullptr);
    AK::set_log_tag_name(byte_string_from_jstring(env, tag_name).characters());

    // Every helper process inherits these. An app has no home directory of its own, so the XDG directories point into
    // the app's data and cache directories, and the helpers find their libraries next to them in the APK.
    setenv("LADYBIRD_RESOURCE_ROOT", resource_directory.characters(), 1);
    setenv("HOME", data_directory.characters(), 1);
    setenv("XDG_CONFIG_HOME", ByteString::formatted("{}/config", data_directory).characters(), 1);
    setenv("XDG_DATA_HOME", ByteString::formatted("{}/data", data_directory).characters(), 1);
    setenv("XDG_STATE_HOME", ByteString::formatted("{}/state", data_directory).characters(), 1);
    setenv("XDG_CACHE_HOME", cache_directory.characters(), 1);
    setenv("XDG_RUNTIME_DIR", ByteString::formatted("{}/runtime", cache_directory).characters(), 1);
    setenv("TMPDIR", cache_directory.characters(), 1);
    setenv("XDG_DOWNLOAD_DIR", byte_string_from_jstring(env, downloads_dir).characters(), 1);
    setenv("LD_LIBRARY_PATH", native_library_directory.characters(), 1);
    (void)Core::System::mkdir(ByteString::formatted("{}/runtime", cache_directory), 0700);

    env->GetJavaVM(&global_vm);
    VERIFY(global_vm);

    jclass clazz = env->GetObjectClass(s_java_instance);
    VERIFY(clazz);
    s_schedule_event_loop_method = env->GetMethodID(clazz, "scheduleEventLoop", "()V");
    s_open_url_in_new_tab_method = env->GetMethodID(clazz, "openUrlInNewTabFromHub", "(Ljava/lang/String;ZZ)V");
    s_set_clipboard_text_method = env->GetMethodID(clazz, "setClipboardText", "(Ljava/lang/String;)V");
    s_clipboard_text_method = env->GetMethodID(clazz, "clipboardText", "()Ljava/lang/String;");
    s_did_copy_image_method = env->GetMethodID(clazz, "onCopiedImage", "([B)V");
    s_download_changed_method = env->GetMethodID(clazz, "onDownloadChanged", "(IJLjava/lang/String;Ljava/lang/String;IJJZLjava/lang/String;ZZJJ)V");
    s_download_removed_method = env->GetMethodID(clazz, "onDownloadRemoved", "(J)V");
    s_media_playing_changed_method = env->GetMethodID(clazz, "onMediaPlayingChanged", "(Z)V");
    s_media_session_changed_method = env->GetMethodID(clazz, "onMediaSessionChanged", "(ZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;[IIIZJJFI)V");
    s_did_upgrade_to_https_method = env->GetMethodID(clazz, "onUpgradedToHttps", "(Ljava/lang/String;Z)V");
    s_geolocation_request_method = env->GetMethodID(clazz, "onGeolocationRequest", "(IJ)V");
    s_location_authorization_method = env->GetMethodID(clazz, "locationAuthorization", "()I");
    s_show_notification_method = env->GetMethodID(clazz, "onShowNotification", "(JJLjava/lang/String;Ljava/lang/String;Ljava/lang/String;IZ[III)V");
    s_close_notification_method = env->GetMethodID(clazz, "onCloseNotification", "(J)V");
    VERIFY(s_media_playing_changed_method && s_media_session_changed_method && s_did_upgrade_to_https_method && s_geolocation_request_method && s_location_authorization_method);
    s_request_capture_method = env->GetMethodID(clazz, "onCaptureAuthorizationRequest", "(I)V");
    s_capture_authorization_method = env->GetMethodID(clazz, "captureAuthorization", "(I)I");
    s_make_default_browser_method = env->GetMethodID(clazz, "onMakeDefaultBrowserRequest", "()V");
    VERIFY(s_show_notification_method && s_close_notification_method && s_request_capture_method && s_capture_authorization_method && s_make_default_browser_method);
    s_resolve_external_url_method = env->GetMethodID(clazz, "onResolveExternalUrl", "(JLjava/lang/String;)V");
    s_launch_external_url_method = env->GetMethodID(clazz, "onLaunchExternalUrl", "(JJLjava/lang/String;)V");
    s_release_external_url_method = env->GetMethodID(clazz, "onReleaseExternalUrlHandler", "(J)V");
    s_confirm_external_url_method = env->GetMethodID(clazz, "onConfirmExternalUrl", "(JJLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)V");
    s_offer_refused_external_url_method = env->GetMethodID(clazz, "onOfferRefusedExternalUrl", "(JLjava/lang/String;)V");
    VERIFY(s_resolve_external_url_method && s_launch_external_url_method && s_release_external_url_method && s_confirm_external_url_method && s_offer_refused_external_url_method);
    s_extension_actions_changed_method = env->GetMethodID(clazz, "onExtensionActionsChanged", "([Ljava/lang/String;[Ljava/lang/String;[Ljava/lang/String;[Z[Z[Z[Ljava/lang/Object;[I[IZ)V");
    s_extension_popup_open_method = env->GetMethodID(clazz, "onExtensionPopupOpen", "(JJLjava/lang/String;II)V");
    s_extension_popup_resize_method = env->GetMethodID(clazz, "onExtensionPopupResize", "(JII)V");
    s_extension_popup_show_method = env->GetMethodID(clazz, "onExtensionPopupShow", "(J)V");
    s_extension_popup_close_method = env->GetMethodID(clazz, "onExtensionPopupClose", "(J)V");
    s_extension_prompt_method = env->GetMethodID(clazz, "onExtensionPrompt", "(JZLjava/lang/String;Ljava/lang/String;)V");
    s_extension_prompt_close_method = env->GetMethodID(clazz, "onExtensionPromptClose", "(J)V");
    s_extension_notice_method = env->GetMethodID(clazz, "onExtensionNotice", "(Ljava/lang/String;Ljava/lang/String;)V");
    s_choose_extension_to_install_method = env->GetMethodID(clazz, "onChooseExtensionToInstall", "()V");
    s_window_request_method = env->GetMethodID(clazz, "onWindowRequest", "(JIJ)V");
    VERIFY(s_extension_actions_changed_method && s_extension_popup_open_method && s_extension_popup_resize_method && s_extension_popup_show_method && s_extension_popup_close_method);
    VERIFY(s_extension_prompt_method && s_extension_prompt_close_method && s_extension_notice_method && s_choose_extension_to_install_method && s_window_request_method);
    s_translator_detect_language_method = env->GetMethodID(clazz, "onTranslatorDetectLanguage", "(JLjava/lang/String;Ljava/lang/String;)V");
    s_translator_target_languages_method = env->GetMethodID(clazz, "onTranslatorTargetLanguages", "(JLjava/lang/String;[Ljava/lang/String;)V");
    s_translator_create_session_method = env->GetMethodID(clazz, "onTranslatorCreateSession", "(JLjava/lang/String;Ljava/lang/String;)V");
    s_translator_close_session_method = env->GetMethodID(clazz, "onTranslatorCloseSession", "(J)V");
    s_translator_translate_method = env->GetMethodID(clazz, "onTranslatorTranslate", "(JJ[Ljava/lang/String;[I[Z)V");
    s_translator_open_settings_method = env->GetMethodID(clazz, "onTranslatorOpenSettings", "()V");
    s_has_translator_method = env->GetMethodID(clazz, "hasTranslator", "()Z");
    s_verify_user_method = env->GetMethodID(clazz, "onPasskeyVerifyUser", "(JLjava/lang/String;)V");
    s_cancel_user_verification_method = env->GetMethodID(clazz, "onPasskeyCancelUserVerification", "(J)V");
    s_save_passkeys_method = env->GetMethodID(clazz, "onPasskeysSave", "([B)V");
    s_isolated_launcher_taken_method = env->GetMethodID(clazz, "onIsolatedLauncherTaken", "()V");
    VERIFY(s_verify_user_method && s_cancel_user_verification_method && s_save_passkeys_method && s_isolated_launcher_taken_method);
    s_preferred_languages_method = env->GetMethodID(clazz, "preferredLanguages", "()[Ljava/lang/String;");
    VERIFY(s_translator_detect_language_method && s_translator_target_languages_method && s_translator_create_session_method && s_translator_close_session_method);
    VERIFY(s_translator_translate_method && s_translator_open_settings_method && s_has_translator_method && s_preferred_languages_method);
    VERIFY(s_schedule_event_loop_method && s_open_url_in_new_tab_method && s_set_clipboard_text_method && s_clipboard_text_method && s_download_changed_method && s_download_removed_method);
    env->DeleteLocalRef(clazz);

    // An activity before this one may have got this far, but failed to start the Hub.
    if (!s_main_event_loop) {
        auto* event_loop_manager = new Ladybird::ALooperEventLoopManager(env->NewGlobalRef(timer_service));
        event_loop_manager->on_did_post_event = [] {
            Ladybird::JavaEnvironment env(global_vm);
            env.get()->CallVoidMethod(s_java_instance, s_schedule_event_loop_method);
        };
        Core::EventLoopManager::install(*event_loop_manager);
        s_main_event_loop = make<Core::EventLoop>();
    }

    // The app runs as app_process, so the Ladybird binaries are found from the APK's native library directory instead.
    WebView::platform_init(native_library_directory);

    s_ui_info = {};
    s_ui_info.interface_color_scheme = dark_mode ? Web::CSS::PreferredColorScheme::Dark : Web::CSS::PreferredColorScheme::Light;
    s_ui_info.supports_private_browsing_windows = true;
    // The app reports how fast the finger moved as it lifted. The Compositor then scrolls on by the momentum of the flick
    // itself, in step with the display, so that no step has to come from here in time for its frame.
    s_ui_info.reports_scroll_momentum = false;
    // Pages and the boxes in them stretch past their edges under the finger and spring back, and a fling bounces off an
    // edge, as in Safari. The Compositor's flings glide on as Safari's do too.
    s_ui_info.scrolls_elastically = true;
    // The languages the user set up Android with, which pages aren't offered translation from.
    s_ui_info.preferred_languages = {};
    if (auto languages = static_cast<jobjectArray>(env->CallObjectMethod(s_java_instance, s_preferred_languages_method))) {
        for (jsize i = 0; i < env->GetArrayLength(languages); ++i) {
            auto language = static_cast<jstring>(env->GetObjectArrayElement(languages, i));
            s_ui_info.preferred_languages.append(string_from_jstring(env, language));
            env->DeleteLocalRef(language);
        }
        env->DeleteLocalRef(languages);
    }
    if (s_ui_info.preferred_languages.is_empty())
        s_ui_info.preferred_languages.append("en"_string);
    // The app's translator, which works on the device.
    s_ui_info.has_translator = env->CallBooleanMethod(s_java_instance, s_has_translator_method);
    // Android's location, which the app may ask the user for when a site has been allowed it.
    s_ui_info.has_location_source = true;
    // Android's microphone and camera, which the app asks the user for once a site they allowed one starts to capture.
    auto capture_authorization = [&](WebView::CaptureDevice device) {
        return static_cast<WebView::CaptureAuthorization>(env->CallIntMethod(s_java_instance, s_capture_authorization_method, static_cast<jint>(device)));
    };
    s_ui_info.microphone_authorization = capture_authorization(WebView::CaptureDevice::Microphone);
    s_ui_info.camera_authorization = capture_authorization(WebView::CaptureDevice::Camera);
    s_ui_info.location_authorization = static_cast<Core::GeolocationAuthorization>(env->CallIntMethod(s_java_instance, s_location_authorization_method));
    Ladybird::RemoteViewAndroid::set_websites_prefer_dark(dark_mode);

    Vector<ByteString> hub_arguments;
    if (auto certificates = byte_string_from_jstring(env, certificates_path); !certificates.is_empty())
        hub_arguments.append(ByteString::formatted("--certificate={}", certificates));

    auto connection = Ladybird::HubConnection::launch(native_library_directory, s_ui_info, move(hub_arguments));
    if (connection.is_error()) {
        warnln("Unable to start the Hub: {}", connection.error());
        return false;
    }
    s_hub_connection = connection.release_value();
    set_force_dark(dark_mode);
    // The downloads that the Hub has from the start: those it took up again, paused, from before the app last ended.
    // They are listed for the user to resume, cancel or remove, as any other.
    for (auto const& download : s_hub_connection->initial_state().downloads)
        Ladybird::AndroidApplication::download_changed(download, Ladybird::AndroidApplication::DownloadEvent::Existing);
    return true;
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_execMainEventLoop(JNIEnv*, jobject)
{
    if (s_main_event_loop)
        s_main_event_loop->pump(Core::EventLoop::WaitMode::PollForEvents);
}

// Pages follow the app's dark mode, as do the browser's own pages.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_setDarkMode(JNIEnv*, jobject, jboolean dark_mode)
{
    if (!s_hub_connection)
        return;
    auto color_scheme = dark_mode ? Web::CSS::PreferredColorScheme::Dark : Web::CSS::PreferredColorScheme::Light;
    if (s_ui_info.interface_color_scheme != color_scheme) {
        s_ui_info.interface_color_scheme = color_scheme;
        s_hub_connection->async_ui_info_changed(s_ui_info);
        set_force_dark(dark_mode);
    }
    Ladybird::RemoteViewAndroid::set_websites_prefer_dark(dark_mode);
}

// The engine's settings, which the Hub keeps, as JSON.
extern "C" JNIEXPORT jstring JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeSettingsJson(JNIEnv* env, jobject)
{
    ByteString json = s_hub_connection ? s_hub_connection->settings_json() : ByteString { "{}"sv };
    Ladybird::JavaEnvironment java { global_vm };
    (void)env;
    return java.jstring_from_ak_string(MUST(String::from_byte_string(json)));
}

// Changes to the engine's settings, as JSON with the members to change. The Hub merges them into its settings.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeUpdateSettings(JNIEnv* env, jobject, jstring changes)
{
    if (!s_hub_connection)
        return;
    s_hub_connection->async_update_settings(s_next_settings_change_id++, byte_string_from_jstring(env, changes));
}

// The sites that the user allowed or blocked a permission for, as JSON: [{ "origin", "permission", "decision" }].
extern "C" JNIEXPORT jstring JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeSitePermissionDecisions(JNIEnv*, jobject)
{
    ByteString json = s_hub_connection ? s_hub_connection->site_permission_decisions() : ByteString { "[]"sv };
    Ladybird::JavaEnvironment java { global_vm };
    return java.jstring_from_ak_string(MUST(String::from_byte_string(json)));
}

// An empty decision forgets the site's decision, so that it's asked again.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeSetSitePermissionDecision(JNIEnv* env, jobject, jstring origin, jstring permission, jstring decision)
{
    if (s_hub_connection)
        s_hub_connection->async_set_site_permission_decision(byte_string_from_jstring(env, origin), byte_string_from_jstring(env, permission), byte_string_from_jstring(env, decision));
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeClearBrowsingData(JNIEnv*, jobject, jlong since_milliseconds, jboolean history, jboolean cached_files, jboolean site_data)
{
    if (s_hub_connection)
        s_hub_connection->async_clear_browsing_data(since_milliseconds, history, cached_files, site_data);
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativePauseAllMedia(JNIEnv*, jobject, jboolean resume_later)
{
    if (s_hub_connection)
        s_hub_connection->async_media_pause_all(resume_later);
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeResumePausedMedia(JNIEnv*, jobject)
{
    if (s_hub_connection)
        s_hub_connection->async_media_resume_paused();
}

// What the user does to a download of the Hub, mirrored in DownloadCenter.kt.
enum class DownloadAction : jint {
    Pause,
    Resume,
    Cancel,
    Retry,
    Remove,
};

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_DownloadCenter_nativeDownloadAction(JNIEnv*, jclass, jlong jid, jint action)
{
    if (!s_hub_connection)
        return;
    auto id = static_cast<u64>(jid);
    switch (static_cast<DownloadAction>(action)) {
    case DownloadAction::Pause:
        s_hub_connection->async_pause_download(id);
        break;
    case DownloadAction::Resume:
        s_hub_connection->async_resume_download(id);
        break;
    case DownloadAction::Cancel:
        s_hub_connection->async_cancel_download(id);
        break;
    case DownloadAction::Retry:
        s_hub_connection->async_retry_download(id);
        break;
    case DownloadAction::Remove:
        s_hub_connection->async_remove_inactive_download(id);
        break;
    }
}

// An action from Android's media controls for what plays now. NaN stands for an offset or a time that isn't given.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeMediaSessionAction(JNIEnv*, jclass, jint action, jdouble seek_offset, jdouble seek_time)
{
    if (!s_hub_connection || action < 0 || action > to_underlying(Web::Bindings::MediaSessionAction::Voiceactivity))
        return;
    auto optional = [](double value) -> Optional<double> { return isnan(value) ? Optional<double> {} : value; };
    s_hub_connection->async_media_session_action(static_cast<Web::Bindings::MediaSessionAction>(action), optional(seek_offset), optional(seek_time), {});
}

extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeGeolocationAuthorizationChanged(JNIEnv*, jobject, jint);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeGeolocationPosition(JNIEnv*, jobject, jlong, jdoubleArray);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeGeolocationError(JNIEnv*, jobject, jlong, jint, jstring);

// Authorizations as Core::GeolocationAuthorization has them.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeGeolocationAuthorizationChanged(JNIEnv*, jobject, jint authorization)
{
    if (s_hub_connection)
        s_hub_connection->async_geolocation_authorization_changed(static_cast<Core::GeolocationAuthorization>(authorization));
}

// Latitude, longitude, accuracy, altitude, altitude accuracy, heading and speed, where NaN is a value Android doesn't have.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeGeolocationPosition(JNIEnv* env, jobject, jlong id, jdoubleArray values)
{
    if (!s_hub_connection || env->GetArrayLength(values) != 7)
        return;
    double v[7];
    env->GetDoubleArrayRegion(values, 0, 7, v);
    auto optional = [](double value) -> Optional<double> {
        if (__builtin_isnan(value))
            return {};
        return value;
    };
    Core::GeolocationCoordinates coordinates {
        .latitude = v[0],
        .longitude = v[1],
        .accuracy = v[2],
        .altitude = optional(v[3]),
        .altitude_accuracy = optional(v[4]),
        .heading = optional(v[5]),
        .speed = optional(v[6]),
    };
    s_hub_connection->async_geolocation_position(static_cast<u64>(id), coordinates);
}

// Error types as Core::GeolocationError::Type has them.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeGeolocationError(JNIEnv* env, jobject, jlong id, jint type, jstring message)
{
    if (!s_hub_connection)
        return;
    Core::GeolocationError error {
        .type = static_cast<Core::GeolocationError::Type>(type),
        .message = String::from_utf8_with_replacement_character(byte_string_from_jstring(env, message)),
    };
    s_hub_connection->async_geolocation_error(static_cast<u64>(id), error);
}

extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeNotificationEvent(JNIEnv*, jobject, jlong, jint);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeCaptureAuthorizationChanged(JNIEnv*, jobject, jint, jint);

// Devices and authorizations as WebView::CaptureDevice and WebView::CaptureAuthorization have them.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeCaptureAuthorizationChanged(JNIEnv*, jobject, jint device, jint authorization)
{
    if (s_hub_connection)
        s_hub_connection->async_capture_authorization_changed(static_cast<WebView::CaptureDevice>(device), static_cast<WebView::CaptureAuthorization>(authorization));
}

extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeDefaultBrowserStatusChanged(JNIEnv*, jobject, jint);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeDefaultBrowserMakeDefaultFinished(JNIEnv*, jobject, jboolean);

// Statuses as WebView::DefaultBrowserStatus has them.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeDefaultBrowserStatusChanged(JNIEnv*, jobject, jint status)
{
    if (s_hub_connection)
        s_hub_connection->async_default_browser_status_changed(static_cast<WebView::DefaultBrowserStatus>(status));
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeDefaultBrowserMakeDefaultFinished(JNIEnv*, jobject, jboolean failed)
{
    if (s_hub_connection)
        s_hub_connection->async_default_browser_make_default_finished(failed, {});
}

// What became of a notification, mirrored in SiteNotifications.kt.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeNotificationEvent(JNIEnv*, jobject, jlong id, jint event)
{
    if (!s_hub_connection)
        return;
    switch (event) {
    case 0:
        s_hub_connection->async_notification_shown(static_cast<u64>(id));
        break;
    case 1:
        s_hub_connection->async_notification_failed(static_cast<u64>(id));
        break;
    case 2:
        s_hub_connection->async_notification_clicked(static_cast<u64>(id));
        break;
    case 3:
        s_hub_connection->async_notification_closed(static_cast<u64>(id), true);
        break;
    }
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeSetUpgradesToHttps(JNIEnv*, jobject, jboolean upgrades)
{
    if (s_hub_connection)
        s_hub_connection->async_set_upgrades_to_https(upgrades);
}

// The developer tools have the compositor outline the layers of every page, and tell each view what it drew of them.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeSetShowsCompositorLayers(JNIEnv*, jobject, jboolean shows)
{
    if (s_hub_connection)
        s_hub_connection->async_set_shows_compositor_layers(shows);
}

// Has the views keep when the display shows their frames, for the frame rate overlay.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeSetKeepsTimesOfShownFrames(JNIEnv*, jobject, jboolean keeps)
{
    Ladybird::TimesOfShownFrames::set_kept(keeps);
}

// Whether the CPU tags memory, and the system lets processes use it.
extern "C" JNIEXPORT jboolean JNICALL Java_org_serenityos_ladybird_LadybirdActivity_00024Companion_nativeSupportsMemoryTagging(JNIEnv*, jobject);
extern "C" JNIEXPORT jboolean JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_00024Companion_nativeSupportsMemoryTagging(JNIEnv*, jobject)
{
#if defined(__aarch64__)
    static constexpr unsigned long hwcap2_mte = 1ul << 18;
    return (getauxval(AT_HWCAP2) & hwcap2_mte) != 0;
#else
    return false;
#endif
}

// Sets what the engine's processes find in their environment, before the Hub starts. Nothing removes it.
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_00024Companion_nativeSetEnvironment(JNIEnv*, jobject, jstring, jstring);
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_00024Companion_nativeSetEnvironment(JNIEnv* env, jobject, jstring name, jstring value)
{
    auto name_string = byte_string_from_jstring(env, name);
    if (value)
        setenv(name_string.characters(), byte_string_from_jstring(env, value).characters(), 1);
    else
        unsetenv(name_string.characters());
}

extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeExternalUrlHandlerResolved(JNIEnv*, jclass, jlong, jlong, jstring);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeExternalUrlLaunched(JNIEnv*, jclass, jlong, jboolean);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeAnswerView(JNIEnv*, jclass, jlong, jlong, jboolean);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeReportWindow(JNIEnv*, jclass, jlong, jboolean, jboolean, jboolean, jlongArray, jint, jint, jint);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeWindowRequestDone(JNIEnv*, jclass, jlong, jstring);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeExtensionActionClicked(JNIEnv*, jclass, jlong, jstring);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeOpenExtensionOptionsPage(JNIEnv*, jclass, jlong, jstring);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeExtensionPopupDidShow(JNIEnv*, jclass, jlong);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeExtensionPopupDismissed(JNIEnv*, jclass, jlong);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeInstallExtensionFromFile(JNIEnv*, jclass, jstring);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeAnswerExtensionPrompt(JNIEnv*, jclass, jlong, jboolean, jboolean);

// A negative handler means that no app opens the link.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeExternalUrlHandlerResolved(JNIEnv* env, jclass, jlong request_id, jlong handler_id, jstring application_name)
{
    if (!s_hub_connection)
        return;
    Optional<u64> handler;
    if (handler_id >= 0)
        handler = static_cast<u64>(handler_id);
    auto name = string_from_jstring(env, application_name);
    s_hub_connection->async_external_url_handler_resolved(static_cast<u64>(request_id), handler, move(name), false);
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeExternalUrlLaunched(JNIEnv*, jclass, jlong request_id, jboolean launched)
{
    if (s_hub_connection)
        s_hub_connection->async_external_url_launched(static_cast<u64>(request_id), launched);
}

extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeTranslatorLanguageDetected(JNIEnv*, jclass, jlong, jstring);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeTranslatorTargetLanguagesReady(JNIEnv*, jclass, jlong, jobjectArray, jobjectArray, jbooleanArray);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeTranslatorTranslationFinished(JNIEnv*, jclass, jlong, jobjectArray, jintArray, jbooleanArray);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeTranslatorLanguagesChanged(JNIEnv*, jclass);

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeTranslatorLanguageDetected(JNIEnv* env, jclass, jlong request_id, jstring language)
{
    if (!s_hub_connection)
        return;
    Optional<String> detected;
    if (language)
        detected = string_from_jstring(env, language);
    s_hub_connection->async_translator_language_detected(static_cast<u64>(request_id), move(detected));
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeTranslatorTargetLanguagesReady(JNIEnv* env, jclass, jlong request_id, jobjectArray languages, jobjectArray languages_to_download, jbooleanArray downloading)
{
    if (!s_hub_connection)
        return;
    Vector<WebView::Translator::TargetLanguage> targets;
    auto count = env->GetArrayLength(languages);
    auto* busy = env->GetBooleanArrayElements(downloading, nullptr);
    for (jsize i = 0; i < count; ++i) {
        auto language = static_cast<jstring>(env->GetObjectArrayElement(languages, i));
        WebView::Translator::TargetLanguage target;
        target.language = string_from_jstring(env, language);
        auto to_download = static_cast<jobjectArray>(env->GetObjectArrayElement(languages_to_download, i));
        for (jsize j = 0; j < env->GetArrayLength(to_download); ++j) {
            auto language_to_download = static_cast<jstring>(env->GetObjectArrayElement(to_download, j));
            target.languages_to_download.append(string_from_jstring(env, language_to_download));
            env->DeleteLocalRef(language_to_download);
        }
        target.needs_download = !target.languages_to_download.is_empty();
        target.downloading = busy[i];
        targets.append(move(target));
        env->DeleteLocalRef(to_download);
        env->DeleteLocalRef(language);
    }
    env->ReleaseBooleanArrayElements(downloading, busy, JNI_ABORT);
    s_hub_connection->async_translator_target_languages_ready(static_cast<u64>(request_id), move(targets));
}

// No texts means that the unit couldn't be translated.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeTranslatorTranslationFinished(JNIEnv* env, jclass, jlong request_id, jobjectArray texts, jintArray tokens, jbooleanArray keep_as_is)
{
    if (!s_hub_connection)
        return;
    Optional<Vector<Web::TranslationRun>> runs;
    if (texts) {
        runs = Vector<Web::TranslationRun> {};
        auto count = env->GetArrayLength(texts);
        auto* token_values = env->GetIntArrayElements(tokens, nullptr);
        auto* keep_values = env->GetBooleanArrayElements(keep_as_is, nullptr);
        for (jsize i = 0; i < count; ++i) {
            auto text = static_cast<jstring>(env->GetObjectArrayElement(texts, i));
            runs->append({ utf16_string_from_jstring(env, text), static_cast<u32>(token_values[i]), keep_values[i] != JNI_FALSE });
            env->DeleteLocalRef(text);
        }
        env->ReleaseIntArrayElements(tokens, token_values, JNI_ABORT);
        env->ReleaseBooleanArrayElements(keep_as_is, keep_values, JNI_ABORT);
    }
    s_hub_connection->async_translator_translation_finished(static_cast<u64>(request_id), move(runs));
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeTranslatorLanguagesChanged(JNIEnv*, jclass)
{
    if (s_hub_connection)
        s_hub_connection->async_translator_languages_changed();
}

extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativePasskeysState(JNIEnv*, jclass, jboolean, jbyteArray);
extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativePasskeyUserVerified(JNIEnv*, jclass, jlong, jboolean);

extern "C" JNIEXPORT void JNICALL Java_org_serenityos_ladybird_LadybirdActivity_nativeAddIsolatedLauncher(JNIEnv*, jclass, jint);

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeAddIsolatedLauncher(JNIEnv*, jclass, jint fd)
{
    Ladybird::HubConnection::give_isolated_process_launcher(fd);
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativePasskeysState(JNIEnv* env, jclass, jboolean can_verify_user, jbyteArray credentials_json)
{
    if (!s_hub_connection)
        return;
    Optional<ByteString> json;
    if (credentials_json) {
        auto length = env->GetArrayLength(credentials_json);
        auto bytes = env->GetByteArrayElements(credentials_json, nullptr);
        json = ByteString { reinterpret_cast<char const*>(bytes), static_cast<size_t>(length) };
        env->ReleaseByteArrayElements(credentials_json, bytes, JNI_ABORT);
    }
    s_hub_connection->async_platform_authenticator_set_state(can_verify_user, move(json));
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativePasskeyUserVerified(JNIEnv*, jclass, jlong verification_id, jboolean is_verified)
{
    if (s_hub_connection)
        s_hub_connection->async_platform_authenticator_user_verified(static_cast<u64>(verification_id), is_verified);
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeAnswerView(JNIEnv*, jclass, jlong view_id, jlong answer_id, jboolean answer)
{
    if (s_hub_connection)
        s_hub_connection->async_view_answer(static_cast<u64>(view_id), static_cast<u64>(answer_id), answer);
}

// The app's tabs, which it reports to the Hub as one window for its normal tabs and one for its incognito tabs, for the
// tabs API of extensions. A tab that shows no page has a view ID of -1.
extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeReportWindow(JNIEnv* env, jclass, jlong window_key, jboolean is_private, jboolean is_focused, jboolean is_closing, jlongArray view_ids, jint current_index, jint width, jint height)
{
    if (!s_hub_connection)
        return;
    WebView::WindowReport report;
    report.window_key = static_cast<u64>(window_key);
    report.is_private = is_private;
    report.is_focused = is_focused;
    report.is_closing = is_closing;
    report.state = WebView::WindowState::Maximized;
    report.bounds = { 0, 0, width, height };
    auto count = min(static_cast<size_t>(env->GetArrayLength(view_ids)), WebView::WindowReport::max_view_count);
    auto* ids = env->GetLongArrayElements(view_ids, nullptr);
    for (size_t i = 0; i < count; ++i)
        report.view_ids.append(ids[i] >= 0 ? Optional<u64> { static_cast<u64>(ids[i]) } : Optional<u64> {});
    env->ReleaseLongArrayElements(view_ids, ids, JNI_ABORT);
    if (current_index >= 0 && static_cast<size_t>(current_index) < count)
        report.current_index = static_cast<u32>(current_index);
    s_hub_connection->async_window_did_report(report);
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeWindowRequestDone(JNIEnv* env, jclass, jlong request_id, jstring error)
{
    if (!s_hub_connection)
        return;
    Optional<String> message;
    if (error)
        message = string_from_jstring(env, error);
    s_hub_connection->async_window_request_done(static_cast<u64>(request_id), message, {});
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeExtensionActionClicked(JNIEnv* env, jclass, jlong owner_view_id, jstring extension_id)
{
    if (s_hub_connection)
        s_hub_connection->async_extension_action_clicked(static_cast<u64>(owner_view_id), string_from_jstring(env, extension_id), false);
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeOpenExtensionOptionsPage(JNIEnv* env, jclass, jlong owner_view_id, jstring extension_id)
{
    if (s_hub_connection)
        s_hub_connection->async_open_extension_options_page(static_cast<u64>(owner_view_id), string_from_jstring(env, extension_id));
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeExtensionPopupDidShow(JNIEnv*, jclass, jlong view_id)
{
    if (s_hub_connection)
        s_hub_connection->async_extension_popup_did_show(static_cast<u64>(view_id));
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeExtensionPopupDismissed(JNIEnv*, jclass, jlong view_id)
{
    if (s_hub_connection)
        s_hub_connection->async_extension_popup_dismissed(static_cast<u64>(view_id));
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeInstallExtensionFromFile(JNIEnv* env, jclass, jstring path)
{
    if (s_hub_connection)
        s_hub_connection->async_install_extension_from_file(string_from_jstring(env, path).to_byte_string());
}

extern "C" JNIEXPORT void JNICALL
Java_org_serenityos_ladybird_LadybirdActivity_nativeAnswerExtensionPrompt(JNIEnv*, jclass, jlong request_id, jboolean is_install, jboolean accepted)
{
    if (!s_hub_connection)
        return;
    if (is_install)
        s_hub_connection->async_answer_extension_install(static_cast<u64>(request_id), accepted);
    else
        s_hub_connection->async_answer_extension_permission_prompt(static_cast<u64>(request_id), accepted);
}
