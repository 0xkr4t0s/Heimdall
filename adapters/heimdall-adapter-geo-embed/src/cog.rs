//! The embedding files: Cloud Optimized GeoTIFFs of 64 signed bytes per 10 m pixel, with coarser
//! copies of themselves (each pixel the unit-length mean of the ones under it), cut into square
//! tiles, one band per tile, packed with zstd.
//!
//! Only what these files use is read, from the head of the file: the layout of each copy and where
//! each tile lies. Anything else is refused by name, so a change of format is an error and never a
//! wrong picture. The rows may run from south to north, and in these files they do.

use std::ops::Range;

use heimdall_adapter_sdk::AdapterError;

/// Values per pixel.
pub const BANDS: usize = 64;
/// What a pixel without data holds, in every band.
pub const NO_DATA: i8 = -128;

/// The file's full resolution or one of its coarser copies.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub width: usize,
    pub height: usize,
    /// Side of a tile, pixels.
    pub tile: usize,
    /// Pixel size, metres.
    pub resolution: f64,
    zstd: bool,
    offsets: Vec<u64>,
    lengths: Vec<u64>,
}

impl Level {
    pub fn tiles_across(&self) -> usize {
        self.width.div_ceil(self.tile)
    }

    fn tiles_down(&self) -> usize {
        self.height.div_ceil(self.tile)
    }

    /// Where a tile's band lies in the file; None where the file leaves it out (no data there).
    pub fn range(&self, tile: usize, band: usize) -> Option<Range<u64>> {
        let i = band * self.tiles_across() * self.tiles_down() + tile;
        let (start, length) = (self.offsets[i], self.lengths[i]);
        (length > 0).then(|| start..start + length)
    }

    /// A tile's band, unpacked: `tile` × `tile` values, row by row as the file has them.
    pub fn decode(&self, raw: &[u8]) -> Result<Vec<i8>, AdapterError> {
        let size = self.tile * self.tile;
        let bytes = if self.zstd {
            zstd::bulk::decompress(raw, size).map_err(|e| bad(format!("a tile can't be unpacked: {e}")))?
        } else {
            raw.to_vec()
        };
        if bytes.len() != size {
            return Err(bad(format!("a tile holds {} values, not {size}", bytes.len())));
        }
        Ok(bytes.into_iter().map(u8::cast_signed).collect())
    }
}

/// The head of a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Cog {
    /// The easting of the first column's edge and the northing of the first row's.
    pub origin: (f64, f64),
    /// True when the first row is the southernmost.
    pub south_up: bool,
    /// Finest first.
    pub levels: Vec<Level>,
}

/// Why a head couldn't be read.
#[derive(Debug)]
pub enum HeadError {
    /// More of the file is needed: at least this many bytes from its start.
    Short(usize),
    Bad(AdapterError),
}

fn bad(what: impl std::fmt::Display) -> AdapterError {
    AdapterError::parse_error(format!("satellite embedding file: {what}"))
}

fn refuse<T>(what: impl std::fmt::Display) -> Result<T, HeadError> {
    Err(HeadError::Bad(bad(what)))
}

/// More than the biggest head there can be: 14 copies of 64 bands.
const MAX_HEAD: usize = 4 << 20;

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn get(&self, start: u64, length: usize) -> Result<&'a [u8], HeadError> {
        let start = usize::try_from(start).ok().filter(|s| *s <= MAX_HEAD);
        let Some((start, end)) = start.and_then(|s| Some((s, s.checked_add(length)?))) else {
            return refuse("its head points outside itself");
        };
        if end > MAX_HEAD {
            return refuse("its head is too long");
        }
        self.0.get(start..end).ok_or(HeadError::Short(end))
    }

    fn uint(&self, start: u64, size: usize) -> Result<u64, HeadError> {
        let mut out = [0; 8];
        out[..size].copy_from_slice(self.get(start, size)?);
        Ok(u64::from_le_bytes(out))
    }
}

/// One directory entry.
struct Entry {
    tag: u64,
    kind: u64,
    count: usize,
    /// Where the values lie.
    at: u64,
}

