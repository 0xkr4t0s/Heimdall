//! The bundled layers: country units with their ISO codes, WWF biomes, the left-driving list, at two
//! resolutions. They are compiled into the crate and checked against the hashes in `layers.json`
//! when first read, as the reference checks its data directory.

use crate::SolverError;
use crate::geom::{G, GResult, Tree};
use flate2::read::GzDecoder;
use geos::{Geom, Geometry};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The files of the bundle, as `(name, bytes)`.
const BUNDLED: [(&str, &[u8]); 6] = [
    ("layers.json", include_bytes!("../data/layers.json")),
    ("driving_side.json", include_bytes!("../data/driving_side.json")),
    ("countries.wkb.gz", include_bytes!("../data/countries.wkb.gz")),
    ("countries_coarse.wkb.gz", include_bytes!("../data/countries_coarse.wkb.gz")),
    ("biomes.wkb.gz", include_bytes!("../data/biomes.wkb.gz")),
    ("biomes_coarse.wkb.gz", include_bytes!("../data/biomes_coarse.wkb.gz")),
];

/// One resolution: country units and biome polygons, each with a tree over them.
pub struct Tier {
    /// Country polygons, one per unit.
    pub units: Vec<G>,
    pub(crate) unit_tree: Tree,
    /// Biome polygons.
    pub biomes: Vec<G>,
    /// The biome (1–14) of each biome polygon.
    pub biome_of: Vec<i64>,
    pub(crate) biome_tree: Tree,
}

/// The bundled layers.
pub struct Layers {
    /// ISO codes of each country unit.
    pub codes: Vec<BTreeSet<String>>,
    /// Units laid over others: areas that count for further codes.
    pub overlay: Vec<bool>,
    /// Full resolution: candidates are tested here.
    pub fine: Tier,
    /// Drawing resolution: the space is built here.
    pub coarse: Tier,
    /// Countries that drive on the left.
    pub left: BTreeSet<String>,
    /// `layers.json`.
    pub manifest: Value,
}

impl Layers {
    pub(crate) fn units_with_any(&self, wanted: &BTreeSet<String>) -> Vec<bool> {
        self.codes.iter().map(|c| !c.is_disjoint(wanted)).collect()
    }

    pub(crate) fn units_all_in(&self, wanted: &BTreeSet<String>) -> Vec<bool> {
        self.codes.iter().map(|c| c.is_subset(wanted)).collect()
    }

    /// Reads the layers from a directory laid out like the bundle (`crates/heimdall-solver/data`).
    pub fn load_dir(dir: &Path) -> Result<Self, SolverError> {
        Self::load(|name| {
            let path = dir.join(name);
            std::fs::read(&path)
                .map_err(|_| SolverError::Data(format!("solver layer file is missing: {}", path.display())))
        })
    }

