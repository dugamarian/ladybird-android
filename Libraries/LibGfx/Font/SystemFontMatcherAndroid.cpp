/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/NeverDestroyed.h>
#include <AK/Vector.h>
#include <LibGfx/RustFFI.h>
#include <android/font.h>
#include <android/system_fonts.h>
#include <harfbuzz/hb.h>

// Android lists its fonts in /system/etc/fonts.xml, in the order that it falls back through them, and the NDK reads that
// list for us. AFontMatcher would match code points the way Android does, but it needs the fonts that the Java side of an
// app registers, and the processes that match fonts here are not Java processes.
namespace Gfx {

// The functions through which Rust matches installed fonts on Android; see Rust/src/system_fonts/matcher_platform.rs.
// A match goes to the receiver of font files, with the result that it writes to.

// Returns false if no typeface loads from the face of the file.
using ReceiveFontFile = bool (*)(void* result, ReadonlyBytes path, u32 ttc_index);
// NB: Only CoreText gives fonts by name.
using ReceivePlatformFont = void (*)(void* result, ReadonlyBytes postscript_name);

extern "C" {
void ladybird_gfx_match_family_style(ReadonlyBytes family, FFI::FfiFaceStyle const*, void* result, ReceiveFontFile, ReceivePlatformFont);
void ladybird_gfx_match_code_point(u32 code_point, ReadonlyBytes base_family, FFI::FfiFaceStyle const*, bool prefer_color_emoji, void* result, ReceiveFontFile, ReceivePlatformFont);
size_t ladybird_gfx_resolve_family(ReadonlyBytes family, u16 weight, u8 slope);
}

namespace {

struct Face {
    ByteString path;
    u32 ttc_index { 0 };
    // Made once and never changed again, so any thread can read the glyphs of the face from it.
    hb_font_t* font { nullptr };
};

// A face of a family at one style. The faces of a variable font are one face at many styles.
struct Entry {
    size_t face { 0 };
    u16 weight { 0 };
    bool italic { false };
    ByteString locale;
};

struct SystemFonts {
    Vector<Face> faces;
    Vector<Entry> entries;
};

hb_font_t* open_font(ByteString const& path, u32 ttc_index)
{
    auto* blob = hb_blob_create_from_file_or_fail(path.characters());
    if (!blob)
        return nullptr;
    auto* face = hb_face_create(blob, ttc_index);
    hb_blob_destroy(blob);
    auto* font = hb_font_create(face);
    hb_face_destroy(face);
    hb_font_make_immutable(font);
    return font;
}

SystemFonts load_system_fonts()
{
    SystemFonts fonts;
    auto* iterator = ASystemFontIterator_open();
    if (!iterator)
        return fonts;
    while (auto* font = ASystemFontIterator_next(iterator)) {
        ByteString path { AFont_getFontFilePath(font) };
        auto ttc_index = static_cast<u32>(AFont_getCollectionIndex(font));
        auto face = fonts.faces.find_first_index_if([&](Face const& face) { return face.ttc_index == ttc_index && face.path == path; });
        if (!face.has_value()) {
            face = fonts.faces.size();
            auto* hb_font = open_font(path, ttc_index);
            fonts.faces.append({ .path = move(path), .ttc_index = ttc_index, .font = hb_font });
        }
        auto const* locale = AFont_getLocale(font);
        fonts.entries.append({
            .face = *face,
            .weight = AFont_getWeight(font),
            .italic = AFont_isItalic(font),
            .locale = locale ? ByteString { locale } : ByteString {},
        });
        AFont_close(font);
    }
    ASystemFontIterator_close(iterator);
    return fonts;
}

SystemFonts const& system_fonts()
{
    static NeverDestroyed<SystemFonts> fonts { load_system_fonts() };
    return *fonts;
}

bool face_covers(Face const& face, u32 code_point)
{
    if (!face.font)
        return false;
    hb_codepoint_t glyph_id = 0;
    return hb_font_get_nominal_glyph(face.font, code_point, &glyph_id) && glyph_id != 0;
}

}

void ladybird_gfx_match_family_style(ReadonlyBytes, FFI::FfiFaceStyle const*, void*, ReceiveFontFile, ReceivePlatformFont)
{
    // The font catalog holds every family in the font directories by its own name.
}

void ladybird_gfx_match_code_point(u32 code_point, ReadonlyBytes, FFI::FfiFaceStyle const* style, bool prefer_color_emoji, void* result, ReceiveFontFile receive_file, ReceivePlatformFont)
{
    // The fallback fonts are searched in the same order whatever the base family.
    auto const& fonts = system_fonts();
    Vector<Optional<bool>> coverage;
    coverage.resize(fonts.faces.size());
    auto covers = [&](Entry const& entry) {
        auto& covered = coverage[entry.face];
        if (!covered.has_value())
            covered = face_covers(fonts.faces[entry.face], code_point);
        return *covered;
    };

    // The fonts of one family share a locale and follow each other. Of the faces of the first family that has the code
    // point, take the one closest to the style.
    auto receive_closest_face_in_family = [&](size_t index) {
        auto const& locale = fonts.entries[index].locale;
        bool wants_italic = style->slope != 0;
        Optional<size_t> best_face;
        u32 best_distance = NumericLimits<u32>::max();
        for (auto i = index; i < fonts.entries.size() && fonts.entries[i].locale == locale; ++i) {
            auto const& entry = fonts.entries[i];
            if (!covers(entry))
                continue;
            u32 distance = (entry.italic == wants_italic ? 0 : 1000) + abs(static_cast<int>(entry.weight) - static_cast<int>(style->weight));
            if (distance < best_distance) {
                best_distance = distance;
                best_face = entry.face;
            }
        }
        if (!best_face.has_value())
            return false;
        auto const& face = fonts.faces[*best_face];
        return receive_file(result, face.path.bytes(), face.ttc_index);
    };

    // The script subtag Zsye marks the color emoji fonts.
    if (prefer_color_emoji) {
        for (size_t i = 0; i < fonts.entries.size(); ++i) {
            if (fonts.entries[i].locale.contains("Zsye"sv) && covers(fonts.entries[i]) && receive_closest_face_in_family(i))
                return;
        }
    }

    for (size_t i = 0; i < fonts.entries.size(); ++i) {
        if (covers(fonts.entries[i]) && receive_closest_face_in_family(i))
            return;
    }
}

size_t ladybird_gfx_resolve_family(ReadonlyBytes, u16, u8)
{
    // FIXME: fonts.xml names the families of 'sans-serif', 'serif' and 'monospace', but the NDK leaves the names out.
    //        Until then, the font plugin picks them from its own list, in which Android's are.
    return 0;
}

}
