//! PMTiles v3 as the `pmtiles` Python package 3.8.2 reads and writes it: tile ids on the Hilbert
//! curve, the 127-byte header, gzip-compressed directories of varints, `find_tile`, and the writer
//! (`pmtiles.writer.Writer`) that dedups tile contents, run-length codes repeats and splits a big
//! directory into leaves. Bytes written here are the bytes the Python writer writes, gzip included
//! (zlib at level 9 with a zero mtime).

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use flate2::Compression as Level;
use flate2::GzBuilder;
use flate2::read::MultiGzDecoder;
use sha2::{Digest, Sha256};

use crate::pyjson::PyJson;

/// The header's size.
pub const HEADER_LEN: usize = 127;

/// A damaged archive: what Python raises while reading it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind}: {detail}")]
pub struct FormatError {
    /// The Python exception's class name (`MagicNumberNotFound`, `ValueError`, `EOFError`, ...).
    pub kind: &'static str,
    pub detail: String,
}

impl FormatError {
    fn new(kind: &'static str, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into() }
    }
}

/// `pmtiles.tile.Compression`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    Unknown = 0,
    None = 1,
    Gzip = 2,
    Brotli = 3,
    Zstd = 4,
}

impl Compression {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Unknown,
            1 => Self::None,
            2 => Self::Gzip,
            3 => Self::Brotli,
            4 => Self::Zstd,
            _ => return None,
        })
    }

    /// The enum member's name, as Python prints `.name`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Unknown => "UNKNOWN",
            Self::None => "NONE",
            Self::Gzip => "GZIP",
            Self::Brotli => "BROTLI",
            Self::Zstd => "ZSTD",
        }
    }
}

/// `pmtiles.tile.TileType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileType {
    Unknown = 0,
    Mvt = 1,
    Png = 2,
    Jpeg = 3,
    Webp = 4,
    Avif = 5,
    Mlt = 6,
}

impl TileType {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Unknown,
            1 => Self::Mvt,
            2 => Self::Png,
            3 => Self::Jpeg,
            4 => Self::Webp,
            5 => Self::Avif,
            6 => Self::Mlt,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Unknown => "UNKNOWN",
            Self::Mvt => "MVT",
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WEBP",
            Self::Avif => "AVIF",
            Self::Mlt => "MLT",
        }
    }
}

/// `HeaderDict`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub root_offset: u64,
    pub root_length: u64,
    pub metadata_offset: u64,
    pub metadata_length: u64,
    pub leaf_directory_offset: u64,
    pub leaf_directory_length: u64,
    pub tile_data_offset: u64,
    pub tile_data_length: u64,
    pub addressed_tiles_count: u64,
    pub tile_entries_count: u64,
    pub tile_contents_count: u64,
    pub clustered: bool,
    pub internal_compression: Compression,
    pub tile_compression: Compression,
    pub tile_type: TileType,
    pub min_zoom: u8,
    pub max_zoom: u8,
    pub min_lon_e7: i32,
    pub min_lat_e7: i32,
    pub max_lon_e7: i32,
    pub max_lat_e7: i32,
    pub center_zoom: u8,
    pub center_lon_e7: i32,
    pub center_lat_e7: i32,
}

impl Header {
    /// A header for [`Writer::finalize`]: the fields it doesn't set, the rest zero.
    pub fn for_writer(tile_type: TileType, tile_compression: Compression) -> Self {
        Self {
            root_offset: 0,
            root_length: 0,
            metadata_offset: 0,
            metadata_length: 0,
            leaf_directory_offset: 0,
            leaf_directory_length: 0,
            tile_data_offset: 0,
            tile_data_length: 0,
            addressed_tiles_count: 0,
            tile_entries_count: 0,
            tile_contents_count: 0,
            clustered: false,
            internal_compression: Compression::Gzip,
            tile_compression,
            tile_type,
            min_zoom: 0,
            max_zoom: 0,
            min_lon_e7: -1_800_000_000,
            min_lat_e7: -900_000_000,
            max_lon_e7: 1_800_000_000,
            max_lat_e7: 900_000_000,
            center_zoom: 0,
            center_lon_e7: 0,
            center_lat_e7: 0,
        }
    }
}

