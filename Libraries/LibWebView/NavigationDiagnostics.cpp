/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/Array.h>
#include <AK/Atomic.h>
#include <AK/ByteString.h>
#include <AK/CharacterTypes.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/Mutex.h>
#include <AK/StringBuilder.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibURL/Parser.h>
#include <LibWebView/NavigationDiagnostics.h>

namespace WebView::NavigationDiagnostics {

static constexpr u64 maximum_log_size = 2 * MiB;
static constexpr size_t maximum_stage_length = 48;
static constexpr size_t maximum_message_length = 900;
static constexpr size_t maximum_path_segments = 12;
static constexpr size_t maximum_query_parameters = 16;
static constexpr i64 enabled_check_interval_ms = 1000;

static ByteString const& directory_path()
{
    static ByteString const path = ByteString::formatted("{}/navigation-diagnostics", Core::StandardPaths::cache_directory());
    return path;
}

static ByteString const& enabled_flag_path()
{
    static ByteString const path = ByteString::formatted("{}/enabled", directory_path());
    return path;
}

static ByteString const& log_path()
{
    static ByteString const path = ByteString::formatted("{}/engine.log", directory_path());
    return path;
}

static ByteString const& rotated_log_path()
{
    static ByteString const path = ByteString::formatted("{}/engine.log.1", directory_path());
    return path;
}

static Atomic<bool> s_enabled { false };
static Atomic<i64> s_last_enabled_check_ms { -enabled_check_interval_ms };
static Mutex s_write_mutex;

bool is_enabled()
{
    auto now = MonotonicTime::now().milliseconds();
    auto last_check = s_last_enabled_check_ms.load(AK::MemoryOrder::memory_order_relaxed);
    if (now - last_check >= enabled_check_interval_ms || now < last_check) {
        s_last_enabled_check_ms.store(now, AK::MemoryOrder::memory_order_relaxed);
        s_enabled.store(FileSystem::exists(enabled_flag_path()), AK::MemoryOrder::memory_order_relaxed);
    }
    return s_enabled.load(AK::MemoryOrder::memory_order_relaxed);
}

static void append_single_line(StringBuilder& builder, StringView text, size_t maximum_length)
{
    auto bytes = text.bytes();
    size_t end = bytes.size();
    bool truncated = false;
    if (end > maximum_length) {
        // Cut before a whole UTF-8 sequence, so the record stays valid text.
        end = maximum_length;
        while (end > 0 && (bytes[end] & 0xC0) == 0x80)
            --end;
        truncated = true;
    }
    for (size_t i = 0; i < end; ++i) {
        auto byte = bytes[i];
        if (byte == '\t' || byte == '\n' || byte == '\r')
            byte = ' ';
        else if (byte < 0x20 || byte == 0x7f)
            byte = '?';
        builder.append(static_cast<char>(byte));
    }
    if (truncated)
        builder.append("..."sv);
}

static ErrorOr<void> append_to_log(StringView line)
{
    TRY(Core::Directory::create(directory_path(), Core::Directory::CreateDirectories::Yes));

    if (auto size = FileSystem::size_from_stat(log_path()); !size.is_error() && size.value() > maximum_log_size)
        TRY(Core::System::rename(log_path(), rotated_log_path()));

    auto file = TRY(Core::File::open(log_path(), Core::File::OpenMode::Write | Core::File::OpenMode::Append, 0600));
    TRY(file->write_until_depleted(line.bytes()));
    return {};
}

void record(Optional<u64> view_id, StringView stage, StringView message)
{
    if (!is_enabled())
        return;

    StringBuilder stage_builder;
    append_single_line(stage_builder, stage, maximum_stage_length);
    StringBuilder message_builder;
    append_single_line(message_builder, message, maximum_message_length);

    StringBuilder line;
    line.appendff("{}\tengine\t", UnixDateTime::now().milliseconds_since_epoch());
    if (view_id.has_value())
        line.appendff("{}", *view_id);
    else
        line.append('-');
    line.append('\t');
    line.append(stage_builder.string_view());
    line.append('\t');
    line.append(message_builder.string_view());
    line.append('\n');

    MutexLocker locker(s_write_mutex);
    // A record that cannot be written is dropped: diagnostics must never change how a page loads.
    (void)append_to_log(line.string_view());
}

static bool is_unreserved_character(u32 code_point)
{
    return is_ascii_alphanumeric(code_point) || code_point == '-' || code_point == '.' || code_point == '_' || code_point == '~';
}

// A name such as a path segment, a parameter name or an app package: short, plain and not shaped like an identifier,
// a token or a number.
static bool is_plain_name(StringView text, size_t maximum_length)
{
    if (text.is_empty() || text.length() > maximum_length)
        return false;

    size_t digits = 0;
    size_t hex_digits = 0;
    size_t case_changes = 0;
    enum class LetterCase : u8 {
        None,
        Upper,
        Lower,
    };
    auto previous_case = LetterCase::None;
    bool has_separator = false;
    for (auto byte : text.bytes()) {
        if (!is_unreserved_character(byte))
            return false;
        if (is_ascii_digit(byte))
            ++digits;
        if (is_ascii_hex_digit(byte))
            ++hex_digits;
        if (is_ascii_alpha(byte)) {
            auto letter_case = is_ascii_upper_alpha(byte) ? LetterCase::Upper : LetterCase::Lower;
            if (previous_case != LetterCase::None && letter_case != previous_case)
                ++case_changes;
            previous_case = letter_case;
        }
        if (byte == '-' || byte == '.' || byte == '_' || byte == '~')
            has_separator = true;
    }

    if (digits > 3)
        return false;
    // Hexadecimal identifiers.
    if (text.length() >= 12 && hex_digits == text.length())
        return false;
    // Random mixed-case strings, such as base64 tokens, change case far more often than words written in camel case,
    // such as SAMLResponse or ChooseLoginMethod.
    if (text.length() >= 12 && case_changes * 10 > text.length() * 4)
        return false;
    if (text.length() >= 24 && !has_separator)
        return false;
    return true;
}

static bool is_flow_execution_key(StringView value)
{
    // A web flow step such as "e1s1": the conversation and step numbers, not a secret.
    if (value.length() < 4 || value.length() > 8 || value[0] != 'e')
        return false;
    auto step_separator = value.find('s');
    if (!step_separator.has_value() || *step_separator < 2 || *step_separator + 1 >= value.length())
        return false;
    for (size_t i = 1; i < value.length(); ++i) {
        if (i == *step_separator)
            continue;
        if (!is_ascii_digit(value[i]))
            return false;
    }
    return true;
}

static bool may_record_query_value(StringView name, StringView value)
{
    if (name == "execution"sv)
        return is_flow_execution_key(value);
    if (name == "_eventId"sv)
        return is_plain_name(value, 32);
    return false;
}

static void append_sanitized_path_segment(StringBuilder& builder, StringView segment)
{
    // Path parameters, such as ";jsessionid=...", keep only their names.
    auto parameter_start = segment.find(';');
    auto name = parameter_start.has_value() ? segment.substring_view(0, *parameter_start) : segment;

    if (is_plain_name(name, 32))
        builder.append(name);
    else if (!name.is_empty())
        builder.append("<redacted>"sv);

    if (!parameter_start.has_value())
        return;

    auto parameters = segment.substring_view(*parameter_start + 1);
    for (auto parameter : parameters.split_view(';', SplitBehavior::KeepEmpty)) {
        builder.append(';');
        auto equals = parameter.find('=');
        auto parameter_name = equals.has_value() ? parameter.substring_view(0, *equals) : parameter;
        if (is_plain_name(parameter_name, 32))
            builder.append(parameter_name);
        else if (!parameter_name.is_empty())
            builder.append("<name>"sv);
        if (equals.has_value())
            builder.append(parameter.length() > *equals + 1 ? "=<redacted>"sv : "="sv);
    }
}

static void append_sanitized_path(StringBuilder& builder, StringView path)
{
    if (path.is_empty())
        return;

    size_t index = 0;
    for (auto segment : path.split_view('/', SplitBehavior::KeepEmpty)) {
        if (index == maximum_path_segments) {
            builder.append("/..."sv);
            return;
        }
        if (index != 0)
            builder.append('/');
        append_sanitized_path_segment(builder, segment);
        ++index;
    }
}

static void append_sanitized_query(StringBuilder& builder, StringView query)
{
    builder.append('?');
    size_t index = 0;
    for (auto parameter : query.split_view('&', SplitBehavior::Nothing)) {
        if (index == maximum_query_parameters) {
            builder.append("&..."sv);
            return;
        }
        if (index != 0)
            builder.append('&');
        ++index;

        auto equals = parameter.find('=');
        auto name = equals.has_value() ? parameter.substring_view(0, *equals) : parameter;
        auto value = equals.has_value() ? parameter.substring_view(*equals + 1) : StringView {};
        if (is_plain_name(name, 40))
            builder.append(name);
        else
            builder.append("<name>"sv);

        if (!equals.has_value())
            continue;
        builder.append('=');
        if (value.is_empty())
            continue;
        if (is_plain_name(name, 40) && may_record_query_value(name, value))
            builder.append(value);
        else
            builder.append('*');
    }
}

static void append_intent_details(StringBuilder& builder, StringView fragment)
{
    // intent://host/path#Intent;scheme=...;package=...;S.browser_fallback_url=...;end
    if (!fragment.starts_with("Intent;"sv)) {
        builder.append("#*"sv);
        return;
    }
    builder.append("#Intent"sv);
    for (auto part : fragment.substring_view(7).split_view(';', SplitBehavior::Nothing)) {
        if (part == "end"sv)
            continue;
        auto equals = part.find('=');
        auto name = equals.has_value() ? part.substring_view(0, *equals) : part;
        auto value = equals.has_value() ? part.substring_view(*equals + 1) : StringView {};
        builder.append(';');
        if (!is_plain_name(name, 40)) {
            builder.append("<name>"sv);
            continue;
        }
        builder.append(name);
        if (!equals.has_value())
            continue;
        builder.append('=');
        bool is_app_name = name == "package"sv || name == "scheme"sv || name == "action"sv || name == "component"sv;
        if (is_app_name && value.length() <= 120 && all_of(value.bytes(), [](auto byte) { return is_ascii_alphanumeric(byte) || byte == '.' || byte == '_' || byte == '-' || byte == '/'; }))
            builder.append(value);
        else if (!value.is_empty())
            builder.append('*');
    }
}

static bool is_plain_scheme(StringView scheme)
{
    if (scheme.is_empty() || scheme.length() > 64)
        return false;
    return all_of(scheme.bytes(), [](auto byte) { return is_ascii_alphanumeric(byte) || byte == '+' || byte == '-' || byte == '.'; });
}

String describe_url(URL::URL const& url)
{
    auto scheme = url.scheme();
    StringBuilder builder;

    if (!is_plain_scheme(scheme))
        return "<unusual scheme>"_string;

    if (scheme == "data"sv || scheme == "blob"sv || scheme == "javascript"sv || scheme == "file"sv || scheme == "filesystem"sv) {
        builder.appendff("{}:<redacted>", scheme);
        return builder.to_string_without_validation();
    }

    if (scheme == "about"sv) {
        builder.append("about:"sv);
        auto path = url.serialize_path();
        if (is_plain_name(path, 32))
            builder.append(path);
        else
            builder.append("<redacted>"sv);
        return builder.to_string_without_validation();
    }

    builder.append(scheme);
    builder.append(':');

    if (auto host = url.host(); host.has_value()) {
        builder.append("//"sv);
        auto serialized_host = host->serialize();
        // Hosts of web addresses are kept: they name the sites a sign-in passes through. Hosts of app links are
        // kept only when they read like a name.
        if (scheme == "http"sv || scheme == "https"sv || scheme == "ws"sv || scheme == "wss"sv || is_plain_name(serialized_host, 64))
            builder.append(serialized_host);
        else if (!serialized_host.is_empty())
            builder.append("<host>"sv);
        if (auto port = url.port(); port.has_value())
            builder.appendff(":{}", *port);
    }

    if (url.has_an_opaque_path()) {
        if (!url.serialize_path().is_empty())
            builder.append("<opaque>"sv);
    } else {
        append_sanitized_path(builder, url.serialize_path());
    }

    if (auto query = url.query(); query.has_value())
        append_sanitized_query(builder, *query);

    if (auto fragment = url.fragment(); fragment.has_value()) {
        if (scheme == "intent"sv)
            append_intent_details(builder, *fragment);
        else
            builder.append("#*"sv);
    }

    return builder.to_string_without_validation();
}

String describe_origin(URL::Origin const& origin)
{
    if (origin.is_opaque())
        return "opaque"_string;
    return origin.serialize();
}

String describe_origin(Optional<URL::Origin> const& origin)
{
    if (!origin.has_value())
        return "none"_string;
    return describe_origin(*origin);
}

String describe_message(StringView message)
{
    // Console messages can quote anything a page holds. Keep the words that explain an error, and replace quoted
    // text, addresses, long numbers and anything shaped like a token.
    StringBuilder builder;
    size_t i = 0;
    auto bytes = message.bytes();
    while (i < bytes.size() && builder.length() < 300) {
        auto byte = bytes[i];
        if (byte == '"' || byte == '\'' || byte == '`') {
            auto closing = message.find(static_cast<char>(byte), i + 1);
            builder.append("<text>"sv);
            i = closing.has_value() ? *closing + 1 : bytes.size();
            continue;
        }
        if (is_ascii_alphanumeric(byte) || byte == '%' || byte == '+' || byte == '/' || byte == '=' || byte == '_' || byte == '-' || byte == '.' || byte == ':' || byte == '?' || byte == '&' || byte == ';' || byte == '#' || byte == '~') {
            size_t end = i;
            while (end < bytes.size()) {
                auto c = bytes[end];
                if (!(is_ascii_alphanumeric(c) || c == '%' || c == '+' || c == '/' || c == '=' || c == '_' || c == '-' || c == '.' || c == ':' || c == '?' || c == '&' || c == ';' || c == '#' || c == '~' || c == '[' || c == ']' || c == '(' || c == ')'))
                    break;
                ++end;
            }
            auto word = message.substring_view(i, end - i);
            i = end;

            if (word.contains("://"sv) || word.starts_with("data:"sv) || word.starts_with("blob:"sv) || word.starts_with("intent:"sv)) {
                builder.append("<url>"sv);
                continue;
            }

            // Words of the message itself, and names such as document.forms[0].submit, stay.
            size_t digits = 0;
            bool plain = true;
            for (auto c : word.bytes()) {
                if (is_ascii_digit(c))
                    ++digits;
                if (c == '%' || c == '+' || c == '=' || c == '&' || c == '?' || c == '/')
                    plain = false;
            }
            if (plain && digits <= 4 && word.length() <= 64)
                builder.append(word);
            else if (digits == word.length() && digits <= 6)
                builder.append(word);
            else
                builder.append("<redacted>"sv);
            continue;
        }
        if (byte >= 0x80) {
            // Text in other scripts is page content more often than an error message.
            while (i < bytes.size() && bytes[i] >= 0x80)
                ++i;
            builder.append("<text>"sv);
            continue;
        }
        if (byte < 0x20 || byte == 0x7f)
            builder.append(' ');
        else
            builder.append(static_cast<char>(byte));
        ++i;
    }
    if (i < bytes.size())
        builder.append("..."sv);
    return builder.to_string_without_validation();
}


namespace {

// The field names that sign-in protocols put in the forms that carry a sign-in from one site to another.
constexpr Array known_field_names {
    "SAMLResponse"sv,
    "SAMLRequest"sv,
    "RelayState"sv,
    "SigAlg"sv,
    "Signature"sv,
    "_eventId_proceed"sv,
    "_eventId"sv,
    "csrf_token"sv,
    "code"sv,
    "state"sv,
    "id_token"sv,
    "wresult"sv,
    "wa"sv,
};

struct FormSummary {
    StringView method;
    String action;
    StringView target;
    bool rendered { false };
    unsigned hidden_inputs { 0 };
    unsigned visible_inputs { 0 };
    unsigned submit_buttons { 0 };
    Vector<StringView, 8> known_fields;
    bool has_client_storage_field { false };
};

struct DocumentSummary {
    Vector<FormSummary> forms;
    unsigned form_count { 0 };
    unsigned inline_scripts { 0 };
    unsigned external_scripts { 0 };
    Vector<String, 4> script_hosts;
    unsigned noscripts { 0 };
    unsigned frames { 0 };
    unsigned nested_documents { 0 };
    bool body_onload { false };
    bool body_onload_submits { false };
    bool script_submits_a_form { false };
    bool script_uses_storage { false };
    bool meta_refresh { false };
    size_t visible_text_length { 0 };
    unsigned visible_elements { 0 };
};

}

static Optional<String const&> attribute(JsonObject const& node, StringView name)
{
    auto attributes = node.get_object("attributes"sv);
    if (!attributes.has_value())
        return {};
    return attributes->get_string(name);
}

static void summarize_text_of_script(DocumentSummary& summary, JsonObject const& script)
{
    auto children = script.get_array("children"sv);
    if (!children.has_value())
        return;
    children->for_each([&](JsonValue const& child) {
        if (!child.is_object())
            return;
        auto text = child.as_object().get_string("text"sv);
        if (!text.has_value())
            return;
        if (text->contains(".submit("sv) || text->contains("requestSubmit("sv))
            summary.script_submits_a_form = true;
        if (text->contains("localStorage"sv) || text->contains("sessionStorage"sv))
            summary.script_uses_storage = true;
    });
}

static void summarize_node(DocumentSummary& summary, JsonObject const& node, URL::URL const& document_url, FormSummary* form, bool in_hidden_text, unsigned depth)
{
    if (depth > 512)
        return;

    auto type = node.get_string("type"sv);
    if (type.has_value() && *type == "text"sv) {
        if (!in_hidden_text && node.get_bool("visible"sv).value_or(false)) {
            if (auto text = node.get_string("text"sv); text.has_value())
                summary.visible_text_length += text->bytes_as_string_view().trim_whitespace().length();
        }
        return;
    }
    if (type.has_value() && *type == "document"sv && depth > 0)
        ++summary.nested_documents;

    auto name = node.get_string("name"sv);
    bool is_element = type.has_value() && *type == "element"sv && name.has_value();
    bool visible = node.get_bool("visible"sv).value_or(false) && !node.get_bool("invisible"sv).value_or(false);
    FormSummary* current_form = form;

    if (is_element) {
        auto element = name->bytes_as_string_view();
        if (visible)
            ++summary.visible_elements;

        if (element.equals_ignoring_ascii_case("FORM"sv)) {
            ++summary.form_count;
            if (summary.forms.size() < 6) {
                FormSummary new_form;
                auto method = attribute(node, "method"sv);
                if (!method.has_value())
                    new_form.method = "GET(default)"sv;
                else if (method->equals_ignoring_ascii_case("post"sv))
                    new_form.method = "POST"sv;
                else if (method->equals_ignoring_ascii_case("dialog"sv))
                    new_form.method = "DIALOG"sv;
                else
                    new_form.method = "GET"sv;

                auto action = attribute(node, "action"sv);
                if (!action.has_value() || action->is_empty()) {
                    new_form.action = "(this document)"_string;
                } else if (auto action_url = URL::Parser::basic_parse(*action, document_url); action_url.has_value()) {
                    new_form.action = describe_url(*action_url);
                    if (action_url->origin().is_same_origin(document_url.origin()))
                        new_form.action = MUST(String::formatted("{} (same origin)", new_form.action));
                    else
                        new_form.action = MUST(String::formatted("{} (cross origin)", new_form.action));
                } else {
                    new_form.action = "(invalid)"_string;
                }

                auto target = attribute(node, "target"sv);
                if (!target.has_value() || target->is_empty())
                    new_form.target = "(none)"sv;
                else if (target->equals_ignoring_ascii_case("_blank"sv))
                    new_form.target = "_blank"sv;
                else if (target->equals_ignoring_ascii_case("_self"sv))
                    new_form.target = "_self"sv;
                else if (target->equals_ignoring_ascii_case("_top"sv))
                    new_form.target = "_top"sv;
                else if (target->equals_ignoring_ascii_case("_parent"sv))
                    new_form.target = "_parent"sv;
                else
                    new_form.target = "(named)"sv;
                new_form.rendered = visible;
                summary.forms.append(move(new_form));
                current_form = &summary.forms.last();
            } else {
                current_form = nullptr;
            }
        } else if (element.equals_ignoring_ascii_case("INPUT"sv) || element.equals_ignoring_ascii_case("BUTTON"sv) || element.equals_ignoring_ascii_case("TEXTAREA"sv) || element.equals_ignoring_ascii_case("SELECT"sv)) {
            if (current_form) {
                auto input_type = attribute(node, "type"sv);
                bool is_button = element.equals_ignoring_ascii_case("BUTTON"sv);
                bool is_hidden = !is_button && input_type.has_value() && input_type->equals_ignoring_ascii_case("hidden"sv);
                bool is_submit = (is_button && (!input_type.has_value() || input_type->equals_ignoring_ascii_case("submit"sv)))
                    || (!is_button && input_type.has_value() && (input_type->equals_ignoring_ascii_case("submit"sv) || input_type->equals_ignoring_ascii_case("image"sv)));
                if (is_submit)
                    ++current_form->submit_buttons;
                else if (is_hidden)
                    ++current_form->hidden_inputs;
                else
                    ++current_form->visible_inputs;

                if (auto field_name = attribute(node, "name"sv); field_name.has_value()) {
                    for (auto known : known_field_names) {
                        if (*field_name == known && !current_form->known_fields.contains_slow(known) && current_form->known_fields.size() < 8)
                            current_form->known_fields.append(known);
                    }
                    if (field_name->starts_with_bytes("shib_idp_ls_"sv))
                        current_form->has_client_storage_field = true;
                }
            }
        } else if (element.equals_ignoring_ascii_case("SCRIPT"sv)) {
            if (auto source = attribute(node, "src"sv); source.has_value()) {
                ++summary.external_scripts;
                if (auto script_url = URL::Parser::basic_parse(*source, document_url); script_url.has_value() && summary.script_hosts.size() < 4) {
                    auto origin = describe_origin(script_url->origin());
                    if (!summary.script_hosts.contains_slow(origin))
                        summary.script_hosts.append(move(origin));
                }
            } else {
                ++summary.inline_scripts;
                summarize_text_of_script(summary, node);
            }
            return;
        } else if (element.equals_ignoring_ascii_case("NOSCRIPT"sv)) {
            ++summary.noscripts;
            in_hidden_text = true;
        } else if (element.equals_ignoring_ascii_case("STYLE"sv) || element.equals_ignoring_ascii_case("TEMPLATE"sv)) {
            return;
        } else if (element.equals_ignoring_ascii_case("IFRAME"sv) || element.equals_ignoring_ascii_case("FRAME"sv) || element.equals_ignoring_ascii_case("OBJECT"sv) || element.equals_ignoring_ascii_case("EMBED"sv)) {
            ++summary.frames;
        } else if (element.equals_ignoring_ascii_case("BODY"sv)) {
            if (auto onload = attribute(node, "onload"sv); onload.has_value()) {
                summary.body_onload = true;
                if (onload->contains("submit"sv))
                    summary.body_onload_submits = true;
            }
        } else if (element.equals_ignoring_ascii_case("META"sv)) {
            if (auto http_equiv = attribute(node, "http-equiv"sv); http_equiv.has_value() && http_equiv->equals_ignoring_ascii_case("refresh"sv))
                summary.meta_refresh = true;
        }
    }

    auto children = node.get_array("children"sv);
    if (!children.has_value())
        return;
    children->for_each([&](JsonValue const& child) {
        if (child.is_object())
            summarize_node(summary, child.as_object(), document_url, current_form, in_hidden_text, depth + 1);
    });
}

String describe_dom_tree(JsonObject const& dom_tree, URL::URL const& document_url)
{
    DocumentSummary summary;
    // NB: summarize_node() keeps a pointer to the form it is in, so the forms must never move.
    summary.forms.ensure_capacity(6);
    summarize_node(summary, dom_tree, document_url, nullptr, false, 0);

    StringBuilder builder;
    builder.appendff("forms={} visible-elements={} visible-text-length={} inline-scripts={} external-scripts={} noscript={} frames={} nested-documents={} body-onload={} body-onload-submits={} script-submits-a-form={} script-uses-storage={} meta-refresh={}",
        summary.form_count, summary.visible_elements, summary.visible_text_length, summary.inline_scripts, summary.external_scripts, summary.noscripts, summary.frames, summary.nested_documents,
        summary.body_onload ? "yes"sv : "no"sv, summary.body_onload_submits ? "yes"sv : "no"sv, summary.script_submits_a_form ? "yes"sv : "no"sv,
        summary.script_uses_storage ? "yes"sv : "no"sv, summary.meta_refresh ? "yes"sv : "no"sv);
    if (!summary.script_hosts.is_empty()) {
        builder.append(" script-origins="sv);
        builder.join(',', summary.script_hosts);
    }
    for (size_t i = 0; i < summary.forms.size(); ++i) {
        auto const& form = summary.forms[i];
        builder.appendff(" | form{} method={} action={} target={} rendered={} hidden-inputs={} other-inputs={} submit-buttons={} client-storage-fields={}",
            i, form.method, form.action, form.target, form.rendered ? "yes"sv : "no"sv, form.hidden_inputs, form.visible_inputs, form.submit_buttons,
            form.has_client_storage_field ? "yes"sv : "no"sv);
        if (!form.known_fields.is_empty()) {
            builder.append(" protocol-fields="sv);
            builder.join(',', form.known_fields);
        }
    }
    return builder.to_string_without_validation();
}

}
