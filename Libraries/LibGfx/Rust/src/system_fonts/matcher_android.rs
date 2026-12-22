/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Matches installed fonts with Android's list of fonts, which C++ reads in SystemFontMatcherAndroid.cpp.

use super::matcher::{SystemFontMatch, loadable_file};
use crate::face::FfiFaceStyle;
use ak::{Span, Utf16FlyString};
use std::ffi::c_void;

/// Takes the face of a font file that matches, and returns whether a typeface loads from it.
type ReceiveFile = extern "C" fn(result: *mut c_void, path: Span<u8>, ttc_index: u32) -> bool;

unsafe extern "C" {
    fn ladybird_gfx_match_code_point(
        code_point: u32,
        style: &FfiFaceStyle,
        prefer_color_emoji: bool,
        result: *mut c_void,
        receive_file: ReceiveFile,
    );
}

extern "C" fn receive_file(result: *mut c_void, path: Span<u8>, ttc_index: u32) -> bool {
    let Some(file) = loadable_file(path.as_slice(), ttc_index) else {
        return false;
    };
    // SAFETY: This is the result of match_code_point(), which nothing else uses during the call.
    unsafe { *result.cast::<Option<SystemFontMatch>>() = Some(SystemFontMatch::File(file)) };
    true
}

/// The font catalog holds every family in the font directories by its own name.
pub(super) fn match_family_style(_family: &Utf16FlyString, _style: FfiFaceStyle) -> Option<SystemFontMatch> {
    None
}

/// The fallback fonts are searched in the same order whatever the base family.
pub(super) fn match_code_point(
    code_point: u32,
    _base_family: &Utf16FlyString,
    style: FfiFaceStyle,
    prefer_color_emoji: bool,
) -> Option<SystemFontMatch> {
    let mut result = None::<SystemFontMatch>;
    // SAFETY: The receiver gets the result that it writes to.
    unsafe {
        ladybird_gfx_match_code_point(
            code_point,
            &style,
            prefer_color_emoji,
            (&raw mut result).cast(),
            receive_file,
        );
    }
    result
}

// FIXME: fonts.xml names the families of 'sans-serif', 'serif' and 'monospace', but the NDK leaves the names out.
//        Until then, the font plugin picks them from its own list, in which Android's are.
pub(super) fn resolve_family(_family: &Utf16FlyString, _weight: u16, _slope: u8) -> Option<Utf16FlyString> {
    None
}
