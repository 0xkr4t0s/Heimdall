//! The street map, streamed (13 §8.2): areas of the Protomaps archive fetched when they are looked
//! at, a block and its decoys at a time ([`crate::cover`]), and kept.
//!
//! The archive keeps its tiles along a Hilbert curve, so a block is one stretch of tile ids and
//! nearly always one stretch of bytes.
//!
//! Only the wanted block is kept. A decoy is fetched and checked like it and then dropped: were it
//! kept, looking there later would ask for nothing, and that would tell the two apart.
//!
//! ```text
//! <map_dir>/streets/<z>/<x>-<y>.pmtiles    the tiles of zoom z in the block x, y
//! ```

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufWriter, ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use futures::stream::{self, StreamExt, TryStreamExt};
use heimdall_core::config::Settings;
use heimdall_core::errors::AdapterError;
use heimdall_egress::check_public_url;
use reqwest::Client;

use crate::MapError;
use crate::basemap::{HttpRangeReader, latest_build};
use crate::cover::{AREA_ZOOM, Block, Moves, shuffled, street_block};
use crate::extract::{MAX_DEPTH, READ_CONCURRENCY, RangeReader, read_header, spans};
use crate::pmtiles::{
    Compression, Entry, HEADER_LEN, Header, Writer, deserialize_directory, deserialize_header, find_tile,
    zxy_to_tileid,
};
use crate::pyjson::PyJson;

/// The name street tiles are asked for under in the worker's tile queue. No imagery source can have
/// it (`source_name_ok`).
pub const STREETS: &str = "@streets";
/// The deepest zoom of the Protomaps basemap; the map draws closer views from it.
pub const STREET_MAX_ZOOM: i64 = 15;
/// The least deep one that is streamed; the installed world map has the ones above.
pub const STREET_MIN_ZOOM: i64 = AREA_ZOOM;
pub const STREET_MIME: &str = "application/x-protobuf";
/// Blocks fetched at once. One of a big city is some 50 MB, held in memory until it is written.
const BLOCKS_AT_ONCE: usize = 2;
/// Directories kept in memory (each some 130 KB packed).
const LEAVES_KEPT: usize = 64;
/// The newest build is looked up again after this long.
const ARCHIVE_FOR: Duration = Duration::from_secs(24 * 3600);

/// The tile ids of zoom `z` inside a block: one stretch of the Hilbert curve.
pub fn block_ids(block: Block, z: i64) -> Option<Range<u64>> {
    let id = |z: i64, x: i64, y: i64| {
        zxy_to_tileid(u32::try_from(z).ok()?, u64::try_from(x).ok()?, u64::try_from(y).ok()?)
    };
    let down = u32::try_from(z.checked_sub(block.z)?).ok()?;
    let along = id(block.z, block.x, block.y)? - id(block.z, 0, 0)?;
    let count = 1u64 << (2 * down);
    let start = id(z, 0, 0)? + along * count;
    Some(start..start + count)
}

/// The entries that hold an id of `ids`; a directory entry reaches as far as the next entry.
fn touching<'a>(entries: &'a [Entry], ids: &'a Range<u64>) -> impl Iterator<Item = &'a Entry> {
    entries.iter().enumerate().filter_map(|(i, e)| {
        let end = if e.run_length == 0 {
            entries.get(i + 1).map_or(u64::MAX, |next| next.tile_id)
        } else {
            e.tile_id.saturating_add(e.run_length)
        };
        (e.tile_id < ids.end && end > ids.start).then_some(e)
    })
}

// ---------- on disk ----------

/// The street areas fetched so far.
#[derive(Debug, Clone)]
pub struct StreetCache {
    root: PathBuf,
}

/// A street tile found on disk.
#[derive(Debug, Clone, PartialEq)]
pub enum Street {
    /// The tile as the archive has it, or `None` where it has none; `stale` past the refresh time.
    Kept {
        data: Option<Vec<u8>>,
        stale: bool,
    },
    Miss,
}

impl StreetCache {
    pub fn of(settings: &Settings) -> Self {
        Self { root: settings.map_dir().join("streets") }
    }

