//! Putting pictures together: the sheet of frames with their times, and the axes of the sound picture.
//! Both are made to fit what a model sees without shrinking them, so small detail isn't lost twice.

use heimdall_imaging::ImageLimits;
use image::imageops::{self, FilterType};
use image::{Rgb, RgbImage};

use crate::parse::clock;

const GAP: u32 = 6;
const BACKGROUND: Rgb<u8> = Rgb([18, 18, 20]);
const INK: Rgb<u8> = Rgb([240, 240, 240]);
/// Letters are drawn at twice the size they are listed in.
const SCALE: u32 = 2;
const LETTER: (u32, u32) = (5, 7);
/// The room for a line of text.
const LINE: u32 = LETTER.1 * SCALE + 6;

/// The size of the drawn sound without its axes.
pub const PLOT: (u32, u32) = (1440, 420);
const LEFT: u32 = 40;

/// What times and frequencies are written with, five pixels a row, the leftmost in the highest bit.
fn letter(c: char) -> [u8; 7] {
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
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x0c],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        _ => [0; 7],
    }
}

fn text_width(text: &str) -> u32 {
    text.chars().count() as u32 * (LETTER.0 + 1) * SCALE
}

/// Writes `text` with its top left corner at `x`, `y`; what falls outside the picture is left out.
fn write(picture: &mut RgbImage, x: u32, y: u32, text: &str) {
    for (n, c) in text.chars().enumerate() {
        let left = x + n as u32 * (LETTER.0 + 1) * SCALE;
        for (row, bits) in letter(c).into_iter().enumerate() {
            for column in (0..LETTER.0).filter(|column| bits >> (LETTER.0 - 1 - column) & 1 == 1) {
                fill(picture, left + column * SCALE, y + row as u32 * SCALE, SCALE, SCALE);
            }
        }
    }
}

fn fill(picture: &mut RgbImage, x: u32, y: u32, width: u32, height: u32) {
    for py in y..(y + height).min(picture.height()) {
        for px in x..(x + width).min(picture.width()) {
            picture.put_pixel(px, py, INK);
        }
    }
}

/// How frames are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub columns: u32,
    pub rows: u32,
    /// The size of one frame on the sheet.
    pub cell: (u32, u32),
}

impl Layout {
    fn size(&self) -> (u32, u32) {
        (GAP + self.columns * (self.cell.0 + GAP), GAP + self.rows * (self.cell.1 + LINE + GAP))
    }

    /// Shows frames larger or, where they are as large, on a sheet that is less of a strip.
    fn better_than(&self, other: &Self) -> bool {
        let edge = |layout: &Self| layout.size().0.max(layout.size().1);
        (self.cell.0, edge(other)) > (other.cell.0, edge(self))
    }

    /// The layout that shows `frames` frames of this size largest on a sheet no model shrinks.
    pub fn choose(frames: u32, (width, height): (u32, u32)) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        let limits = ImageLimits::CLAUDE_STANDARD;
        let mut best: Option<Self> = None;
        for columns in 1..=frames.max(1) {
            let rows = frames.max(1).div_ceil(columns);
            // From the widest cell that could fit down to the first that does.
            let widest = (limits.max_edge / columns).saturating_sub(GAP).clamp(1, width);
            let fitting = (1..=widest).rev().find_map(|w| {
                let h = (u64::from(height) * u64::from(w) / u64::from(width)).clamp(1, 1 << 16) as u32;
                let layout = Self { columns, rows, cell: (w, h) };
                let (sheet_width, sheet_height) = layout.size();
                limits.fit(sheet_width, sheet_height).is_none().then_some(layout)
            });
            if let Some(layout) = fitting
                && best.is_none_or(|b| layout.better_than(&b))
            {
                best = Some(layout);
            }
        }
        best.unwrap_or(Self { columns: 1, rows: frames.max(1), cell: (1, 1) })
    }
}

