/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Values as scripts write them to animate an element: a number with or without a unit, a list of transform functions
//! that take only such numbers, or a color in the legacy syntax.
//!
//! A script sets such a value on every element it animates in every frame, each time with other numbers. So these are
//! read straight from their text, without making tokens and component values of it first. Anything else, which may be
//! just as valid, is left to the full parser.

use super::color_parser::parse_plain_color;
use super::component_value::ComponentValue;
use super::transforms_effects_parser::parse_plain_transform_function;
use super::value_parser::{ParseContext, ParseOutcome, parse_generic_numeric_property, value_list};
use crate::css::css_tokenizer::{ParserString, ParserTokenKind, TokenizerInput, ascii_number_at_start_of};
use crate::css::property_metadata::property_id;
use crate::css::style_value::{StyleValueData, shared_style_value};
use crate::css::style_value_arc::StyleValueArc;
use smallvec::SmallVec;

/// The longest text that is read here.
const MAX_LENGTH: usize = 256;

/// The longest unit that is read here. A unit that is longer is not one that CSS has.
const MAX_UNIT_LENGTH: usize = 16;

/// The arguments of a function. Few functions have more than three, or four with an alpha.
pub(crate) type PlainArguments = SmallVec<[ComponentValue; 4]>;

/// The value of the property that `source` writes plainly, or None for text that the full parser has to read. That is
/// no answer to whether the text is valid.
pub(crate) fn parse_plain_value(
    context: &ParseContext,
    property: u16,
    source: TokenizerInput<'_>,
) -> Option<StyleValueArc> {
    let parse = match property {
        property_id::TRANSFORM => parse_plain_transform,
        property_id::BACKGROUND_COLOR
        | property_id::BORDER_BOTTOM_COLOR
        | property_id::BORDER_LEFT_COLOR
        | property_id::BORDER_RIGHT_COLOR
        | property_id::BORDER_TOP_COLOR
        | property_id::COLOR
        | property_id::OUTLINE_COLOR => parse_plain_color_property,
        property_id::BOTTOM
        | property_id::HEIGHT
        | property_id::LEFT
        | property_id::MARGIN_BOTTOM
        | property_id::MARGIN_LEFT
        | property_id::MARGIN_RIGHT
        | property_id::MARGIN_TOP
        | property_id::MAX_HEIGHT
        | property_id::MAX_WIDTH
        | property_id::MIN_HEIGHT
        | property_id::MIN_WIDTH
        | property_id::OPACITY
        | property_id::PADDING_BOTTOM
        | property_id::PADDING_LEFT
        | property_id::PADDING_RIGHT
        | property_id::PADDING_TOP
        | property_id::RIGHT
        | property_id::TOP
        | property_id::WIDTH
        | property_id::Z_INDEX => parse_plain_number,
        _ => return None,
    };
    if source.len() > MAX_LENGTH {
        return None;
    }
    match source {
        TokenizerInput::Latin1(text) => parse(context, property, PlainText::new(text)),
        TokenizerInput::Utf16(units) => {
            let text = units
                .iter()
                .map(|unit| u8::try_from(*unit).ok())
                .collect::<Option<SmallVec<[u8; MAX_LENGTH]>>>()?;
            parse(context, property, PlainText::new(&text))
        }
    }
}

fn parse_plain_number(context: &ParseContext, property: u16, mut text: PlainText) -> Option<StyleValueArc> {
    text.skip_whitespace();
    let number = text.take_number()?;
    text.skip_whitespace();
    if !text.is_at_end() {
        return None;
    }
    match parse_generic_numeric_property(context, property, std::slice::from_ref(&number)) {
        ParseOutcome::Parsed(value) => Some(value),
        ParseOutcome::Invalid | ParseOutcome::NotHandled => None,
    }
}

fn parse_plain_transform(context: &ParseContext, property: u16, mut text: PlainText) -> Option<StyleValueArc> {
    let mut functions = Vec::with_capacity(4);
    text.skip_whitespace();
    while !text.is_at_end() {
        let (name, arguments) = text.take_function()?;
        functions.push(parse_plain_transform_function(context, property, name, &arguments)?);
        text.skip_whitespace();
    }
    (!functions.is_empty()).then(|| StyleValueArc::new(value_list(functions, 0, true)))
}

fn parse_plain_color_property(context: &ParseContext, property: u16, mut text: PlainText) -> Option<StyleValueArc> {
    text.skip_whitespace();
    let (name, arguments) = text.take_function()?;
    text.skip_whitespace();
    if !text.is_at_end() {
        return None;
    }
    let color: StyleValueData = parse_plain_color(context, property, name, arguments)?;
    Some(shared_style_value(color))
}

/// What is left to read of a text.
struct PlainText<'a>(&'a [u8]);

