//! A country's outline, from the same release: its land with its territorial sea where the source has
//! that (piers, lighthouses and bridges over a bay lie outside the coastline), else its land alone.

use heimdall_adapter_sdk::AdapterError;

use crate::region::{Region, simplified};
use crate::shape::{Kind, Point, inside, wkb};
use crate::source::Source;
use crate::table::{fetch, may_hold, open};

const TABLE: &str = "theme=divisions/type=division_area";
/// How far the outline searched may be from the source's own.
pub const OUTLINE_M: f64 = 300.0;

pub async fn outline(source: &Source<'_>, release: &str, code: &str) -> Result<Region, AdapterError> {
    let files = open(source, source.files(release, TABLE).await?, |_| true).await?;
    // Land, and land with sea.
    let mut found: [Option<Vec<Vec<Point>>>; 2] = [None, None];
    for file in &files {
        for index in 0..file.meta.num_row_groups() {
            let group = file.meta.row_group(index);
            if !(may_hold(group, "country", code)? && may_hold(group, "subtype", "country")?) {
                continue;
            }
            let columns = fetch(source, file, index, &["country", "subtype", "class"]).await?;
            let (countries, subtypes, classes) =
                (columns.texts("country")?, columns.texts("subtype")?, columns.texts("class")?);
            let is = |v: &Option<parquet::data_type::ByteArray>, t: &str| {
                v.as_ref().is_some_and(|v| v.data() == t.as_bytes())
            };
            let rows: Vec<usize> = (0..countries.len())
                .filter(|i| is(&countries[*i], code) && is(&subtypes[*i], "country"))
                .collect();
            if rows.is_empty() {
                continue;
            }
            let shapes = fetch(source, file, index, &["geometry"]).await?.texts("geometry")?;
            for i in rows {
                let shape = shapes[i].as_ref().and_then(|g| wkb(g.data())).filter(|s| s.kind == Kind::Area);
                if let Some(shape) = shape {
                    found[usize::from(is(&classes[i], "maritime"))] = Some(shape.parts);
                }
            }
        }
    }
    let [land, sea] = found;
    let rings = sea.or(land).ok_or_else(|| {
        AdapterError::invalid_input(format!(
            "no country {code} in the map data; give its ISO 3166-1 code (such as DE), a bbox or a polygon"
        ))
    })?;
    let rings = rings.iter().map(|r| simplified(r, OUTLINE_M)).collect();
    Region::new(polygons(rings)).ok_or_else(|| AdapterError::parse_error(format!("{code} has no outline")))
}

/// Rings sorted into polygons: one inside an odd number of others is a hole of the smallest around it.
fn polygons(rings: Vec<Vec<Point>>) -> Vec<Vec<Vec<Point>>> {
    let around: Vec<Vec<usize>> = (0..rings.len())
        .map(|i| {
            let start = rings[i][0];
            (0..rings.len()).filter(|o| *o != i && inside([&rings[*o]], start)).collect()
        })
        .collect();
    let mut out: Vec<(usize, Vec<Vec<Point>>)> = (0..rings.len())
        .filter(|i| around[*i].len().is_multiple_of(2))
        .map(|i| (i, vec![rings[i].clone()]))
        .collect();
    for (i, holders) in around.iter().enumerate().filter(|(_, h)| h.len() % 2 == 1) {
        let holder = holders.iter().max_by_key(|h| around[**h].len());
        if let Some((_, polygon)) = out.iter_mut().find(|(o, _)| Some(o) == holder) {
            polygon.push(rings[i].clone());
        }
    }
    out.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo029_rings_become_polygons_with_their_holes() {
        let square = |at: f64, side: f64| {
            vec![[at, at], [at + side, at], [at + side, at + side], [at, at + side], [at, at]]
        };
        // A country with an enclave of another, and a village of its own inside that.
        let out = polygons(vec![square(4.0, 3.0), square(0.0, 10.0), square(5.0, 1.0), square(20.0, 1.0)]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], [square(0.0, 10.0), square(4.0, 3.0)]);
    }
}