    fn path(&self, z: i64, block: Block) -> PathBuf {
        self.root.join(z.to_string()).join(format!("{}-{}.pmtiles", block.x, block.y))
    }

    pub fn get(&self, z: i64, x: i64, y: i64, max_age_s: f64) -> Result<Street, MapError> {
        let path = self.path(z, street_block(z, x, y));
        let modified = match std::fs::metadata(&path) {
            Ok(m) => m.modified()?,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Street::Miss),
            Err(e) => return Err(e.into()),
        };
        Ok(Street::Kept { data: read_tile(&path, z, x, y)?, stale: !young(modified, max_age_s) })
    }

    /// Writes a block's tiles, `(tile id, bytes)` in id order, complete or not at all.
    fn put(
        &self,
        z: i64,
        block: Block,
        source: &Header,
        tiles: impl Iterator<Item = (u64, Vec<u8>)>,
    ) -> Result<(), MapError> {
        let path = self.path(z, block);
        let dir = path.parent().unwrap_or(&self.root);
        std::fs::create_dir_all(dir)?;
        let tmp = tempfile::Builder::new().prefix(".part-").tempfile_in(dir)?;
        let mut writer = Writer::new(BufWriter::new(tmp.as_file().try_clone()?))?;
        for (id, data) in tiles {
            writer.write_tile(id, &data)?;
        }
        writer.finalize(
            Header::for_writer(source.tile_type, source.tile_compression),
            &PyJson::Object(Vec::new()),
        )?;
        tmp.persist(path).map_err(|e| MapError::Io(e.error))?;
        Ok(())
    }

    /// Deletes the oldest blocks until at most `max_bytes` are left, never the one just fetched.
    fn trim(&self, max_bytes: u64, keep: &Path) -> std::io::Result<()> {
        let mut blocks = Vec::new();
        for zoom in std::fs::read_dir(&self.root)? {
            for file in std::fs::read_dir(zoom?.path())? {
                let file = file?;
                let meta = file.metadata()?;
                blocks.push((meta.modified()?, meta.len(), file.path()));
            }
        }
        let mut total: u64 = blocks.iter().map(|(_, bytes, _)| bytes).sum();
        blocks.sort();
        for (_, bytes, path) in blocks {
            if total <= max_bytes {
                break;
            }
            if path != keep {
                std::fs::remove_file(&path)?;
                total -= bytes;
            }
        }
        Ok(())
    }
}

fn young(at: SystemTime, max_age_s: f64) -> bool {
    at.elapsed().map_or(0.0, |d| d.as_secs_f64()) < max_age_s
}

/// A tile of a local archive, or `None` when it holds none there.
pub fn read_tile(path: &Path, z: i64, x: i64, y: i64) -> Result<Option<Vec<u8>>, MapError> {
    let (Ok(zoom), Ok(col), Ok(row)) = (u32::try_from(z), u64::try_from(x), u64::try_from(y)) else {
        return Ok(None);
    };
    let Some(id) = zxy_to_tileid(zoom, col, row) else { return Ok(None) };
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut read = |offset: u64, length: u64| -> Result<Vec<u8>, MapError> {
        if offset.checked_add(length).is_none_or(|end| end > size) {
            return Err(MapError::Extract("truncated PMTiles archive".to_owned()));
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; length as usize];
        file.read_exact(&mut buf)?;
        Ok(buf)
    };
    let header = deserialize_header(&read(0, HEADER_LEN as u64)?)?;
    let (mut offset, mut length) = (header.root_offset, header.root_length);
    for _ in 0..MAX_DEPTH {
        let entries = deserialize_directory(&read(offset, length)?)?;
        let Some(entry) = find_tile(&entries, id) else { return Ok(None) };
        if entry.run_length > 0 {
            return Ok(Some(read(header.tile_data_offset.wrapping_add(entry.offset), entry.length)?));
        }
        (offset, length) = (header.leaf_directory_offset.wrapping_add(entry.offset), entry.length);
    }
    Err(MapError::Extract("directory nesting deeper than the spec allows".to_owned()))
}

// ---------- fetching ----------

