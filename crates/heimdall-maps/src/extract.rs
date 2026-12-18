//! Cut a PMTiles v3 extract out of a remote archive with HTTP range requests (13 §8, MG.4), ported
//! from `maps/extract.py`.
//!
//! `heimdall map fetch-basemap` uses this to take the whole world down to a low zoom plus an area of
//! interest down to street level from a Protomaps planet build, without downloading the planet. The
//! directories are read first, only the leaves that hold wanted tiles are fetched, and tile data
//! comes in merged ranges. Tile bytes are copied as they are (still compressed), so the extract has
//! the source's tile type and compression.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::BufWriter;
use std::os::unix::fs::FileExt;
use std::path::Path;

use async_trait::async_trait;
use futures::stream::{self, StreamExt, TryStreamExt};
use heimdall_imaging::tilemath::{BBox, MAX_LAT, tile_count, tiles_in_bbox};

use crate::MapError;
use crate::pmtiles::{
    Compression, Entry, HEADER_LEN, Header, Writer, deserialize_directory, deserialize_header, find_tile,
    gzip_decompress, zxy_to_tileid,
};
use crate::pyfmt::{grouped, grouped_1dp};
use crate::pyjson::{LoadError, PyJson, loads_bytes};

/// The spec keeps the header and root directory within the first 16 KiB.
pub const HEADER_PREFETCH: u64 = 16384;
pub const MAX_DEPTH: usize = 4;
/// Merge tile reads whose gap is at most this ...
pub const SPAN_GAP: u64 = 64 * 1024;
/// ... into requests of at most this many bytes.
pub const SPAN_MAX: u64 = 8 * 1024 * 1024;
pub const READ_CONCURRENCY: usize = 4;

/// Reads byte ranges of an archive.
#[async_trait]
pub trait RangeReader: Send + Sync {
    async fn read(&self, offset: u64, length: u64) -> Result<Vec<u8>, MapError>;
}

/// What an extract will hold.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractPlan {
    pub world_zoom: u32,
    pub bbox: Option<BBox>,
    pub max_zoom: u32,
    /// Tile ids asked for (not all exist in the source: oceans may be run-length coded).
    pub tiles: u64,
}

/// What an extract did.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractStats {
    pub tiles: u64,
    pub unique: u64,
    pub bytes: u64,
    pub requests: u64,
    /// The header written (`stats.header` in Python, with enum names).
    pub header: Option<Header>,
}

fn zoom_ids(z: u32) -> std::ops::Range<u64> {
    let start = zxy_to_tileid(z, 0, 0).unwrap_or(0);
    start..start + (1u64 << z) * (1u64 << z)
}

/// `plan()`: zooms clamped to what the source has; refused over `max_tiles`.
pub fn plan(
    world_zoom: u32,
    bbox: Option<BBox>,
    max_zoom: u32,
    source_max_zoom: u32,
    max_tiles: u64,
) -> Result<ExtractPlan, MapError> {
    let world_zoom = world_zoom.min(source_max_zoom);
    let max_zoom = if bbox.is_some() { max_zoom.min(source_max_zoom) } else { world_zoom };
    let mut count: u64 = (0..=world_zoom).map(|z| zoom_ids(z).end - zoom_ids(z).start).sum();
    if let Some(b) = &bbox {
        count += (world_zoom + 1..=max_zoom).map(|z| tile_count(b, z)).sum::<u64>();
    }
    if count > max_tiles {
        return Err(MapError::Extract(format!(
            "the extract would hold {} tiles (limit {}); use a smaller bbox or a lower max zoom",
            grouped(count),
            grouped(max_tiles)
        )));
    }
    Ok(ExtractPlan { world_zoom, bbox, max_zoom, tiles: count })
}

/// `wanted_ids()`: sorted, without repeats.
pub fn wanted_ids(p: &ExtractPlan) -> Vec<u64> {
    let mut ids: BTreeSet<u64> = BTreeSet::new();
    for z in 0..=p.world_zoom {
        ids.extend(zoom_ids(z));
    }
    if let Some(b) = &p.bbox {
        for z in p.world_zoom + 1..=p.max_zoom {
            ids.extend(tiles_in_bbox(b, z).filter_map(|(x, y)| zxy_to_tileid(z, x, y)));
        }
    }
    ids.into_iter().collect()
}

/// `read_header()`: the header and the first 16 KiB.
pub async fn read_header(reader: &dyn RangeReader) -> Result<(Header, Vec<u8>), MapError> {
    let head = reader.read(0, HEADER_PREFETCH).await?;
    if head.len() < HEADER_LEN {
        return Err(MapError::Extract("not a PMTiles archive: too short".to_owned()));
    }
    let header = deserialize_header(&head[..HEADER_LEN])
        .map_err(|e| MapError::Extract(format!("not a PMTiles v3 archive ({})", e.kind)))?;
    if header.internal_compression != Compression::Gzip {
        return Err(MapError::Extract(format!(
            "unsupported directory compression {}",
            header.internal_compression.name()
        )));
    }
    Ok((header, head))
}

