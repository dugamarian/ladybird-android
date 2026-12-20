/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWebView/ExternalURLHandler.h>

namespace WebView {

static constexpr Array denied_schemes {
    "afp"sv,
    "data"sv,
    "disk"sv,
    "disks"sv,
    "file"sv,
    "hcp"sv,
    "ie.http"sv,
    "javascript"sv,
    "mk"sv,
    "ms-help"sv,
    "nntp"sv,
    "res"sv,
    "shell"sv,
    "vbscript"sv,
    "view-source"sv,
    "vnd.ms.radio"sv,
};

bool ExternalURLRequestPolicy::is_denied_scheme(StringView scheme)
{
    // Block all single-letter schemes.
    if (scheme.length() == 1)
        return true;
    // WebExtension URLs belong to the browser alone.
    if (URL::is_extension_scheme(scheme))
        return true;
    return denied_schemes.contains_slow(scheme);
}

static constexpr auto request_allowance_lifetime = AK::Duration::from_seconds(5);
static constexpr auto authentication_return_lifetime = AK::Duration::from_seconds(15);

bool ExternalURLRequestPolicy::has_authentication_return(MonotonicTime now) const
{
    return m_request_allowance.has_value()
        && m_request_allowance->source == ExternalURLRequestSource::AuthenticationReturn
        && now - m_request_allowance->granted_at <= authentication_return_lifetime;
}

void ExternalURLRequestPolicy::cancel_authentication_return()
{
    if (m_request_allowance.has_value() && m_request_allowance->source == ExternalURLRequestSource::AuthenticationReturn)
        m_request_allowance.clear();
}

ExternalURLAction ExternalURLRequestPolicy::decide(URL::URL const& url, bool has_transient_activation, MonotonicTime now, bool is_top_level_navigation)
{
    if (is_denied_scheme(url.scheme()))
        return ExternalURLAction::Block;

    if (!m_request_allowance.has_value())
        return ExternalURLAction::Block;

    if (m_request_allowance->source == ExternalURLRequestSource::AuthenticationReturn)
        return is_top_level_navigation && has_authentication_return(now) ? ExternalURLAction::Prompt : ExternalURLAction::Block;

    if (now - m_request_allowance->granted_at > request_allowance_lifetime) {
        m_request_allowance.clear();
        return ExternalURLAction::Block;
    }

    if (m_request_allowance->source == ExternalURLRequestSource::BrowserUI
        && m_request_allowance->expected_url != url)
        return ExternalURLAction::Block;

    // Don't prompt when the user activated a mailto: link. This matches other browsers.
    if (url.scheme() == "mailto"sv
        && (has_transient_activation || m_request_allowance->source == ExternalURLRequestSource::BrowserUI))
        return ExternalURLAction::Launch;

    return ExternalURLAction::Prompt;
}

bool ExternalURLRequestPolicy::has_page_request_allowance(MonotonicTime now) const
{
    return m_request_allowance.has_value()
        && m_request_allowance->source == ExternalURLRequestSource::Page
        && now - m_request_allowance->granted_at <= request_allowance_lifetime;
}

Optional<ExternalURLRequestSource> ExternalURLRequestPolicy::take_request_allowance()
{
    if (!m_request_allowance.has_value())
        return {};
    return m_request_allowance.release_value().source;
}

String ExternalURLRequestPolicy::describe_state(MonotonicTime now) const
{
    if (!m_request_allowance.has_value())
        return "allowance=none"_string;
    StringView source;
    switch (m_request_allowance->source) {
    case ExternalURLRequestSource::Page:
        source = "page-input"sv;
        break;
    case ExternalURLRequestSource::BrowserUI:
        source = "browser-ui"sv;
        break;
    case ExternalURLRequestSource::AuthenticationReturn:
        source = "authentication-return"sv;
        break;
    }
    auto age = now - m_request_allowance->granted_at;
    auto lifetime = m_request_allowance->source == ExternalURLRequestSource::AuthenticationReturn ? authentication_return_lifetime : request_allowance_lifetime;
    return MUST(String::formatted("allowance={} age-ms={} expired={} documents={}", source, age.to_milliseconds(), age > lifetime ? "yes"sv : "no"sv, m_request_allowance->documents_loaded));
}

void ExternalURLRequestPolicy::clear_page_request_allowance(MonotonicTime now, bool changed_document)
{
    if (!m_request_allowance.has_value() || m_request_allowance->source == ExternalURLRequestSource::BrowserUI)
        return;

    // A sign-in can load the IdP, a SAML form and the requesting site's callback page.
    // A history update in one of them isn't another document. Never extend the deadline.
    if (m_request_allowance->source == ExternalURLRequestSource::AuthenticationReturn) {
        if (!has_authentication_return(now) || (changed_document && ++m_request_allowance->documents_loaded > 3))
            m_request_allowance.clear();
        return;
    }

    // NB: A link the user taps can lead to a page that hands them on to an app, as wa.me and many "open in the app"
    //     links do, by a script or a meta refresh. That page gets the tap's allowance once, and as long again to use
    //     it, as other browsers let such a redirect go on; it still only ever prompts, as it has no activation.
    if (!m_request_allowance->documents_loaded && now - m_request_allowance->granted_at <= request_allowance_lifetime) {
        ++m_request_allowance->documents_loaded;
        m_request_allowance->granted_at = now;
        return;
    }
    m_request_allowance.clear();
}

}
