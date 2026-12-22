//! The captions' letters: a 5×7 bitmap font of the characters a caption needs, so that the saved
//! picture says its dates by itself and the same input always gives the same bytes. Pure.

use image::{Rgb, RgbImage};

/// Columns from one letter to the next, and rows of a letter, at scale 1.
pub const ADVANCE: u32 = 6;
pub const HEIGHT: u32 = 7;

/// The rows of a letter from the top, the leftmost pixel in bit 4. Unknown characters are blank.
const fn rows(c: char) -> [u8; 7] {
    match c {
        '0' => [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
        '1' => [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
        '2' => [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
        '3' => [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e],
        '4' => [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
        '5' => [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
        '6' => [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
        '7' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
        '9' => [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
        'A' => [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'B' => [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e],
        'C' => [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e],
        'E' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
        'F' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x10],
        'O' => [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'R' => [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11],
        'T' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        '-' => [0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00],
        ':' => [0x00, 0x0c, 0x0c, 0x00, 0x0c, 0x0c, 0x00],
        _ => [0; 7],
    }
}

/// Writes `text` with its top left corner at (`x`, `y`), each font pixel `scale` pixels wide. What
/// doesn't fit is cut off.
pub fn write(canvas: &mut RgbImage, x: u32, y: u32, scale: u32, text: &str, ink: Rgb<u8>) {
    let mut left = x;
    for c in text.chars() {
        for (row, bits) in (0..HEIGHT).zip(rows(c)) {
            for col in (0..5).filter(|col| bits & (0x10 >> col) != 0) {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let (px, py) = (left + col * scale + dx, y + row * scale + dy);
                        if let Some(pixel) = canvas.get_pixel_mut_checked(px, py) {
                            *pixel = ink;
                        }
                    }
                }
            }
        }
        left += ADVANCE * scale;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_character_a_caption_uses_has_a_shape_of_its_own() {
        let used = "BEFOR AT0123456789-:UC";
        let mut seen: Vec<[u8; 7]> = used.chars().map(rows).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), used.chars().count());
        assert_eq!(rows(' '), [0; 7]);
    }

    #[test]
    fn a_letter_is_drawn_to_scale_and_cut_at_the_edge() {
        let mut canvas = RgbImage::new(12, 14);
        write(&mut canvas, 0, 0, 2, "TT", Rgb([9, 9, 9]));
        let ink = |x, y| canvas.get_pixel(x, y).0 == [9, 9, 9];
        assert!(ink(0, 0) && ink(9, 1) && !ink(10, 0) && !ink(0, 2));
        assert!(ink(4, 13) && ink(5, 13) && !ink(3, 13));
    }
}