async fn gather<K, F, Fut>(keys: Vec<K>, fetch: F) -> Result<Vec<Vec<u8>>, MapError>
where
    F: Fn(K) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, MapError>>,
{
    stream::iter(keys.into_iter().map(fetch)).buffered(READ_CONCURRENCY).try_collect().await
}

/// `(tile_id, data offset, length)` for each wanted id the archive holds.
async fn resolve(
    reader: &dyn RangeReader,
    header: &Header,
    head: &[u8],
    ids: Vec<u64>,
    stats: &mut ExtractStats,
) -> Result<Vec<(u64, u64, u64)>, MapError> {
    let (ro, rl) = (header.root_offset, header.root_length);
    let root_raw = match ro.checked_add(rl) {
        Some(end) if end <= head.len() as u64 => head[ro as usize..end as usize].to_vec(),
        _ => {
            let raw = reader.read(ro, rl).await?;
            stats.requests += 1;
            raw
        }
    };
    let mut found = Vec::new();
    let mut pending: Vec<(Vec<Entry>, Vec<u64>)> = vec![(deserialize_directory(&root_raw)?, ids)];
    let leaf_base = header.leaf_directory_offset;
    for _depth in 0..MAX_DEPTH {
        if pending.is_empty() {
            break;
        }
        let mut next: BTreeMap<(u64, u64), Vec<u64>> = BTreeMap::new();
        for (entries, group) in &pending {
            for &tid in group {
                let Some(entry) = find_tile(entries, tid) else { continue };
                if entry.run_length == 0 {
                    next.entry((entry.offset, entry.length)).or_default().push(tid);
                } else {
                    found.push((tid, entry.offset, entry.length));
                }
            }
        }
        let leaves: Vec<(u64, u64)> = next.keys().copied().collect();
        let raws = gather(leaves.clone(), |(off, len)| reader.read(leaf_base.wrapping_add(off), len)).await?;
        stats.requests += leaves.len() as u64;
        pending = Vec::with_capacity(leaves.len());
        for (key, raw) in leaves.iter().zip(raws) {
            let group = next.remove(key).unwrap_or_default();
            pending.push((deserialize_directory(&raw)?, group));
        }
    }
    if !pending.is_empty() {
        return Err(MapError::Extract("directory nesting deeper than the spec allows".to_owned()));
    }
    Ok(found)
}

/// A merged read: `(start, length, members)`, each member an `(offset, length)` read.
pub type Span = (u64, u64, Vec<(u64, u64)>);

/// `_spans()`: sorted `(offset, length)` reads merged into `(start, length, members)` spans.
pub fn spans(chunks: &[(u64, u64)]) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    for &(off, length) in chunks {
        if let Some((start, slen, members)) = spans.last_mut() {
            let end = *start + *slen;
            // Python's integers: the gap may be negative (an overlapping chunk).
            let gap = i128::from(off) - i128::from(end);
            if gap <= i128::from(SPAN_GAP)
                && i128::from(off + length) - i128::from(*start) <= i128::from(SPAN_MAX)
            {
                *slen = end.max(off + length) - *start;
                members.push((off, length));
                continue;
            }
        }
        spans.push((off, length, vec![(off, length)]));
    }
    spans
}

/// Options of [`extract`].
#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub world_zoom: u32,
    pub bbox: Option<BBox>,
    pub max_zoom: u32,
    pub max_tiles: u64,
    /// Merged into the source's metadata (`dict.update`).
    pub extra_metadata: Option<PyJson>,
}

