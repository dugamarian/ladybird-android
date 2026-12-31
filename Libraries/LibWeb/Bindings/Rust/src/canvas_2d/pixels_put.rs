/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What putImageData() set the pixels of a canvas to, as getImageData() reads them from the canvas afterwards.

use libcompositing_rust::display_list::canvas_2d_recorder::ColorSpace;
use libgfx_rust::{IntPoint, IntRect};

const BYTES_PER_PIXEL: usize = 4;

/// The pixels of a rectangle of a canvas, which are RGBA8888 and unpremultiplied.
pub(crate) struct PixelsPut {
    pixels: Vec<u8>,
    rect: IntRect,
    color_space: ColorSpace,
}

/// https://html.spec.whatwg.org/multipage/canvas.html#premultiplied-alpha-and-the-2d-rendering-context
/// "Due to the lossy nature of converting between color spaces and converting to and from premultiplied alpha color
///  values, pixels that have just been set using putImageData(), and are not completely opaque, might be returned to an
///  equivalent getImageData() as different values."
/// NB: These are the values that Skia returns from memory that holds the pixels premultiplied.
fn component_after_premultiplying(component: u8, alpha: u8) -> u8 {
    const TO_UNIT: f32 = 1.0 / 255.0;
    let premultiplied = (u32::from(component) * u32::from(alpha) + 127) / 255;
    #[allow(clippy::cast_precision_loss, reason = "the number is at most 255")]
    let unpremultiplied = premultiplied as f32 * TO_UNIT * (1.0 / (f32::from(alpha) * TO_UNIT));
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the number is in the range of a byte"
    )]
    let component = (unpremultiplied.min(1.0) * 255.0).round_ties_even() as u8;
    component
}

fn convert_to_values_after_premultiplying(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
        let [red, green, blue, alpha] = *pixel;
        match alpha {
            u8::MAX => {}
            0 => *pixel = [0; BYTES_PER_PIXEL],
            _ => {
                *pixel = [
                    component_after_premultiplying(red, alpha),
                    component_after_premultiplying(green, alpha),
                    component_after_premultiplying(blue, alpha),
                    alpha,
                ];
            }
        }
    }
}

impl PixelsPut {
    /// Takes the pixels as putImageData() got them, one row right after another.
    pub(crate) fn new(mut pixels: Vec<u8>, rect: IntRect, color_space: ColorSpace) -> Self {
        assert_eq!(
            Some(pixels.len()),
            usize::try_from(i64::from(rect.width) * i64::from(rect.height) * 4).ok()
        );
        convert_to_values_after_premultiplying(&mut pixels);
        Self {
            pixels,
            rect,
            color_space,
        }
    }

    /// The first pixel of the rectangle and all that follow it, with the bytes from one of its rows to the next, if
    /// these are all its pixels in the color space. The rectangle is not empty.
    pub(crate) fn pixels_of(&self, rect: IntRect, color_space: ColorSpace) -> Option<(&[u8], usize)> {
        let offset = IntPoint {
            x: rect.x.checked_sub(self.rect.x)?,
            y: rect.y.checked_sub(self.rect.y)?,
        };
        if color_space != self.color_space
            || i64::from(offset.x) + i64::from(rect.width) > i64::from(self.rect.width)
            || i64::from(offset.y) + i64::from(rect.height) > i64::from(self.rect.height)
        {
            return None;
        }
        let pitch = usize::try_from(self.rect.width).ok()? * BYTES_PER_PIXEL;
        let first_pixel = usize::try_from(offset.y).ok()? * pitch + usize::try_from(offset.x).ok()? * BYTES_PER_PIXEL;
        Some((&self.pixels[first_pixel..], pitch))
    }

    pub(crate) fn size_in_bytes(&self) -> usize {
        self.pixels.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_and_transparent_pixels_come_back_as_a_canvas_holds_them() {
        for component in 0..=u8::MAX {
            let mut pixels = [component, 255 - component, 7, 255, component, 255 - component, 7, 0];
            convert_to_values_after_premultiplying(&mut pixels);
            assert_eq!(pixels, [component, 255 - component, 7, 255, 0, 0, 0, 0]);
        }
    }

    #[test]
    fn translucent_pixels_come_back_as_near_as_premultiplying_leaves_them() {
        for alpha in 1..=u8::MAX {
            for component in 0..=u8::MAX {
                let after = component_after_premultiplying(component, alpha);
                let premultiplied = f64::from(component) * f64::from(alpha) / 255.0;
                let exact = (premultiplied.round() * 255.0 / f64::from(alpha)).min(255.0);
                assert!(
                    (f64::from(after) - exact).abs() <= 0.5001,
                    "{component} at {alpha}: {after}"
                );
                // What a page reads and puts back unchanged stays the same.
                assert_eq!(component_after_premultiplying(after, alpha), after);
            }
        }
    }

    #[test]
    fn only_a_rectangle_that_was_put_as_a_whole_is_known() {
        let pixels = (0..3 * 2).flat_map(|index| [index, 0, 0, 255]).collect();
        let put = PixelsPut::new(pixels, IntRect::new(10, 20, 3, 2), ColorSpace::Srgb);
        let first_pixels_of = |x, y, width, height| {
            let (pixels, pitch) = put.pixels_of(IntRect::new(x, y, width, height), ColorSpace::Srgb)?;
            assert_eq!(pitch, 12);
            Some(pixels[0])
        };
        assert_eq!(first_pixels_of(10, 20, 3, 2), Some(0));
        assert_eq!(first_pixels_of(11, 21, 2, 1), Some(4));
        assert_eq!(first_pixels_of(12, 20, 1, 2), Some(2));
        assert_eq!(first_pixels_of(9, 20, 3, 2), None);
        assert_eq!(first_pixels_of(10, 19, 3, 2), None);
        assert_eq!(first_pixels_of(11, 20, 3, 2), None);
        assert_eq!(first_pixels_of(10, 21, 3, 2), None);
        assert!(
            put.pixels_of(IntRect::new(10, 20, 3, 2), ColorSpace::DisplayP3)
                .is_none()
        );
    }
}