impl<'a> PlainText<'a> {
    fn new(text: &'a [u8]) -> Self {
        Self(text)
    }

    fn is_at_end(&self) -> bool {
        self.0.is_empty()
    }

    fn skip_whitespace(&mut self) {
        // NB: The full parser makes newlines of carriage returns and form feeds first, so it reads text with those.
        while let [b' ' | b'\t' | b'\n', rest @ ..] = self.0 {
            self.0 = rest;
        }
    }

    fn take(&mut self, length: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at(length);
        self.0 = rest;
        taken
    }

    fn take_letters_and_digits(&mut self) -> &'a [u8] {
        let length = self.0.iter().take_while(|byte| byte.is_ascii_alphanumeric()).count();
        self.take(length)
    }

    /// The number, percentage or dimension that the text starts with. None if something else may belong to it, as a
    /// comment, an escape or any character of an identifier but a letter may.
    fn take_number(&mut self) -> Option<ComponentValue> {
        let (number, length) = ascii_number_at_start_of(self.0)?;
        self.take(length);
        let token = if let [b'%', rest @ ..] = self.0 {
            self.0 = rest;
            ParserTokenKind::Percentage {
                value: number.value,
                number_type: number.number_type,
            }
        } else {
            let length = self.0.iter().take_while(|byte| byte.is_ascii_alphabetic()).count();
            match self.take(length) {
                [] => ParserTokenKind::Number {
                    value: number.value,
                    number_type: number.number_type,
                },
                unit if unit.len() <= MAX_UNIT_LENGTH => ParserTokenKind::Dimension {
                    value: number.value,
                    number_type: number.number_type,
                    unit: ParserString::Inline(unit.iter().copied().map(u16::from).collect()),
                },
                _ => return None,
            }
        };
        matches!(self.0, [] | [b' ' | b'\t' | b'\n' | b',' | b')', ..])
            .then(|| ComponentValue::token_without_source(token))
    }

    /// The function that the text starts with: its name, and its arguments, which are numbers between commas.
    fn take_function(&mut self) -> Option<(&'a [u8], PlainArguments)> {
        if !self.0.first().is_some_and(u8::is_ascii_alphabetic) {
            return None;
        }
        let name = self.take_letters_and_digits();
        let [b'(', rest @ ..] = self.0 else {
            return None;
        };
        self.0 = rest;
        let mut arguments = PlainArguments::new();
        loop {
            self.skip_whitespace();
            arguments.push(self.take_number()?);
            self.skip_whitespace();
            match self.0 {
                [b',', rest @ ..] => self.0 = rest,
                [b')', rest @ ..] => {
                    self.0 = rest;
                    return Some((name, arguments));
                }
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::parser::value_parser::parse_css_value_from_source;
    use crate::css::property_metadata::{FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID};

    fn contexts() -> [ParseContext<'static>; 3] {
        [
            ParseContext::default(),
            ParseContext {
                in_quirks_mode: true,
                ..ParseContext::default()
            },
            ParseContext {
                is_svg_presentation_attribute: true,
                ..ParseContext::default()
            },
        ]
    }

    fn parse_in_full(context: &ParseContext, property: u16, source: TokenizerInput<'_>) -> Option<StyleValueArc> {
        match parse_css_value_from_source(context, property, source) {
            ParseOutcome::Parsed(value) => Some(value),
            ParseOutcome::Invalid | ParseOutcome::NotHandled => None,
        }
    }

    /// Checks that a value read plainly, by any property, is the one the full parser makes. Answers whether `property`
    /// reads it plainly.
    fn is_read_plainly(property: u16, source: &str) -> bool {
        let units = source.encode_utf16().collect::<Vec<_>>();
        for context in &contexts() {
            for property in FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID {
                let utf16 = TokenizerInput::Utf16(&units);
                if let Some(value) = parse_plain_value(context, property, utf16) {
                    assert_eq!(
                        Some(value),
                        parse_in_full(context, property, utf16),
                        "property {property}: {source:?}"
                    );
                }
                if source.is_ascii() {
                    let latin1 = TokenizerInput::Latin1(source.as_bytes());
                    assert_eq!(
                        parse_plain_value(context, property, latin1),
                        parse_plain_value(context, property, utf16),
                        "property {property}: {source:?}"
                    );
                }
            }
        }
        parse_plain_value(&ParseContext::default(), property, TokenizerInput::Utf16(&units)).is_some()
    }

    #[test]
    fn reads_numbers() {
        for source in [
            "0.5", "1", ".25", "-3", "+2.5", "1e-3", "1.5E+2", "  0.75\n", "50%", "-0", "1e999",
        ] {
            assert!(is_read_plainly(property_id::OPACITY, source), "{source:?}");
        }
        for source in [
            "0", "12px", "12.5PX", "-7.25px", "33.3%", "2em", "1e3px", "1.5rem", "10dvh", " 4px ",
        ] {
            assert!(is_read_plainly(property_id::LEFT, source), "{source:?}");
        }
        for source in ["3", "-1", "+4"] {
            assert!(is_read_plainly(property_id::Z_INDEX, source), "{source:?}");
        }
    }

    #[test]
    fn reads_transforms() {
        for source in [
            "translate(10px, 20.5px)",
            "translate(123.45678901234567px, 234.5678901234567px)rotateZ(1.2345678901234567rad)",
            "rotate(45deg)",
            "ROTATE( -0.5turn )",
            "rotate(0)",
            "translate3d(1px,2%,0) scale(1.5, 50%) skewX(3grad)",
            "matrix(1, 0, 0, 1, 10, 20)",
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)",
            "perspective(100px)",
            "\n scale( 2 ) \t translateX( 1e1px )\n",
        ] {
            assert!(is_read_plainly(property_id::TRANSFORM, source), "{source:?}");
        }
    }

    #[test]
    fn reads_colors() {
        for source in [
            "rgb(1, 2, 3)",
            "rgba(1.5,2.5,3.5,0.25)",
            "RGB(10%, 20%, 30%)",
            "rgba(1, 2, 3, 50%)",
            "hsl(120, 100%, 50%)",
            "hsla(217.3,100%,38.123456789%,0.87654321)",
            "hsl(0.5turn, 10%, 20%)",
            " rgb(300, -5, 1e2) ",
        ] {
            assert!(is_read_plainly(property_id::BACKGROUND_COLOR, source), "{source:?}");
        }
    }

    #[test]
    fn leaves_the_rest_to_the_full_parser() {
        for source in [
            "",
            " ",
            "auto",
            "none",
            "inherit",
            "red",
            "#123456",
            "5",
            "-5px",
            "1.",
            "1.px",
            "--1px",
            "+ 1px",
            "1px2",
            "1px-2",
            "1px_",
            "1px\\",
            "1\\70x",
            "1e",
            "1e+px",
            "1px/**/",
            "1px/",
            "1px 2px",
            "1px,",
            "1px)",
            "1px;",
            "1px !important",
            "1%%",
            "1 %",
            "1\u{b5}",
            "1px\u{2003}",
            "1px\r",
            "1px\u{c}",
            "1px\0",
            "1quitealongunitthatisnone",
            "calc(1px)",
            "calc(1px + 2px)",
            "var(--a)",
            "env(a)",
            "translate()",
            "translate(1px",
            "translate(1px,)",
            "translate(1px 2px)",
            "translate(1px, 2px, 3px)",
            "translate(1)",
            "translate (1px)",
            "translate(calc(1px), 2px)",
            "translate(var(--x), 2px)",
            "translate(1px) none",
            "translate(1px), rotate(1deg)",
            "-translate(1px)",
            "trans\\6cate(1px)",
            "translate(1px/**/)",
            "translate(1px)/**/",
            "rotate(1)",
            "rotate(1px)",
            "perspective(none)",
            "perspective(-1px)",
            "matrix(1, 2)",
            "scale(1px)",
            "blur(1px)",
            "rgb(1 2 3)",
            "rgb(1 2 3 / 0.5)",
            "rgb(1, 2)",
            "rgb(1, 2%, 3)",
            "rgb(1, 2, 3, 4, 5)",
            "rgb(1px, 2, 3)",
            "rgb(none, 2, 3)",
            "rgb(from red r g b)",
            "hsl(120, 100, 50)",
            "hsl(10%, 10%, 10%)",
            "hwb(1, 2%, 3%)",
            "lab(1, 2, 3)",
            "color(srgb, 1, 2, 3)",
            "rgb(1, 2, 3) url(a)",
        ] {
            for property in [
                property_id::TRANSFORM,
                property_id::BACKGROUND_COLOR,
                property_id::WIDTH,
                property_id::OPACITY,
            ] {
                is_read_plainly(property, source);
            }
        }
        for (property, source) in [
            (property_id::WIDTH, "5"),
            (property_id::WIDTH, "-5px"),
            (property_id::WIDTH, "1px\r"),
            (property_id::OPACITY, "1px"),
            (property_id::Z_INDEX, "1.5"),
            (property_id::TRANSFORM, "translate(1)"),
            (property_id::TRANSFORM, "translate(1px, 2px, 3px)"),
            (property_id::BACKGROUND_COLOR, "rgb(1, 2%, 3)"),
            (property_id::BACKGROUND_COLOR, "hsl(120, 100, 50)"),
        ] {
            assert!(!is_read_plainly(property, source), "{source:?}");
        }
    }
}
