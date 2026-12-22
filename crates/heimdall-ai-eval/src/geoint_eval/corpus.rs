//! The corpus: a directory with `manifest.jsonl`, one JSON object per line and photo, and the files
//! it names (docs/13 §10). [`load`] refuses a corpus with anything wrong in it and lists all of it,
//! because a photo that still carries its position, or a wrong coordinate, spoils the score silently.
//!
//! - `photos/`: the photos (JPEG, PNG or WebP), without GPS in their metadata.
//! - `chains/`: reference chains, how a person found the place, one Markdown file each.
//! - `fixtures/<id>/`: the tool calls recorded for a photo ([`super::recordings`]).

use std::collections::BTreeSet;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};

use heimdall_geoint_types::vocab::is_iso_alpha2;
use heimdall_solver::countries_at;
use image::{ImageDecoder, ImageFormat, ImageReader};
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const MANIFEST: &str = "manifest.jsonl";
pub const FIXTURES: &str = "fixtures";
/// Borders and coastlines in the country layer are simplified, so a photo's position may lie this
/// far (beyond its own accuracy) outside its country.
const COUNTRY_MARGIN_M: f64 = 5_000.0;
/// TIFF tag of the GPS block in EXIF.
const GPS_IFD: u16 = 0x8825;

/// One photo: a manifest line.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// Unique; lower-case letters, digits, `-` and `_`. Names its folder in `fixtures/`.
    pub id: String,
    /// The photo, relative to the corpus directory.
    pub file: String,
    /// Where the camera stood (WGS 84 degrees).
    pub lat: f64,
    pub lon: f64,
    /// ISO 3166-1 alpha-2 of that spot.
    pub country: String,
    /// How far off the position may be, in metres.
    pub accuracy_m: f64,
    /// What results are grouped by.
    pub tags: Vec<String>,
    /// How a person located it: a Markdown file, relative to the corpus directory.
    #[serde(default)]
    pub reference_chain: Option<String>,
}

/// Everything wrong with a corpus, one line each.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", .0.join("\n"))]
pub struct CorpusError(pub Vec<String>);

impl CorpusError {
    fn one(text: impl Into<String>) -> Self {
        Self(vec![text.into()])
    }
}

/// The photos of the corpus in `dir`, in manifest order.
pub fn load(dir: &Path) -> Result<Vec<Item>, CorpusError> {
    let manifest = dir.join(MANIFEST);
    let text = std::fs::read_to_string(&manifest)
        .map_err(|e| CorpusError::one(format!("{} can't be read: {e}", manifest.display())))?;
    let mut problems = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    let mut used: BTreeSet<PathBuf> = BTreeSet::new();
    let mut unreadable = false;
    for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let line_name = format!("{MANIFEST} line {}", n + 1);
        let item: Item = match serde_json::from_str(line) {
            Ok(item) => item,
            Err(e) => {
                problems.push(format!("{line_name}: {e}"));
                unreadable = true;
                continue;
            }
        };
        let name = format!("{line_name} ({})", item.id);
        let mut say = |problem: String| problems.push(format!("{name}: {problem}"));
        field_problems(&item).into_iter().for_each(&mut say);
        if items.iter().any(|other| other.id == item.id) {
            say("id used twice".to_owned());
        }
        match inside(dir, &item.file) {
            Err(problem) => say(problem),
            Ok(path) => {
                photo_problems(&path, &item.file).into_iter().for_each(&mut say);
                if !used.insert(path) {
                    say(format!("{} is listed twice", item.file));
                }
            }
        }
        if let Some(chain) = &item.reference_chain {
            match inside(dir, chain) {
                Err(problem) => say(problem),
                Ok(path) => {
                    if std::fs::read_to_string(&path).is_err() {
                        say(format!("{chain} is not UTF-8 text"));
                    }
                    used.insert(path);
                }
            }
        }
        items.push(item);
    }
    if !unreadable {
        // With a line missing, its files would be reported as strays.
        strays(dir, &items, &used, &mut problems);
    }
    if items.is_empty() && problems.is_empty() {
        problems.push(format!("{} lists no photos", manifest.display()));
    }
    if problems.is_empty() { Ok(items) } else { Err(CorpusError(problems)) }
}

fn is_slug(text: &str) -> bool {
    let word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    text.starts_with(word) && text.chars().all(|c| word(c) || c == '-' || c == '_')
}

fn field_problems(item: &Item) -> Vec<String> {
    let slug = "lower-case letters, digits, - and _, starting with a letter or digit";
    let mut out = Vec::new();
    if !is_slug(&item.id) {
        out.push(format!("id {:?} is not {slug}", item.id));
    }
    if item.tags.is_empty() {
        out.push("tags is empty".to_owned());
    }
    out.extend(item.tags.iter().filter(|t| !is_slug(t)).map(|t| format!("tag {t:?} is not {slug}")));
    let position = (-90.0..=90.0).contains(&item.lat) && (-180.0..=180.0).contains(&item.lon);
    if !position {
        out.push(format!("{}, {} is not a latitude and a longitude", item.lat, item.lon));
    }
    let accuracy = item.accuracy_m > 0.0 && item.accuracy_m <= 5_000_000.0;
    if !accuracy {
        out.push(format!("accuracy_m {} is not above 0 and at most 5000000", item.accuracy_m));
    }
    if !is_iso_alpha2(&item.country) {
        out.push(format!("country {:?} is not an ISO 3166-1 alpha-2 code in upper case", item.country));
    } else if position && accuracy {
        match countries_at(item.lat, item.lon, item.accuracy_m + COUNTRY_MARGIN_M) {
            Ok(found) if found.contains(&item.country) => {}
            Ok(found) => {
                let found: Vec<&str> = found.iter().map(String::as_str).collect();
                let found = if found.is_empty() { "no country".to_owned() } else { found.join(", ") };
                out.push(format!("{}, {} is in {found}, not {}", item.lat, item.lon, item.country));
            }
            Err(e) => out.push(format!("its country can't be checked: {e}")),
        }
    }
    out
}