/// `deserialize_header` of (at least) the first 127 bytes.
pub fn deserialize_header(buf: &[u8]) -> Result<Header, FormatError> {
    if buf.len() < HEADER_LEN {
        // Python slices past the end and fails in `int.from_bytes` or indexing.
        return Err(FormatError::new("IndexError", "index out of range"));
    }
    let magic = std::str::from_utf8(&buf[..7])
        .map_err(|_| FormatError::new("UnicodeDecodeError", "'utf-8' codec can't decode the magic"))?;
    if magic != "PMTiles" {
        return Err(FormatError::new("MagicNumberNotFound", ""));
    }
    if buf[7] != 3 {
        return Err(FormatError::new("SpecVersionUnsupported", ""));
    }
    let u64_at = |pos: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&buf[pos..pos + 8]);
        u64::from_le_bytes(b)
    };
    let i32_at = |pos: usize| {
        let mut b = [0u8; 4];
        b.copy_from_slice(&buf[pos..pos + 4]);
        i32::from_le_bytes(b)
    };
    let compression = |v: u8| {
        Compression::from_u8(v)
            .ok_or_else(|| FormatError::new("ValueError", format!("{v} is not a valid Compression")))
    };
    let internal_compression = compression(buf[97])?;
    let tile_compression = compression(buf[98])?;
    let tile_type = TileType::from_u8(buf[99])
        .ok_or_else(|| FormatError::new("ValueError", format!("{} is not a valid TileType", buf[99])))?;
    Ok(Header {
        root_offset: u64_at(8),
        root_length: u64_at(16),
        metadata_offset: u64_at(24),
        metadata_length: u64_at(32),
        leaf_directory_offset: u64_at(40),
        leaf_directory_length: u64_at(48),
        tile_data_offset: u64_at(56),
        tile_data_length: u64_at(64),
        addressed_tiles_count: u64_at(72),
        tile_entries_count: u64_at(80),
        tile_contents_count: u64_at(88),
        clustered: buf[96] == 1,
        internal_compression,
        tile_compression,
        tile_type,
        min_zoom: buf[100],
        max_zoom: buf[101],
        min_lon_e7: i32_at(102),
        min_lat_e7: i32_at(106),
        max_lon_e7: i32_at(110),
        max_lat_e7: i32_at(114),
        center_zoom: buf[118],
        center_lon_e7: i32_at(119),
        center_lat_e7: i32_at(123),
    })
}

/// `serialize_header`.
pub fn serialize_header(h: &Header) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN);
    out.extend_from_slice(b"PMTiles\x03");
    for v in [
        h.root_offset,
        h.root_length,
        h.metadata_offset,
        h.metadata_length,
        h.leaf_directory_offset,
        h.leaf_directory_length,
        h.tile_data_offset,
        h.tile_data_length,
        h.addressed_tiles_count,
        h.tile_entries_count,
        h.tile_contents_count,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.push(u8::from(h.clustered));
    out.push(h.internal_compression as u8);
    out.push(h.tile_compression as u8);
    out.push(h.tile_type as u8);
    out.push(h.min_zoom);
    out.push(h.max_zoom);
    for v in [h.min_lon_e7, h.min_lat_e7, h.max_lon_e7, h.max_lat_e7] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.push(h.center_zoom);
    out.extend_from_slice(&h.center_lon_e7.to_le_bytes());
    out.extend_from_slice(&h.center_lat_e7.to_le_bytes());
    out
}

/// The tile id of `z/x/y`, or `None` where Python raises (`z > 31`, or `x`/`y` outside the zoom).
pub fn zxy_to_tileid(z: u32, x: u64, y: u64) -> Option<u64> {
    if z > 31 {
        return None;
    }
    let n = 1u64 << z;
    if x > n - 1 || y > n - 1 {
        return None;
    }
    let mut acc = ((1u64 << (z * 2)) - 1) / 3;
    let (mut x, mut y) = (x, y);
    for a in (0..z).rev() {
        let s = 1u64 << a;
        let rx = s & x;
        let ry = s & y;
        acc += ((3 * rx) ^ ry) << a;
        (x, y) = rotate(s, x, y, rx, ry);
    }
    Some(acc)
}