/// Leaf directories already read, by offset and length.
type Leaves = HashMap<(u64, u64), Arc<Vec<Entry>>>;

/// The archive streamed from: its header and root directory, and the directories read lately.
struct Archive {
    reader: HttpRangeReader,
    header: Header,
    root: Vec<Entry>,
    leaves: Mutex<Leaves>,
    opened: Instant,
}

impl Archive {
    async fn open(client: Client, url: String) -> Result<Self, MapError> {
        let reader = HttpRangeReader::new(client, url);
        let (header, head) = read_header(&reader).await?;
        let end = header.root_offset.saturating_add(header.root_length);
        let root = match head.get(header.root_offset as usize..end as usize) {
            Some(raw) => deserialize_directory(raw)?,
            None => deserialize_directory(&reader.read(header.root_offset, header.root_length).await?)?,
        };
        Ok(Self { reader, header, root, leaves: Mutex::default(), opened: Instant::now() })
    }

    async fn leaf(&self, entry: Entry) -> Result<Arc<Vec<Entry>>, MapError> {
        let key = (entry.offset, entry.length);
        let kept = self.leaves.lock().unwrap_or_else(PoisonError::into_inner).get(&key).cloned();
        if let Some(leaf) = kept {
            return Ok(leaf);
        }
        let raw = self
            .reader
            .read(self.header.leaf_directory_offset.wrapping_add(entry.offset), entry.length)
            .await?;
        let leaf = Arc::new(deserialize_directory(&raw)?);
        let mut leaves = self.leaves.lock().unwrap_or_else(PoisonError::into_inner);
        if leaves.len() >= LEAVES_KEPT {
            leaves.clear();
        }
        leaves.insert(key, leaf.clone());
        Ok(leaf)
    }

    /// The tile entries that hold an id of `ids`, every directory on the way read.
    async fn entries(&self, ids: &Range<u64>) -> Result<Vec<Entry>, MapError> {
        let mut found = Vec::new();
        let mut level: Vec<Entry> = touching(&self.root, ids).copied().collect();
        for _ in 0..MAX_DEPTH {
            let (deeper, tiles): (Vec<Entry>, Vec<Entry>) =
                level.into_iter().partition(|e| e.run_length == 0);
            found.extend(tiles);
            if deeper.is_empty() {
                found.sort_unstable_by_key(|e| e.tile_id);
                return Ok(found);
            }
            let leaves: Vec<Arc<Vec<Entry>>> = stream::iter(deeper.into_iter().map(|e| self.leaf(e)))
                .buffered(READ_CONCURRENCY)
                .try_collect()
                .await?;
            level = leaves.iter().flat_map(|leaf| touching(leaf, ids).copied()).collect();
        }
        Err(MapError::Extract("directory nesting deeper than the spec allows".to_owned()))
    }

    /// The tiles of `ids`, in id order.
    async fn tiles(&self, entries: &[Entry], ids: &Range<u64>) -> Result<Vec<(u64, Vec<u8>)>, MapError> {
        let held: Vec<&Entry> = touching(entries, ids).collect();
        let chunks: BTreeSet<(u64, u64)> = held.iter().map(|e| (e.offset, e.length)).collect();
        let chunks: Vec<(u64, u64)> = chunks.into_iter().collect();
        let reads = spans(&chunks).into_iter().map(|(start, length, members)| async move {
            let raw = self.reader.read(self.header.tile_data_offset.wrapping_add(start), length).await?;
            if raw.len() as u64 != length {
                return Err(MapError::Extract(format!("short read: {} of {length} bytes", raw.len())));
            }
            let mut parts = Vec::with_capacity(members.len());
            for (offset, len) in members {
                let from = (offset - start) as usize;
                let part = raw[from..from + len as usize].to_vec();
                if self.header.tile_compression == Compression::Gzip && !part.starts_with(b"\x1f\x8b") {
                    return Err(MapError::Extract(
                        "the basemap archive changed while it was read".to_owned(),
                    ));
                }
                parts.push(((offset, len), part));
            }
            Ok(parts)
        });
        let parts: Vec<Vec<_>> = stream::iter(reads).buffered(READ_CONCURRENCY).try_collect().await?;
        let parts: HashMap<(u64, u64), Vec<u8>> = parts.into_iter().flatten().collect();
        let mut tiles = Vec::new();
        for entry in held {
            let data = parts.get(&(entry.offset, entry.length)).map(Vec::as_slice).unwrap_or_default();
            let run = entry.tile_id.max(ids.start)..(entry.tile_id + entry.run_length).min(ids.end);
            tiles.extend(run.map(|id| (id, data.to_vec())));
        }
        Ok(tiles)
    }
}

