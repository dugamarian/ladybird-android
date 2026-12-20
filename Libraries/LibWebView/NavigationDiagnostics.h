/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebView/Export.h>

// A temporary record of how a sign-in moves between sites, tabs and apps, for a problem that can only be reproduced on
// a phone. The Android app turns it on in its settings, by creating the file that is_enabled() looks for, and exports
// it together with its own record.
//
// It names hosts, methods, statuses, stages and decisions. It never records a cookie, a header, a request body, a
// query or fragment value, a path parameter (such as a session identifier) or a path segment that looks like an
// identifier. describe_url() is the only way a URL goes into the record.
namespace WebView::NavigationDiagnostics {

WEBVIEW_API bool is_enabled();

// Appends a line: the time, the view, the stage and the message. Tabs and line breaks in the message become spaces.
WEBVIEW_API void record(Optional<u64> view_id, StringView stage, StringView message);

WEBVIEW_API String describe_url(URL::URL const&);
WEBVIEW_API String describe_origin(URL::Origin const&);
WEBVIEW_API String describe_origin(Optional<URL::Origin> const&);

// For a console message: keeps the words that explain an error, and replaces quoted text, addresses, long numbers and
// anything shaped like a token.
WEBVIEW_API String describe_message(StringView);

// For a document's DOM tree, as WebContent dumps it for the inspector: how many forms it has and how each would
// submit, which of the field names that sign-in protocols use it holds, and whether a script or the body's onload
// handler submits a form. Never a value, a text or any other field name.
WEBVIEW_API String describe_dom_tree(JsonObject const& dom_tree, URL::URL const& document_url);

}