/// `tileid_to_zxy`, or `None` past zoom 31.
pub fn tileid_to_zxy(tile_id: u64) -> Option<(u32, u64, u64)> {
    let v = 3u128 * u128::from(tile_id) + 1;
    let z = (128 - v.leading_zeros() - 1) / 2;
    if z >= 32 {
        return None;
    }
    let acc = ((1u64 << (z * 2)) - 1) / 3;
    let mut pos = tile_id - acc;
    let (mut x, mut y) = (0u64, 0u64);
    let n = 1u64 << z;
    let mut s = 1u64;
    while s < n {
        let rx = (pos / 2) & s;
        let ry = (pos ^ rx) & s;
        (x, y) = rotate(s, x, y, rx, ry);
        x += rx;
        y += ry;
        pos >>= 1;
        s <<= 1;
    }
    Some((z, x, y))
}

fn rotate(n: u64, x: u64, y: u64, rx: u64, ry: u64) -> (u64, u64) {
    if ry == 0 {
        let (x, y) = if rx != 0 {
            (n.wrapping_sub(1).wrapping_sub(x), n.wrapping_sub(1).wrapping_sub(y))
        } else {
            (x, y)
        };
        return (y, x);
    }
    (x, y)
}

/// A directory entry. `run_length` 0 points at a leaf directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub tile_id: u64,
    pub offset: u64,
    pub length: u64,
    pub run_length: u64,
}

/// `find_tile`: the entry holding `tile_id`, or the leaf entry before it.
pub fn find_tile(entries: &[Entry], tile_id: u64) -> Option<&Entry> {
    let mut m: i64 = 0;
    let mut n: i64 = entries.len() as i64 - 1;
    while m <= n {
        let k = (n + m) >> 1;
        let e = &entries[k as usize];
        match tile_id.cmp(&e.tile_id) {
            std::cmp::Ordering::Greater => m = k + 1,
            std::cmp::Ordering::Less => n = k - 1,
            std::cmp::Ordering::Equal => return Some(e),
        }
    }
    if n >= 0 {
        let e = &entries[n as usize];
        if e.run_length == 0 || tile_id - e.tile_id < e.run_length {
            return Some(e);
        }
    }
    None
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64, FormatError> {
    let mut shift = 0u32;
    let mut result = 0u64;
    loop {
        let Some(&byte) = data.get(*pos) else {
            return Err(FormatError::new("EOFError", "unexpectedly reached end of varint stream"));
        };
        *pos += 1;
        let part = u64::from(byte & 0x7f);
        if part != 0 {
            // Python's integers have no limit; a value past 64 bits can't address anything here.
            if shift >= 64 || (part << shift) >> shift != part {
                return Err(FormatError::new("OverflowError", "varint past 64 bits"));
            }
            result |= part << shift;
        }
        shift += 7;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
    }
}

fn write_varint(out: &mut Vec<u8>, mut i: u64) {
    loop {
        let byte = (i & 0x7f) as u8;
        i >>= 7;
        if i != 0 {
            out.push(byte | 0x80);
        } else {
            out.push(byte);
            return;
        }
    }
}

/// `gzip.compress(data, mtime=0)` as Python 3.12 runs it: `zlib.compress(data, 9, wbits=31)`, so
/// the header is zlib's (operating system 3, Unix). Python 3.13 writes the header itself, with 255.
pub fn gzip_compress(data: &[u8]) -> Vec<u8> {
    let mut enc = GzBuilder::new().operating_system(3).write(Vec::new(), Level::new(9));
    // Writing into a Vec can't fail.
    let _ = enc.write_all(data);
    enc.finish().unwrap_or_default()
}

/// `gzip.decompress`: every member, CRC and size checked.
pub fn gzip_decompress(data: &[u8]) -> Result<Vec<u8>, FormatError> {
    let mut out = Vec::new();
    MultiGzDecoder::new(data)
        .read_to_end(&mut out)
        .map_err(|e| FormatError::new("BadGzipFile", e.to_string()))?;
    Ok(out)
}

/// `deserialize_directory` of a gzip-compressed directory.
pub fn deserialize_directory(buf: &[u8]) -> Result<Vec<Entry>, FormatError> {
    let data = gzip_decompress(buf)?;
    let mut pos = 0usize;
    let num = read_varint(&data, &mut pos)?;
    let mut entries: Vec<Entry> = Vec::new();
    let mut last_id = 0u64;
    for _ in 0..num {
        let tmp = read_varint(&data, &mut pos)?;
        last_id = last_id
            .checked_add(tmp)
            .ok_or_else(|| FormatError::new("OverflowError", "tile id past 64 bits"))?;
        entries.push(Entry { tile_id: last_id, offset: 0, length: 0, run_length: 0 });
    }
    for e in &mut entries {
        e.run_length = read_varint(&data, &mut pos)?;
    }
    for e in &mut entries {
        e.length = read_varint(&data, &mut pos)?;
    }
    for i in 0..entries.len() {
        let tmp = read_varint(&data, &mut pos)?;
        entries[i].offset = if i > 0 && tmp == 0 {
            entries[i - 1].offset.wrapping_add(entries[i - 1].length)
        } else if tmp == 0 {
            // Python makes the offset -1; no writer writes that.
            return Err(FormatError::new("ValueError", "first entry has offset -1"));
        } else {
            tmp - 1
        };
    }
    Ok(entries)
}

/// `serialize_directory` (entries sorted by tile id).
pub fn serialize_directory(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entries.len() as u64);
    let mut last_id = 0u64;
    for e in entries {
        write_varint(&mut out, e.tile_id.wrapping_sub(last_id));
        last_id = e.tile_id;
    }
    for e in entries {
        write_varint(&mut out, e.run_length);
    }
    for e in entries {
        write_varint(&mut out, e.length);
    }
    for (i, e) in entries.iter().enumerate() {
        if i > 0 && e.offset == entries[i - 1].offset.wrapping_add(entries[i - 1].length) {
            write_varint(&mut out, 0);
        } else {
            write_varint(&mut out, e.offset + 1);
        }
    }
    gzip_compress(&out)
}