/// Fetches street areas. One per worker process.
pub struct Streets {
    settings: Settings,
    pub cache: StreetCache,
    archive: tokio::sync::Mutex<Option<Arc<Archive>>>,
}

impl Streets {
    pub fn new(settings: Settings) -> Self {
        let cache = StreetCache::of(&settings);
        Self { settings, cache, archive: tokio::sync::Mutex::default() }
    }

    pub fn max_age_s(&self) -> f64 {
        self.settings.map.street_refresh_days * 86400.0
    }

    async fn archive(&self, client: &Client) -> Result<Arc<Archive>, MapError> {
        let mut kept = self.archive.lock().await;
        if let Some(archive) = kept.as_ref().filter(|a| a.opened.elapsed() < ARCHIVE_FOR) {
            return Ok(archive.clone());
        }
        let cfg = &self.settings.map;
        let url = match &cfg.stream_url {
            Some(url) => url.clone(),
            None => {
                check_public_url(&cfg.builds_url)?;
                let build = latest_build(client, &cfg.builds_url).await?;
                crate::urljoin::urljoin(&cfg.build_base_url, &build)
            }
        };
        check_public_url(&url)?;
        let archive = Arc::new(Archive::open(client.clone(), url).await?);
        *kept = Some(archive.clone());
        Ok(archive)
    }

    /// Fetches the block and its decoys, all of each whatever is on disk, and keeps the block once all
    /// four came. One that fails, wanted or not, fails them all, and the next try asks for all again.
    pub async fn fetch(
        &self,
        client: &Client,
        z: i64,
        block: Block,
        moves: &Moves,
    ) -> Result<(), AdapterError> {
        match self.fetch_all(client, z, block, moves).await {
            Ok(()) => Ok(()),
            Err(e) => {
                // The build may be gone (they are kept for a week): look for the newest next time.
                *self.archive.lock().await = None;
                Err(match e {
                    MapError::Adapter(e) => e,
                    e => AdapterError::source_unavailable(format!("street map: {e}")),
                })
            }
        }
    }

    async fn fetch_all(&self, client: &Client, z: i64, block: Block, moves: &Moves) -> Result<(), MapError> {
        let archive = &self.archive(client).await?;
        let fetches = shuffled(block.with_decoys(moves)).into_iter().map(|b| async move {
            let ids = block_ids(b, z)
                .ok_or_else(|| MapError::from(AdapterError::invalid_input("bad tile address")))?;
            let tiles = archive.tiles(&archive.entries(&ids).await?, &ids).await?;
            Ok::<_, MapError>((b == block).then_some(tiles))
        });
        // Each to its end, also when another fails: what is asked for depends on nothing else.
        let results: Vec<Result<_, MapError>> =
            stream::iter(fetches).buffer_unordered(BLOCKS_AT_ONCE).collect().await;
        let tiles: Vec<_> =
            results.into_iter().collect::<Result<Vec<_>, _>>()?.into_iter().flatten().flatten().collect();
        let (cache, header) = (self.cache.clone(), archive.header.clone());
        let limit = (self.settings.map.street_cache_gb * 1e9) as u64;
        tokio::task::spawn_blocking(move || {
            cache.put(z, block, &header, tiles.into_iter())?;
            if let Err(e) = cache.trim(limit, &cache.path(z, block)) {
                tracing::warn!(error = %e, "map.street_trim_failed");
            }
            Ok(())
        })
        .await
        .map_err(|e| MapError::Other(e.to_string()))?
    }
}
