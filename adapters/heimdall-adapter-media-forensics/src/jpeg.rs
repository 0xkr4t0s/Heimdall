//! What a JPEG file says about its own compression, and JPEG's arithmetic: the 8×8 DCT and the
//! quantisation tables of the Independent JPEG Group's quality scale.

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

/// A quantisation table, row by row.
pub type Table = [u16; 64];

/// ITU-T T.81 table K.1, which the quality scale scales for luminance.
pub const LUMINANCE: Table = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17,
    22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78,
    87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

/// Table K.2, for chrominance.
pub const CHROMINANCE: Table = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// Where each value of a DQT segment goes (zigzag order to row by row).
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7,
    14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39,
    46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// `base` at a quality from 1 to 100, as libjpeg's `jpeg_set_quality` scales it.
pub fn scaled(base: &Table, quality: u8) -> Table {
    let q = u32::from(quality.clamp(1, 100));
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    base.map(|v| ((u32::from(v) * scale + 50) / 100).clamp(1, 255) as u16)
}

/// The quality whose table is nearest `table`, and whether it is that table exactly.
pub fn quality_of(table: &Table, base: &Table) -> (u8, bool) {
    let distance =
        |q: u8| -> u32 { scaled(base, q).iter().zip(table).map(|(a, b)| u32::from(a.abs_diff(*b))).sum() };
    let best = (1..=100).rev().min_by_key(|&q| distance(q)).unwrap_or(100);
    (best, distance(best) == 0)
}

/// How a JPEG file was compressed, from its headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quantisation {
    /// The quality on libjpeg's scale whose luminance table is nearest the file's.
    pub quality: u8,
    /// The tables are exactly libjpeg's for that quality. Cameras and some editors use their own.
    pub standard_tables: bool,
    pub luminance_table: Vec<u16>,
    pub chrominance_table: Option<Vec<u16>>,
    /// The chrominance subsampling, e.g. "4:2:0"; none for a greyscale image.
    pub subsampling: Option<String>,
    pub progressive: bool,
}

/// Reads the headers up to the first scan. None when they hold no usable table.
pub fn quantisation(raw: &[u8]) -> Option<Quantisation> {
    let mut tables: [Option<Table>; 4] = [None; 4];
    // (sampling factors, table index) of each component
    let mut components: Vec<(u8, usize)> = Vec::new();
    let mut progressive = false;
    let mut at = raw.starts_with(&[0xFF, 0xD8]).then_some(2)?;
    loop {
        if *raw.get(at)? != 0xFF {
            return None;
        }
        let marker = *raw.get(at + 1)?;
        if marker == 0xFF {
            at += 1; // fill byte
            continue;
        }
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            at += 2; // no length
            continue;
        }
        let length = usize::from(u16::from_be_bytes([*raw.get(at + 2)?, *raw.get(at + 3)?]));
        let body = raw.get(at + 4..at + 2 + length)?;
        match marker {
            0xDB => read_tables(body, &mut tables),
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                progressive = matches!(marker, 0xC2 | 0xC6 | 0xCA | 0xCE);
                components = body.get(6..)?.chunks_exact(3).map(|c| (c[1], usize::from(c[2] & 3))).collect();
            }
            0xDA | 0xD9 => break,
            _ => {}
        }
        at += 2 + length;
    }
    let luminance = tables[components.first()?.1]?;
    let chrominance = components.get(1).and_then(|c| tables[c.1]);
    let (quality, exact) = quality_of(&luminance, &LUMINANCE);
    let chroma_exact = chrominance.is_none_or(|t| t == scaled(&CHROMINANCE, quality));
    Some(Quantisation {
        quality,
        standard_tables: exact && chroma_exact,
        luminance_table: luminance.to_vec(),
        chrominance_table: chrominance.map(|t| t.to_vec()),
        subsampling: (components.len() >= 3).then(|| subsampling(components[0].0, components[1].0)),
        progressive,
    })
}