fn build_roots_leaves(entries: &[Entry], leaf_size: usize) -> (Vec<u8>, Vec<u8>) {
    let mut root_entries = Vec::new();
    let mut leaves = Vec::new();
    for chunk in entries.chunks(leaf_size) {
        let serialized = serialize_directory(chunk);
        root_entries.push(Entry {
            tile_id: chunk[0].tile_id,
            offset: leaves.len() as u64,
            length: serialized.len() as u64,
            run_length: 0,
        });
        leaves.extend_from_slice(&serialized);
    }
    (serialize_directory(&root_entries), leaves)
}

fn optimize_directories(entries: &[Entry], target_root_len: usize) -> (Vec<u8>, Vec<u8>) {
    let test = serialize_directory(entries);
    if test.len() < target_root_len {
        return (test, Vec::new());
    }
    let mut leaf_size = 4096;
    loop {
        let (root, leaves) = build_roots_leaves(entries, leaf_size);
        if root.len() < target_root_len {
            return (root, leaves);
        }
        leaf_size *= 2;
    }
}

/// `pmtiles.writer.Writer`: tiles go to a temporary file as they come; `finalize` writes the
/// header, root directory, metadata, leaves and the tile data to `out`.
pub struct Writer<W: Write> {
    out: W,
    tile_entries: Vec<Entry>,
    // Python keys this by `hash(data)`; a digest of the bytes is the same without collisions.
    hash_to_offset: HashMap<[u8; 32], u64>,
    tile_file: File,
    offset: u64,
    addressed_tiles: u64,
    clustered: bool,
}

impl<W: Write> Writer<W> {
    pub fn new(out: W) -> io::Result<Self> {
        Ok(Self {
            out,
            tile_entries: Vec::new(),
            hash_to_offset: HashMap::new(),
            tile_file: tempfile::tempfile()?,
            offset: 0,
            addressed_tiles: 0,
            clustered: true,
        })
    }

