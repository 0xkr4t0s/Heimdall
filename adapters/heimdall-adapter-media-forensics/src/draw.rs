//! Drawing overlays: a colour laid over the image in dark grey, so a finding can be placed without
//! opening the image beside it.

use image::{Rgb, RgbImage};

use crate::picture::{Picture, luma};

/// Where a check could not measure anything (too smooth, clipped).
pub const NO_READING: Rgb<u8> = Rgb([90, 90, 90]);

/// One colour a pair of copied areas, repeated after six.
pub const PAIR_COLOURS: [Rgb<u8>; 6] = [
    Rgb([255, 90, 60]),
    Rgb([60, 170, 255]),
    Rgb([250, 210, 50]),
    Rgb([80, 220, 120]),
    Rgb([220, 110, 255]),
    Rgb([60, 230, 220]),
];

/// The image in dark grey, with the colour `tint(x, y)` gives a pixel laid over it at `strength`.
pub fn tinted(picture: &Picture, strength: f32, tint: impl Fn(usize, usize) -> Option<Rgb<u8>>) -> RgbImage {
    let mut out = picture.rgb.clone();
    for (x, y, pixel) in out.enumerate_pixels_mut() {
        let grey = 0.55 * luma(pixel[0], pixel[1], pixel[2]);
        *pixel = match tint(x as usize, y as usize) {
            None => Rgb([to_u8(grey); 3]),
            Some(colour) => Rgb(colour.0.map(|c| to_u8(grey * (1.0 - strength) + f32::from(c) * strength))),
        };
    }
    out
}

/// Blue at -1, near black at 0, red at 1.
pub fn diverging(value: f32) -> Rgb<u8> {
    let v = value.clamp(-1.0, 1.0);
    let part = |end: f32| to_u8(20.0 + (end - 20.0) * v.abs());
    if v < 0.0 {
        Rgb([part(40.0), part(140.0), part(255.0)])
    } else {
        Rgb([part(255.0), part(80.0), part(40.0)])
    }
}

/// Black at 0 through purple and orange to pale yellow at 1.
pub fn heat(value: f32) -> Rgb<u8> {
    const STOPS: [[f32; 3]; 5] = [
        [0.0, 0.0, 10.0],
        [90.0, 20.0, 110.0],
        [190.0, 55.0, 85.0],
        [250.0, 145.0, 30.0],
        [255.0, 250.0, 165.0],
    ];
    let at = value.clamp(0.0, 1.0) * 4.0;
    let i = (at as usize).min(3);
    let f = at - i as f32;
    Rgb([0, 1, 2].map(|c| to_u8(STOPS[i][c] + (STOPS[i + 1][c] - STOPS[i][c]) * f)))
}

/// Rounds to the nearest byte, clamped (`as` saturates).
pub fn to_u8(value: f32) -> u8 {
    (value + 0.5) as u8
}
