//! What a fetched avatar is (04 §3 rule 2: pure, no I/O): its type and size, and whether it says
//! anything about who uses it.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat, ImageReader, Limits};

/// An avatar's picture, decoded once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
    /// Drawn from (nearly) one or two colours: see [`is_plain`].
    pub plain: bool,
}

fn mime_of(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Png => Some("image/png"),
        ImageFormat::WebP => Some("image/webp"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::Bmp => Some("image/bmp"),
        _ => None,
    }
}

/// Reads an avatar, or says why it isn't one. The size is checked before any pixel is decoded.
pub fn read(raw: &[u8], max_pixels: u64) -> Result<Picture, String> {
    let format = image::guess_format(raw).map_err(|_| "not an image".to_owned())?;
    let mime = mime_of(format).ok_or_else(|| "not a supported image type".to_owned())?;
    let unreadable = |e: image::ImageError| format!("not a readable image: {e}");
    let (width, height) =
        ImageReader::with_format(Cursor::new(raw), format).into_dimensions().map_err(unreadable)?;
    if u64::from(width) * u64::from(height) > max_pixels {
        return Err(format!("{width}x{height} is too big for an avatar"));
    }
    let mut reader = ImageReader::with_format(Cursor::new(raw), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(max_pixels.saturating_mul(16));
    reader.limits(limits);
    let image = reader.decode().map_err(unreadable)?;
    Ok(Picture { mime, width, height, plain: is_plain(&image) })
}

/// How far a pixel may be from a colour, per channel, and still count as it (JPEG noise).
const SAME_COLOUR: u8 = 28;
/// The share of the picture its two main colours fill in a plain one.
const PLAIN_SHARE: f64 = 0.9;

/// True for a picture that two colours nearly fill: a blank square, a silhouette, an initial on a
/// coloured disc, an identicon. Platforms generate these, and two people with the same initial get
/// the same one, so such an avatar is kept but not compared. A plain logo falls under it too.
pub fn is_plain(image: &DynamicImage) -> bool {
    // Every n-th pixel, never a blend of neighbours: antialiased edges stay few.
    let small = image.resize_exact(64, 64, image::imageops::FilterType::Nearest).to_rgba8();
    let mut pixels: Vec<[u8; 3]> = small
        .pixels()
        .map(|p| {
            // Transparent parts show the page's white.
            let a = u32::from(p.0[3]);
            [0, 1, 2].map(|c| {
                let v = (u32::from(p.0[c]) * a + 255 * (255 - a)) / 255;
                u8::try_from(v).unwrap_or(u8::MAX)
            })
        })
        .collect();
    let total = pixels.len();
    let mut left = total;
    for _ in 0..2 {
        let Some(main) = main_colour(&pixels) else { break };
        pixels.retain(|p| (0..3).any(|c| p[c].abs_diff(main[c]) > SAME_COLOUR));
        left = pixels.len();
    }
    #[allow(clippy::cast_precision_loss)] // 4,096 pixels
    let share = (total - left) as f64 / total as f64;
    share >= PLAIN_SHARE
}

/// The mean of the fullest cell of a coarse colour grid.
fn main_colour(pixels: &[[u8; 3]]) -> Option<[u8; 3]> {
    let mut cells = std::collections::BTreeMap::<[u8; 3], (u32, [u32; 3])>::new();
    for p in pixels {
        let cell = cells.entry(p.map(|v| v / 32)).or_default();
        cell.0 += 1;
        for (sum, v) in cell.1.iter_mut().zip(p) {
            *sum += u32::from(*v);
        }
    }
    let (n, sums) = cells.into_values().max_by_key(|(n, _)| *n)?;
    Some(sums.map(|s| u8::try_from(s / n).unwrap_or(u8::MAX)))
}

/// Words sites use in the address of the picture an account without an avatar gets.
const PLACEHOLDER_WORDS: [&str; 14] = [
    "default",
    "defaults",
    "placeholder",
    "noavatar",
    "nophoto",
    "nopic",
    "noimage",
    "nouser",
    "blank",
    "anonymous",
    "silhouette",
    "camera",
    "deactivated",
    "mysteryman",
];
/// Such words written apart: `no_avatar.png`, `no-photo.jpg`.
const PLACEHOLDER_PAIRS: [(&str, &str); 6] = [
    ("no", "avatar"),
    ("no", "photo"),
    ("no", "pic"),
    ("no", "image"),
    ("no", "picture"),
    ("mystery", "man"),
];

/// True when an avatar's address names it as the site's stand-in for "no avatar". Only the path is
/// read: a query such as Gravatar's `d=` names what would be shown *if* there were none.
pub fn is_placeholder_address(address: &str) -> bool {
    let Ok(parsed) = url::Url::parse(address) else { return false };
    let path = parsed.path().to_lowercase();
    let words: Vec<&str> = path.split(|c: char| !c.is_ascii_alphabetic()).filter(|w| !w.is_empty()).collect();
    words.iter().any(|w| PLACEHOLDER_WORDS.contains(w))
        || words.windows(2).any(|w| PLACEHOLDER_PAIRS.contains(&(w[0], w[1])))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    fn png(image: RgbImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image).write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn inv003_generated_avatars_are_plain_and_pictures_are_not() {
        let blank = RgbImage::from_pixel(80, 80, Rgb([200, 30, 60]));
        assert!(read(&png(blank), 1_000_000).unwrap().plain);
        // A letter's worth of white strokes on a colour.
        let letter = RgbImage::from_fn(120, 120, |x, y| {
            let stroke =
                (40..52).contains(&x) && (25..95).contains(&y) || (82..95).contains(&y) && x > 39 && x < 80;
            if stroke { Rgb([255, 255, 255]) } else { Rgb([26, 115, 232]) }
        });
        assert!(read(&png(letter), 1_000_000).unwrap().plain);
        let scene =
            RgbImage::from_fn(120, 120, |x, y| Rgb([(x * 2) as u8, (y * 2) as u8, ((x * y) / 60) as u8]));
        let scene = read(&png(scene), 1_000_000).unwrap();
        assert_eq!((scene.mime, scene.width, scene.height, scene.plain), ("image/png", 120, 120, false));
    }

    #[test]
    fn inv003_what_is_not_an_avatar_is_refused() {
        assert_eq!(read(b"<html>no</html>", 100).unwrap_err(), "not an image");
        let big = png(RgbImage::new(40, 40));
        assert_eq!(read(&big, 1_599).unwrap_err(), "40x40 is too big for an avatar");
        assert!(read(&big[..40], 10_000).unwrap_err().starts_with("not a readable image"));
    }

    #[test]
    fn inv003_placeholder_addresses() {
        for address in [
            "https://abs.example/sticky/default_profile_images/default_profile_normal.png",
            "https://vk.example/images/camera_200.png",
            "https://forum.example/img/no-avatar.gif",
            "https://x.example/noavatar.png?v=2",
        ] {
            assert!(is_placeholder_address(address), "{address}");
        }
        for address in [
            "https://avatars.githubusercontent.com/u/583231?v=4",
            "https://www.gravatar.com/avatar/0123abcd?d=blank",
            "https://i.example/users/defaulter/me.jpg",
        ] {
            assert!(!is_placeholder_address(address), "{address}");
        }
    }
}