impl Entry {
    fn size(&self) -> Result<usize, HeadError> {
        match self.kind {
            1 | 2 | 6 | 7 => Ok(1),
            3 | 8 => Ok(2),
            4 | 9 | 11 => Ok(4),
            5 | 10 | 12 | 16..=18 => Ok(8),
            other => refuse(format!("unknown field type {other}")),
        }
    }

    fn uints(&self, file: &Bytes) -> Result<Vec<u64>, HeadError> {
        if !matches!(self.kind, 1 | 3 | 4 | 16) {
            return refuse(format!("tag {} is not a whole number", self.tag));
        }
        let size = self.size()?;
        let raw = file.get(self.at, self.count.saturating_mul(size))?;
        Ok(raw
            .chunks_exact(size)
            .map(|c| {
                let mut out = [0; 8];
                out[..size].copy_from_slice(c);
                u64::from_le_bytes(out)
            })
            .collect())
    }

    fn doubles(&self, file: &Bytes) -> Result<Vec<f64>, HeadError> {
        if self.kind != 12 {
            return refuse(format!("tag {} is not a list of doubles", self.tag));
        }
        let raw = file.get(self.at, self.count.saturating_mul(8))?;
        Ok(raw.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect())
    }

    fn text(&self, file: &Bytes) -> Result<String, HeadError> {
        let raw = file.get(self.at, self.count)?;
        Ok(String::from_utf8_lossy(raw).trim_end_matches('\0').trim().to_owned())
    }
}

/// The directories of a TIFF or BigTIFF file, in file order.
fn directories(file: &Bytes) -> Result<Vec<Vec<Entry>>, HeadError> {
    // Sizes of: an offset, the entry count, an entry's own count.
    let (big, mut next) = match file.get(0, 4)? {
        b"II\x2b\0" => (true, file.uint(8, 8)?),
        b"II\x2a\0" => (false, file.uint(4, 4)?),
        _ => return refuse("not a little-endian TIFF"),
    };
    let (word, head, entry) = if big { (8, 8, 20) } else { (4, 2, 12) };
    let mut out = Vec::new();
    while next != 0 {
        if out.len() == 32 {
            return refuse("too many copies");
        }
        let count = file.uint(next, head)?;
        if count > 200 {
            return refuse("too many tags");
        }
        let mut entries = Vec::new();
        for i in 0..count {
            let at = next + head as u64 + i * entry;
            let count = usize::try_from(file.uint(at + 4, word)?).unwrap_or(usize::MAX);
            let mut e = Entry { tag: file.uint(at, 2)?, kind: file.uint(at + 2, 2)?, count, at: 0 };
            let inline = at + 4 + word as u64;
            e.at = if e.size()?.saturating_mul(count) <= word { inline } else { file.uint(inline, word)? };
            entries.push(e);
        }
        out.push(entries);
        next = file.uint(next + head as u64 + count * entry, word)?;
    }
    Ok(out)
}

struct Directory<'a> {
    file: &'a Bytes<'a>,
    entries: &'a [Entry],
}

