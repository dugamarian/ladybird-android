/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <Hub/ConnectionFromUI.h>
#include <Hub/PlatformAuthenticatorInUI.h>
#include <LibCore/EventLoop.h>

namespace Hub {

// The credentials that the UI gave, which the Hub keeps while it runs. Nothing until the UI gave them.
static Optional<Vector<WebView::PublicKeyCredentialSource>> s_platform_credentials;
static bool s_platform_can_verify_user = false;
static PlatformAuthenticatorInUI* s_platform_authenticator = nullptr;

static JsonObject credential_to_json(WebView::PublicKeyCredentialSource const& credential)
{
    JsonObject object;
    object.set("id"sv, MUST(encode_base64url(credential.id, AK::OmitPadding::Yes)));
    object.set("rpId"sv, credential.rp_id);
    object.set("privateKey"sv, MUST(encode_base64url(credential.private_key, AK::OmitPadding::Yes)));
    if (credential.user_handle.has_value())
        object.set("userHandle"sv, MUST(encode_base64url(*credential.user_handle, AK::OmitPadding::Yes)));
    object.set("isResidentCredential"sv, credential.is_resident_credential);
    object.set("signCount"sv, credential.sign_count.value_or(0));
    if (credential.user_name.has_value())
        object.set("userName"sv, credential.user_name->to_utf8());
    if (credential.user_display_name.has_value())
        object.set("userDisplayName"sv, credential.user_display_name->to_utf8());
    if (credential.creation_time.has_value())
        object.set("creationTime"sv, credential.creation_time->milliseconds_since_epoch());
    if (credential.last_used_time.has_value())
        object.set("lastUsedTime"sv, credential.last_used_time->milliseconds_since_epoch());
    return object;
}

static Optional<WebView::PublicKeyCredentialSource> credential_from_json(JsonObject const& object)
{
    auto decode_member = [&](StringView key) -> Optional<ByteBuffer> {
        auto encoded = object.get_string(key);
        if (!encoded.has_value())
            return {};
        auto decoded = decode_base64url(*encoded);
        if (decoded.is_error())
            return {};
        return decoded.release_value();
    };
    auto utf16_member = [&](StringView key) -> Optional<Utf16String> {
        if (auto string = object.get_string(key); string.has_value())
            return Utf16String::from_utf8(*string);
        return {};
    };
    auto time_member = [&](StringView key) -> Optional<UnixDateTime> {
        if (auto milliseconds = object.get_i64(key); milliseconds.has_value())
            return UnixDateTime::from_milliseconds_since_epoch(*milliseconds);
        return {};
    };

    auto id = decode_member("id"sv);
    auto rp_id = object.get_string("rpId"sv);
    auto private_key = decode_member("privateKey"sv);
    if (!id.has_value() || id->is_empty() || !rp_id.has_value() || !private_key.has_value())
        return {};
    return WebView::PublicKeyCredentialSource {
        .id = id.release_value(),
        .private_key = private_key.release_value(),
        .rp_id = *rp_id,
        .user_handle = decode_member("userHandle"sv),
        .is_resident_credential = object.get_bool("isResidentCredential"sv).value_or(false),
        .sign_count = object.get_u32("signCount"sv).value_or(0),
        .backup_eligibility = false,
        .backup_state = false,
        .user_name = utf16_member("userName"sv),
        .user_display_name = utf16_member("userDisplayName"sv),
        .creation_time = time_member("creationTime"sv),
        .last_used_time = time_member("lastUsedTime"sv),
    };
}

static Optional<Vector<WebView::PublicKeyCredentialSource>> parse_credentials(StringView json)
{
    auto value = JsonValue::from_string(json);
    if (value.is_error() || !value.value().is_array())
        return {};
    Vector<WebView::PublicKeyCredentialSource> credentials;
    for (auto const& item : value.value().as_array().values()) {
        if (!item.is_object())
            continue;
        if (auto credential = credential_from_json(item.as_object()); credential.has_value())
            credentials.append(credential.release_value());
    }
    return credentials;
}

PlatformAuthenticatorInUI::PlatformAuthenticatorInUI()
{
    s_platform_authenticator = this;
}

PlatformAuthenticatorInUI::~PlatformAuthenticatorInUI()
{
    s_platform_authenticator = nullptr;
}

PlatformAuthenticatorInUI* PlatformAuthenticatorInUI::the()
{
    return s_platform_authenticator;
}

void PlatformAuthenticatorInUI::set_state(bool can_verify_user, Optional<ByteString> credentials_json)
{
    s_platform_can_verify_user = can_verify_user;
    if (!s_platform_credentials.has_value() && credentials_json.has_value())
        s_platform_credentials = parse_credentials(*credentials_json);
}

bool PlatformAuthenticatorInUI::can_verify_user()
{
    return s_platform_can_verify_user && ConnectionFromUI::the();
}

u64 PlatformAuthenticatorInUI::verify_user(String const& action, RequestPin, Function<void(bool)> on_complete)
{
    // NB: The user answers one prompt at a time. A page in another tab does not get to take away the prompt that the
    //     user is looking at, so a new user verification fails while one is open.
    auto* ui = ConnectionFromUI::the();
    if (m_open_verification_id != 0 || !ui) {
        Core::EventLoop::current().deferred_invoke([on_complete = move(on_complete)] mutable {
            on_complete(false);
        });
        return 0;
    }
    m_open_verification_id = m_next_verification_id++;
    m_on_verified = move(on_complete);
    ui->send<Messages::HubClient::PlatformAuthenticatorVerifyUser>(m_open_verification_id, action);
    return m_open_verification_id;
}

void PlatformAuthenticatorInUI::did_verify_user(u64 verification_id, bool is_verified)
{
    if (verification_id == 0 || verification_id != m_open_verification_id)
        return;
    m_open_verification_id = 0;
    if (auto on_verified = move(m_on_verified))
        on_verified(is_verified);
}

void PlatformAuthenticatorInUI::cancel_user_verification(u64 user_verification_id)
{
    if (user_verification_id == 0 || user_verification_id != m_open_verification_id)
        return;
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PlatformAuthenticatorCancelUserVerification>(user_verification_id);
    did_verify_user(user_verification_id, false);
}

Optional<Vector<WebView::PublicKeyCredentialSource>> PlatformAuthenticatorInUI::load_credentials()
{
    if (!s_platform_credentials.has_value())
        return {};
    return *s_platform_credentials;
}

bool PlatformAuthenticatorInUI::store_credential(WebView::PublicKeyCredentialSource const& credential)
{
    // NB: Before the UI gave its credentials, saving the new one alone would lose the others.
    if (!s_platform_credentials.has_value() || !ConnectionFromUI::the())
        return false;
    s_platform_credentials->remove_all_matching([&](auto const& stored) { return stored.id == credential.id; });
    s_platform_credentials->append(credential);
    save_credentials();
    return true;
}

void PlatformAuthenticatorInUI::update_credential(WebView::PublicKeyCredentialSource const& credential)
{
    if (!s_platform_credentials.has_value())
        return;
    for (auto& stored : *s_platform_credentials) {
        if (stored.id == credential.id) {
            stored = credential;
            save_credentials();
            return;
        }
    }
}

bool PlatformAuthenticatorInUI::remove_credential(ReadonlyBytes credential_id)
{
    if (!s_platform_credentials.has_value() || !ConnectionFromUI::the())
        return false;
    auto removed = s_platform_credentials->remove_all_matching([&](auto const& stored) { return stored.id.bytes() == credential_id; });
    if (removed)
        save_credentials();
    return true;
}

void PlatformAuthenticatorInUI::save_credentials()
{
    JsonArray array;
    for (auto const& credential : *s_platform_credentials)
        array.must_append(credential_to_json(credential));
    if (auto* ui = ConnectionFromUI::the())
        ui->send<Messages::HubClient::PlatformAuthenticatorSaveCredentials>(array.serialized().to_byte_string());
}

}