fn read_tables(mut body: &[u8], tables: &mut [Option<Table>; 4]) {
    while let Some((&head, rest)) = body.split_first() {
        let wide = head >> 4 != 0;
        let size = if wide { 128 } else { 64 };
        let Some(values) = rest.get(..size) else { return };
        let mut table = [0u16; 64];
        for (i, &to) in ZIGZAG.iter().enumerate() {
            table[to] = if wide {
                u16::from_be_bytes([values[2 * i], values[2 * i + 1]])
            } else {
                u16::from(values[i])
            };
        }
        tables[usize::from(head & 3)] = Some(table);
        body = &rest[size..];
    }
}

/// The usual name of the sampling factors, e.g. 2×2 luma to 1×1 chroma is "4:2:0".
fn subsampling(luma: u8, chroma: u8) -> String {
    let ratio = |shift: u8| f32::from(luma >> shift & 15) / f32::from((chroma >> shift & 15).max(1));
    match (ratio(4), ratio(0)) {
        (1.0, 1.0) => "4:4:4".to_owned(),
        (2.0, 1.0) => "4:2:2".to_owned(),
        (2.0, 2.0) => "4:2:0".to_owned(),
        (4.0, 1.0) => "4:1:1".to_owned(),
        (1.0, 2.0) => "4:4:0".to_owned(),
        (h, v) => format!("{h}x{v}"),
    }
}

/// An 8×8 block, row by row.
pub type Block = [f32; 64];

/// The orthonormal DCT-II matrix: `COSINES[u][x]`.
static COSINES: LazyLock<[[f32; 8]; 8]> = LazyLock::new(|| {
    std::array::from_fn(|u| {
        std::array::from_fn(|x| {
            let scale = if u == 0 { (1.0f64 / 8.0).sqrt() } else { 0.5 };
            (scale * ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos()) as f32
        })
    })
});

/// The forward DCT, scaled as JPEG scales it (which is orthonormal, so a block's squared error is
/// the same in coefficients and in pixels).
pub fn dct(block: &Block) -> Block {
    let c = &*COSINES;
    let mut rows = [0f32; 64]; // rows[u][x] = sum over y of c[u][y] * block[y][x]
    for u in 0..8 {
        for y in 0..8 {
            for x in 0..8 {
                rows[u * 8 + x] += c[u][y] * block[y * 8 + x];
            }
        }
    }
    let mut out = [0f32; 64];
    for u in 0..8 {
        for x in 0..8 {
            for v in 0..8 {
                out[u * 8 + v] += rows[u * 8 + x] * c[v][x];
            }
        }
    }
    out
}

/// The inverse of [`dct`].
pub fn inverse_dct(coefficients: &Block) -> Block {
    let c = &*COSINES;
    let mut rows = [0f32; 64];
    for y in 0..8 {
        for u in 0..8 {
            for v in 0..8 {
                rows[y * 8 + v] += c[u][y] * coefficients[u * 8 + v];
            }
        }
    }
    let mut out = [0f32; 64];
    for y in 0..8 {
        for v in 0..8 {
            for x in 0..8 {
                out[y * 8 + x] += rows[y * 8 + v] * c[v][x];
            }
        }
    }
    out
}

/// The nearest whole number, for values well inside ±2^22. Adding and taking away 1.5·2^23 leaves no
/// room for a fraction; unlike `f32::round` it needs no call, so loops over it vectorise.
pub fn round(value: f32) -> f32 {
    const NO_FRACTION: f32 = 12_582_912.0;
    (value + NO_FRACTION) - NO_FRACTION
}

/// The coefficients after rounding to multiples of the table's steps.
pub fn quantised(coefficients: &Block, table: &[f32; 64]) -> Block {
    std::array::from_fn(|i| round(coefficients[i] / table[i]) * table[i])
}

/// A table's steps as floats.
pub fn steps(table: &Table) -> [f32; 64] {
    table.map(f32::from)
}