    /// The layers compiled into the crate.
    pub fn bundled() -> Result<Self, SolverError> {
        Self::load(|name| {
            BUNDLED
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, bytes)| bytes.to_vec())
                .ok_or_else(|| SolverError::Data(format!("solver layer file is missing: {name}")))
        })
    }

    fn load(read: impl Fn(&str) -> Result<Vec<u8>, SolverError>) -> Result<Self, SolverError> {
        let json = |name: &str| -> Result<Value, SolverError> {
            let bytes =
                read(name).map_err(|_| SolverError::Data("solver data is missing or unreadable".into()))?;
            serde_json::from_slice(&bytes)
                .map_err(|_| SolverError::Data("solver data is missing or unreadable".into()))
        };
        let manifest = json("layers.json")?;
        let driving = json("driving_side.json")?;

        let codes: Vec<BTreeSet<String>> = manifest["countries"]["codes"]
            .as_array()
            .ok_or_else(|| bad("countries.codes"))?
            .iter()
            .map(|c| {
                c.as_array()
                    .ok_or_else(|| bad("countries.codes"))?
                    .iter()
                    .map(|s| s.as_str().map(str::to_owned).ok_or_else(|| bad("countries.codes")))
                    .collect()
            })
            .collect::<Result<_, _>>()?;
        let mut overlay = vec![false; codes.len()];
        for i in manifest["countries"]["overlay"].as_array().ok_or_else(|| bad("countries.overlay"))? {
            let i = i.as_u64().ok_or_else(|| bad("countries.overlay"))? as usize;
            *overlay.get_mut(i).ok_or_else(|| bad("countries.overlay"))? = true;
        }
        let left = driving["left"]
            .as_array()
            .ok_or_else(|| bad("driving_side.left"))?
            .iter()
            .map(|s| s.as_str().map(str::to_owned).ok_or_else(|| bad("driving_side.left")))
            .collect::<Result<_, _>>()?;

        let tier = |countries: &str, biomes: &str| -> Result<Tier, SolverError> {
            let units = read_layer(countries, &manifest[countries], &read)?;
            let parts = read_layer(biomes, &manifest[biomes], &read)?;
            let biome_of = manifest[biomes]["biome"]
                .as_array()
                .ok_or_else(|| bad("biome"))?
                .iter()
                .map(|b| b.as_i64().ok_or_else(|| bad("biome")))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Tier {
                unit_tree: Tree::new(&units)?,
                units,
                biome_tree: Tree::new(&parts)?,
                biomes: parts,
                biome_of,
            })
        };
        let fine = tier("countries", "biomes")?;
        let coarse = tier("countries_coarse", "biomes_coarse")?;
        if coarse.units.len() != codes.len() {
            return Err(SolverError::Data(
                "the coarse country layer doesn't line up with the full one".into(),
            ));
        }
        Ok(Self { codes, overlay, fine, coarse, left, manifest })
    }
}

fn bad(what: &str) -> SolverError {
    SolverError::Data(format!("solver manifest field {what} is unreadable"))
}

fn read_layer(
    name: &str,
    meta: &Value,
    read: &impl Fn(&str) -> Result<Vec<u8>, SolverError>,
) -> Result<Vec<G>, SolverError> {
    let file = meta["file"].as_str().ok_or_else(|| bad(name))?;
    let raw = read(file).map_err(|_| SolverError::Data(format!("solver layer {name} is missing: {file}")))?;
    if hex::encode(Sha256::digest(&raw)) != meta["sha256"].as_str().unwrap_or_default() {
        return Err(SolverError::Data(format!("solver layer {name} doesn't match the hash in layers.json")));
    }
    let mut wkb = Vec::new();
    GzDecoder::new(raw.as_slice())
        .read_to_end(&mut wkb)
        .map_err(|_| SolverError::Data(format!("solver layer {name} is not gzip")))?;
    let geom = Geometry::new_from_wkb(&wkb)?;
    let parts = all_parts(&geom)?;
    let want = meta["polygons"].as_u64().unwrap_or_default() as usize;
    if parts.len() != want {
        return Err(SolverError::Data(format!(
            "solver layer {name} has {} polygons, not {want}",
            parts.len()
        )));
    }
    Ok(parts)
}

/// `shapely.get_parts` once: the members of the layer's collection, in order, empty ones kept.
fn all_parts(geom: &Geometry) -> GResult<Vec<G>> {
    let n = geom.get_num_geometries()?;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(Arc::new(Geom::clone(&geom.get_geometry_n(i)?)?));
    }
    Ok(out)
}

static LAYERS: Mutex<Option<&'static Layers>> = Mutex::new(None);

/// The bundled layers, read once per process (well under a second) and kept.
pub fn layers() -> Result<&'static Layers, SolverError> {
    let mut slot = LAYERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(l) = *slot {
        return Ok(l);
    }
    let loaded: &'static Layers = Box::leak(Box::new(Layers::bundled()?));
    *slot = Some(loaded);
    Ok(loaded)
}