/// The frames in rows, each with its time below it.
pub fn frame_sheet(frames: &[(f64, RgbImage)]) -> (RgbImage, Layout) {
    let size = frames.first().map_or((1, 1), |(_, frame)| frame.dimensions());
    let layout = Layout::choose(frames.len() as u32, size);
    let (width, height) = layout.size();
    let mut sheet = RgbImage::from_pixel(width, height, BACKGROUND);
    for (n, (time_s, frame)) in frames.iter().enumerate() {
        let (column, row) = (n as u32 % layout.columns, n as u32 / layout.columns);
        let x = GAP + column * (layout.cell.0 + GAP);
        let y = GAP + row * (layout.cell.1 + LINE + GAP);
        let small = imageops::resize(frame, layout.cell.0, layout.cell.1, FilterType::Triangle);
        imageops::replace(&mut sheet, &small, i64::from(x), i64::from(y));
        write(&mut sheet, x, y + layout.cell.1 + 3, &clock(*time_s));
    }
    (sheet, layout)
}

/// Seconds between the marks of a time axis: a round number that gives at most eight of them.
fn mark_every(span_s: f64) -> f64 {
    const STEPS: [f64; 15] =
        [0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0];
    STEPS.into_iter().find(|step| span_s / step <= 8.0).unwrap_or(span_s / 8.0)
}

/// The drawn sound with its axes: time below, frequency in kHz on the left.
pub fn sound_picture(plot: &RgbImage, start_s: f64, span_s: f64, top_khz: u32) -> RgbImage {
    let (width, height) = plot.dimensions();
    let top = LINE / 2;
    let mut picture = RgbImage::from_pixel(LEFT + width + GAP, top + height + LINE + 8, BACKGROUND);
    imageops::replace(&mut picture, plot, i64::from(LEFT), i64::from(top));
    for khz in (0..=top_khz).step_by(2) {
        let y = top + height - height * khz / top_khz.max(1);
        fill(&mut picture, LEFT - 5, y, 5, 1);
        write(&mut picture, 4, y.saturating_sub(LETTER.1 * SCALE / 2), &format!("{khz}k"));
    }
    let step = mark_every(span_s);
    let mut mark = (start_s / step).ceil() * step;
    while mark <= start_s + span_s {
        let x = LEFT + ((mark - start_s) / span_s * f64::from(width)) as u32;
        fill(&mut picture, x, top + height, 1, 5);
        let label = clock(mark);
        // The last label ends at the edge rather than beyond it.
        let at = x.min(picture.width().saturating_sub(text_width(&label)));
        write(&mut picture, at, top + height + 7, &label);
        mark += step;
    }
    picture
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn seen_whole((width, height): (u32, u32)) -> bool {
        ImageLimits::CLAUDE_STANDARD.fit(width, height).is_none()
    }

    #[test]
    fn a_sheet_is_never_shrunk_for_the_model() {
        for size in [(1920, 1080), (1080, 1920), (320, 180), (4000, 100), (90, 4000), (1, 1)] {
            for frames in 1..=36 {
                let layout = Layout::choose(frames, size);
                assert!(seen_whole(layout.size()), "{frames} frames of {size:?}: {layout:?}");
                assert!(layout.columns * layout.rows >= frames);
                assert!(layout.cell.0 <= size.0, "a frame is not blown up");
            }
        }
    }

    #[test]
    fn the_layout_uses_the_room() {
        assert_eq!(Layout::choose(4, (1920, 1080)).columns, 2);
        let (wide, tall) = (Layout::choose(12, (1920, 1080)), Layout::choose(12, (1080, 1920)));
        assert!(tall.columns > wide.columns && tall.columns > tall.rows, "{tall:?}, {wide:?}");
        let small = Layout::choose(4, (320, 180));
        assert_eq!((small.columns, small.rows, small.cell), (2, 2, (320, 180)));
        assert!(Layout::choose(36, (1920, 1080)).cell.0 >= 180);
    }

    #[test]
    fn the_sound_picture_is_seen_whole_too() {
        let plot = RgbImage::new(PLOT.0, PLOT.1);
        for span in [0.1, 7.0, 1800.0] {
            assert!(seen_whole(sound_picture(&plot, 3.0, span, 8).dimensions()));
        }
    }

    #[test]
    fn marks_are_round_and_few() {
        assert_eq!(mark_every(8.0), 1.0);
        assert_eq!(mark_every(9.0), 2.0);
        assert_eq!(mark_every(1800.0), 300.0);
        assert_eq!(mark_every(80_000.0), 10_000.0);
    }
}