/// The file `name` names, resolved; it has to be a non-empty file inside `dir`.
fn inside(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let relative = Path::new(name);
    let plain = relative.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    let (Ok(root), true) = (dir.canonicalize(), plain) else {
        return Err(format!("{name} is outside the corpus"));
    };
    let path = root.join(relative).canonicalize().map_err(|_| format!("{name} is missing"))?;
    if !path.starts_with(&root) {
        return Err(format!("{name} is outside the corpus"));
    }
    match path.metadata() {
        Ok(meta) if !meta.is_file() => Err(format!("{name} is not a file")),
        Ok(meta) if meta.len() == 0 => Err(format!("{name} is empty")),
        Ok(_) => Ok(path),
        Err(e) => Err(format!("{name} can't be read: {e}")),
    }
}

/// A photo has to decode, and must not give its position away.
fn photo_problems(path: &Path, name: &str) -> Vec<String> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => return vec![format!("{name} can't be read: {e}")],
    };
    match located(&data) {
        Ok(false) => Vec::new(),
        Ok(true) => vec![format!("{name} still carries GPS coordinates; strip them")],
        Err(why) => vec![format!("{name} is not a readable JPEG, PNG or WebP: {why}")],
    }
}

/// Whether an image's metadata holds a position: a GPS block in EXIF, or one repeated in XMP.
fn located(data: &[u8]) -> Result<bool, String> {
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
    if !matches!(reader.format(), Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)) {
        return Err("another format".to_owned());
    }
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let exif = decoder.exif_metadata().map_err(|e| e.to_string())?;
    let xmp = decoder.xmp_metadata().map_err(|e| e.to_string())?;
    image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    let named = |bytes: &[u8]| bytes.windows(11).any(|w| w == b"GPSLatitude");
    Ok(exif.is_some_and(|e| has_gps(&e)) || xmp.is_some_and(|x| named(&x)) || named(data))
}

/// Whether the first directory of an EXIF block (a TIFF file) points at a GPS directory that holds
/// anything. A block too broken to read holds no position anyone could read either.
fn has_gps(tiff: &[u8]) -> bool {
    let little = match tiff.get(..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return false,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |at: usize| -> Option<usize> {
        let b: [u8; 4] = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        usize::try_from(if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }).ok()
    };
    let gps = || -> Option<bool> {
        let directory = u32_at(4)?;
        for n in 0..usize::from(u16_at(directory)?) {
            let entry = directory.checked_add(2 + n * 12)?;
            if u16_at(entry)? == GPS_IFD {
                return Some(u16_at(u32_at(entry.checked_add(8)?)?)? > 0);
            }
        }
        Some(false)
    };
    gps().unwrap_or(false)
}

/// Files in the corpus's folders that belong to no manifest line.
fn strays(dir: &Path, items: &[Item], used: &BTreeSet<PathBuf>, problems: &mut Vec<String>) {
    let shown = |path: &Path| path.strip_prefix(dir).unwrap_or(path).display().to_string();
    for folder in ["photos", "chains"] {
        for path in files_below(&dir.join(folder)) {
            if path.canonicalize().map_or(true, |p| !used.contains(&p)) {
                problems.push(format!("{}: not in {MANIFEST}", shown(&path)));
            }
        }
    }
    for path in entries(&dir.join(FIXTURES)) {
        let id = path.file_name().unwrap_or_default().to_string_lossy();
        if !(path.is_dir() && items.iter().any(|i| i.id == id)) {
            problems.push(format!("{}: not the folder of an id in {MANIFEST}", shown(&path)));
        }
    }
}

/// What is in a folder, in name order, without hidden files (`.gitkeep`).
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn files_below(dir: &Path) -> Vec<PathBuf> {
    entries(dir).into_iter().flat_map(|p| if p.is_dir() { files_below(&p) } else { vec![p] }).collect()
}

/// What a baseline was measured on: a SHA-256 over every photo's line, its bytes and its reference
/// chain. Recorded tool calls don't count, so recording more keeps the baseline.
pub fn fingerprint(dir: &Path, items: &[Item]) -> std::io::Result<String> {
    let mut items: Vec<&Item> = items.iter().collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    let mut all = Sha256::new();
    for item in items {
        let mut one = Sha256::new();
        let place = format!("{}\n{} {} {} {}\n", item.id, item.lat, item.lon, item.country, item.accuracy_m);
        one.update(place);
        one.update(Sha256::digest(std::fs::read(dir.join(&item.file))?));
        if let Some(chain) = &item.reference_chain {
            one.update(Sha256::digest(std::fs::read(dir.join(chain))?));
        }
        all.update(one.finalize());
    }
    Ok(hex::encode(all.finalize()))
}