/// Write the extract to `out` (via `<out>.part` next to it, renamed when complete). `say` hears the
/// progress lines Python prints.
pub async fn extract(
    reader: &dyn RangeReader,
    out: &Path,
    options: &ExtractOptions,
    say: &(dyn Fn(&str) + Send + Sync),
) -> Result<ExtractStats, MapError> {
    let mut stats = ExtractStats { tiles: 0, unique: 0, bytes: 0, requests: 1, header: None };
    let (header, head) = read_header(reader).await?;
    let p = plan(
        options.world_zoom,
        options.bbox,
        options.max_zoom,
        u32::from(header.max_zoom),
        options.max_tiles,
    )?;
    let ids = wanted_ids(&p);
    say(&format!(
        "reading directories for {} tiles (world to z{}, bbox to z{})",
        grouped(ids.len() as u64),
        p.world_zoom,
        p.max_zoom
    ));
    let mut found = resolve(reader, &header, &head, ids, &mut stats).await?;
    if found.is_empty() {
        return Err(MapError::Extract("the archive holds none of the wanted tiles".to_owned()));
    }

    let base = header.tile_data_offset;
    let unique: Vec<(u64, u64)> =
        found.iter().map(|&(_, off, len)| (off, len)).collect::<BTreeSet<_>>().into_iter().collect();
    let mut local: HashMap<(u64, u64), u64> = HashMap::with_capacity(unique.len());
    let mut pos = 0u64;
    for &chunk in &unique {
        local.insert(chunk, pos);
        pos += chunk.1;
    }
    let spans = spans(&unique);
    say(&format!("fetching {} MB of tile data in {} requests", grouped_1dp(pos as f64 / 1e6), spans.len()));

    let parent = out.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let data = tempfile::tempfile_in(parent)?;
    let span_count = spans.len() as u64;
    let data_ref = &data;
    let local_ref = &local;
    stream::iter(spans.into_iter().map(|(start, length, members)| async move {
        let raw = reader.read(base.wrapping_add(start), length).await?;
        if raw.len() as u64 != length {
            return Err(MapError::Extract(format!(
                "short read at {}: {} of {length} bytes",
                base.wrapping_add(start),
                raw.len()
            )));
        }
        for (off, ln) in members {
            let from = (off - start) as usize;
            data_ref.write_all_at(&raw[from..from + ln as usize], local_ref[&(off, ln)])?;
        }
        Ok::<(), MapError>(())
    }))
    .buffered(READ_CONCURRENCY)
    .try_collect::<Vec<()>>()
    .await?;
    stats.requests += span_count;

    let mut tmp_name = out.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    tmp_name.push(".part");
    let tmp = out.with_file_name(tmp_name);
    found.sort_unstable();
    let fh = BufWriter::new(File::create(&tmp)?);
    let mut writer = Writer::new(fh)?;
    for &(tid, off, length) in &found {
        let mut buf = vec![0u8; length as usize];
        data.read_exact_at(&mut buf, local[&(off, length)])?;
        writer.write_tile(tid, &buf)?;
    }
    let out_header = out_header(&header, &p);
    let mut metadata = metadata(reader, &header).await?;
    if let Some(extra) = &options.extra_metadata {
        metadata.update(extra.clone());
    }
    let (written, _) = writer.finalize(out_header, &metadata)?;
    std::fs::rename(&tmp, out)?;

    stats.tiles = found.len() as u64;
    stats.unique = unique.len() as u64;
    stats.bytes = std::fs::metadata(out)?.len();
    stats.header = Some(written);
    Ok(stats)
}

/// `_out_header()`: the source's header, bounds set to the whole world and the centre on the bbox.
pub fn out_header(src: &Header, p: &ExtractPlan) -> Header {
    let mut h = src.clone();
    let e7 = 10_000_000.0_f64;
    h.min_lon_e7 = -180 * 10_000_000;
    h.min_lat_e7 = (-MAX_LAT * e7) as i32;
    h.max_lon_e7 = 180 * 10_000_000;
    h.max_lat_e7 = (MAX_LAT * e7) as i32;
    if let Some(b) = &p.bbox {
        let east = if b.west <= b.east { b.east } else { b.east + 360.0 };
        let mut lon = (b.west + east) / 2.0;
        if lon > 180.0 {
            lon -= 360.0;
        }
        h.center_lon_e7 = (lon * e7) as i32;
        h.center_lat_e7 = ((b.south + b.north) / 2.0 * e7) as i32;
        h.center_zoom = p.max_zoom.min((p.world_zoom + 2).max(10)) as u8;
    } else {
        h.center_lon_e7 = 0;
        h.center_lat_e7 = 0;
        h.center_zoom = 2.min(p.world_zoom) as u8;
    }
    h
}

/// `_metadata()`: the source's metadata object; anything that doesn't read is `{}`.
async fn metadata(reader: &dyn RangeReader, header: &Header) -> Result<PyJson, MapError> {
    if header.metadata_length == 0 {
        return Ok(PyJson::Object(Vec::new()));
    }
    let mut raw = reader.read(header.metadata_offset, header.metadata_length).await?;
    if header.internal_compression == Compression::Gzip {
        match gzip_decompress(&raw) {
            Ok(d) => raw = d,
            Err(_) => return Ok(PyJson::Object(Vec::new())),
        }
    }
    match loads_bytes(&raw) {
        Ok(v @ PyJson::Object(_)) => Ok(v),
        Ok(_) | Err(LoadError::Value(_)) => Ok(PyJson::Object(Vec::new())),
        Err(LoadError::Recursion) => Err(MapError::Other("RecursionError reading the metadata".to_owned())),
    }
}

/// `local_header()`: the header of a local archive (for the API's map config).
pub fn local_header(path: &Path) -> Result<Header, MapError> {
    use std::io::Read;
    let mut buf = Vec::with_capacity(HEADER_LEN);
    File::open(path)?.take(HEADER_LEN as u64).read_to_end(&mut buf)?;
    if buf.len() != HEADER_LEN {
        return Err(MapError::Extract("truncated PMTiles archive".to_owned()));
    }
    Ok(deserialize_header(&buf)?)
}