impl Directory<'_> {
    fn entry(&self, tag: u64) -> Option<&Entry> {
        self.entries.iter().find(|e| e.tag == tag)
    }

    fn uints(&self, tag: u64) -> Result<Vec<u64>, HeadError> {
        self.entry(tag).map_or(Ok(Vec::new()), |e| e.uints(self.file))
    }

    fn uint(&self, tag: u64, default: u64) -> Result<u64, HeadError> {
        Ok(self.uints(tag)?.first().copied().unwrap_or(default))
    }

    /// Checks a tag whose every value must be `want`.
    fn expect(&self, tag: u64, name: &str, want: u64, default: u64) -> Result<(), HeadError> {
        let values = self.uints(tag)?;
        let values = if values.is_empty() { vec![default] } else { values };
        match values.iter().find(|v| **v != want) {
            Some(other) => refuse(format!("{name} is {other}, not {want}")),
            None => Ok(()),
        }
    }

    fn side(&self, tag: u64) -> Result<usize, HeadError> {
        match self.uint(tag, 0)? {
            n @ 1..=65_536 => Ok(usize::try_from(n).unwrap_or(1)),
            n => refuse(format!("a side of {n} pixels")),
        }
    }

    fn level(&self, resolution: f64) -> Result<Level, HeadError> {
        self.expect(258, "bits per value", 8, 1)?;
        self.expect(277, "values per pixel", BANDS as u64, 1)?;
        self.expect(284, "band layout", 2, 1)?;
        self.expect(317, "predictor", 1, 1)?;
        self.expect(339, "value type", 2, 1)?;
        let zstd = match self.uint(259, 1)? {
            50000 => true,
            1 => false,
            other => return refuse(format!("compression {other}, not zstd")),
        };
        if let Some(e) = self.entry(42113) {
            let marker = e.text(self.file)?;
            if marker != NO_DATA.to_string() {
                return refuse(format!("its no-data value is {marker:?}, not {NO_DATA}"));
            }
        }
        let tile = self.side(322)?;
        if self.side(323)? != tile || tile > 4096 {
            return refuse("tiles that aren't squares of at most 4,096 pixels");
        }
        let level = Level {
            width: self.side(256)?,
            height: self.side(257)?,
            tile,
            resolution,
            zstd,
            offsets: self.uints(324)?,
            lengths: self.uints(325)?,
        };
        let tiles = level.tiles_across() * level.tiles_down() * BANDS;
        if level.offsets.len() != tiles || level.lengths.len() != tiles {
            return refuse(format!("it should list {tiles} tiles"));
        }
        // A band of a tile is at most a little longer packed than unpacked.
        if level.lengths.iter().any(|n| *n > (tile * tile + 65_536) as u64) {
            return refuse("a tile that is too long");
        }
        Ok(level)
    }

    /// The first pixel's corner and the pixel's width and signed height, metres.
    fn placement(&self) -> Result<(f64, f64, f64, f64), HeadError> {
        if let Some(e) = self.entry(34264) {
            let m = e.doubles(self.file)?;
            if m.len() != 16 || m[1] != 0.0 || m[4] != 0.0 {
                return refuse("it is placed at an angle");
            }
            return Ok((m[3], m[7], m[0], m[5]));
        }
        let (Some(scale), Some(tie)) = (self.entry(33550), self.entry(33922)) else {
            return refuse("it says nothing about where it lies");
        };
        let (scale, tie) = (scale.doubles(self.file)?, tie.doubles(self.file)?);
        if scale.len() < 2 || tie.len() != 6 || tie[0] != 0.0 || tie[1] != 0.0 {
            return refuse("it is placed in a way not known here");
        }
        Ok((tie[3], tie[4], scale[0], -scale[1]))
    }
}

/// Reads the head of a file from its first bytes.
pub fn parse(start: &[u8]) -> Result<Cog, HeadError> {
    let file = Bytes(start);
    let directories = directories(&file)?;
    let mut levels: Vec<Level> = Vec::new();
    let mut origin = None;
    for entries in &directories {
        let dir = Directory { file: &file, entries };
        // A mask or another kind of picture beside the data.
        if dir.uint(254, 0)? & !1 != 0 {
            continue;
        }
        let Some((_, full, pixel)) = origin else {
            let (x, y, w, h) = dir.placement()?;
            if !(w > 0.0 && w == h.abs()) {
                return refuse("its pixels aren't square");
            }
            let level = dir.level(w)?;
            origin = Some(((x, y, h > 0.0), level.width, w));
            levels.push(level);
            continue;
        };
        #[allow(clippy::cast_precision_loss)] // sides of at most 65,536
        let resolution = pixel * full as f64 / dir.side(256)? as f64;
        levels.push(dir.level(resolution)?);
    }
    let Some(((x, y, south_up), ..)) = origin else {
        return refuse("no picture in it");
    };
    Ok(Cog { origin: (x, y), south_up, levels })
}