    pub fn write_tile(&mut self, tile_id: u64, data: &[u8]) -> io::Result<()> {
        if self.tile_entries.last().is_some_and(|last| tile_id < last.tile_id) {
            self.clustered = false;
        }
        let digest: [u8; 32] = Sha256::digest(data).into();
        if let Some(&found) = self.hash_to_offset.get(&digest) {
            // A repeat: Python reads `tile_entries[-1]`, which exists once anything is stored.
            if let Some(last) = self.tile_entries.last_mut() {
                if tile_id == last.tile_id + last.run_length && last.offset == found {
                    last.run_length += 1;
                } else {
                    self.tile_entries.push(Entry {
                        tile_id,
                        offset: found,
                        length: data.len() as u64,
                        run_length: 1,
                    });
                }
            }
        } else {
            self.tile_file.write_all(data)?;
            self.tile_entries.push(Entry {
                tile_id,
                offset: self.offset,
                length: data.len() as u64,
                run_length: 1,
            });
            self.hash_to_offset.insert(digest, self.offset);
            self.offset += data.len() as u64;
        }
        self.addressed_tiles += 1;
        Ok(())
    }

    /// `finalize(header, metadata)`; returns the header written (Python updates the dict it was
    /// given in place).
    pub fn finalize(mut self, mut header: Header, metadata: &PyJson) -> io::Result<(Header, W)> {
        header.addressed_tiles_count = self.addressed_tiles;
        header.tile_entries_count = self.tile_entries.len() as u64;
        header.tile_contents_count = self.hash_to_offset.len() as u64;
        let mut entries = self.tile_entries.clone();
        entries.sort_by_key(|e| e.tile_id);
        let zoom =
            |e: Option<&Entry>| e.and_then(|e| tileid_to_zxy(e.tile_id)).map_or(0, |(z, _, _)| z as u8);
        header.min_zoom = zoom(entries.first());
        header.max_zoom = zoom(entries.last());
        let (root, leaves) = optimize_directories(&entries, 16384 - HEADER_LEN);
        let metadata = gzip_compress(metadata.dumps(None).as_bytes());
        header.clustered = self.clustered;
        header.internal_compression = Compression::Gzip;
        header.root_offset = HEADER_LEN as u64;
        header.root_length = root.len() as u64;
        header.metadata_offset = header.root_offset + header.root_length;
        header.metadata_length = metadata.len() as u64;
        header.leaf_directory_offset = header.metadata_offset + header.metadata_length;
        header.leaf_directory_length = leaves.len() as u64;
        header.tile_data_offset = header.leaf_directory_offset + header.leaf_directory_length;
        header.tile_data_length = self.offset;
        self.out.write_all(&serialize_header(&header))?;
        self.out.write_all(&root)?;
        self.out.write_all(&metadata)?;
        self.out.write_all(&leaves)?;
        self.tile_file.seek(SeekFrom::Start(0))?;
        io::copy(&mut self.tile_file, &mut self.out)?;
        self.out.flush()?;
        Ok((header, self.out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_ids_round_trip() {
        assert_eq!(zxy_to_tileid(0, 0, 0), Some(0));
        assert_eq!(zxy_to_tileid(1, 0, 0), Some(1));
        assert_eq!(zxy_to_tileid(1, 0, 1), Some(2));
        assert_eq!(zxy_to_tileid(2, 0, 0), Some(5));
        assert_eq!(zxy_to_tileid(1, 2, 0), None);
        assert_eq!(zxy_to_tileid(32, 0, 0), None);
        for id in [0u64, 1, 2, 3, 4, 5, 20, 21, 1000, 123_456_789, (1u64 << 62) / 3 * 2] {
            let (z, x, y) = tileid_to_zxy(id).unwrap_or((99, 0, 0));
            assert_eq!(zxy_to_tileid(z, x, y), Some(id), "{id}");
        }
    }

    #[test]
    fn directories_round_trip() {
        let entries = vec![
            Entry { tile_id: 0, offset: 0, length: 10, run_length: 1 },
            Entry { tile_id: 1, offset: 10, length: 5, run_length: 3 },
            Entry { tile_id: 9, offset: 0, length: 10, run_length: 0 },
        ];
        assert_eq!(deserialize_directory(&serialize_directory(&entries)), Ok(entries.clone()));
        assert_eq!(find_tile(&entries, 3).map(|e| e.tile_id), Some(1));
        assert_eq!(find_tile(&entries, 4), None);
        assert_eq!(find_tile(&entries, 100).map(|e| e.tile_id), Some(9));
    }
}
