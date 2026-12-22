//! Aircraft and ships: their tracks from every source put together, who stayed near whom, and what they
//! are called.

use std::collections::{BTreeMap, HashMap};

use heimdall_collector::near::{Mover, Track, meetings};
use heimdall_jobs::error::{JobError, Result};
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::answer::{Answer, MAX_MEETINGS, Party, Together};
use crate::hit::{Hit, Kind, in_order, name_of};
use crate::question::Question;

/// The tracks to look for pairs in.
#[derive(Debug, Default)]
pub struct Movers {
    tracks: BTreeMap<Mover, Track>,
    /// An archive's track with fewer points than there are positions.
    thinned: bool,
    /// Positions after this moment weren't read.
    pub cut_at: Option<OffsetDateTime>,
}

impl Movers {
    pub fn add(&mut self, track: Track) {
        if let Some(known) = self.tracks.get_mut(&track.mover) {
            known.fixes.extend(track.fixes);
            in_order(&mut known.fixes);
            known.callsigns.extend(track.callsigns);
        } else {
            self.tracks.insert(track.mover.clone(), track);
        }
    }

    pub const fn thinned(&mut self) {
        self.thinned = true;
    }

    /// Writes the pairs that stayed near each other in the place into the answer.
    pub async fn meet(self, conn: &mut PgConnection, q: &Question, answer: &mut Answer) -> Result<()> {
        let tracks: Vec<Track> = self.tracks.into_values().collect();
        let (place, near) = (q.place.clone(), q.together.near());
        let compared = tokio::task::spawn_blocking(move || {
            let found = meetings(&tracks, near, |lat, lon| place.off(lat, lon).beyond_m <= 0.0);
            (found, tracks)
        });
        let (mut found, tracks) = compared.await.map_err(|e| JobError::Internal(e.to_string()))?;
        // Those lying side by side in a port are many, and say little.
        found.meetings.sort_by_key(|m| (m.still, m.from, m.pair));
        let mut notes = Vec::new();
        if let Some(at) = found.cut_at.into_iter().chain(self.cut_at).min() {
            let at = heimdall_graph::routes::output::pydantic_time(at);
            notes.push(format!("there is too much traffic here to look past {at}"));
        }
        if self.thinned {
            notes.push("an archive track that was thinned out can hide a pair".to_owned());
        }
        if found.meetings.len() > MAX_MEETINGS {
            notes.push(format!("{} more pairs are left out", found.meetings.len() - MAX_MEETINGS));
            found.meetings.truncate(MAX_MEETINGS);
        }
        answer.meetings_note = (!notes.is_empty()).then(|| notes.join("; "));
        let paired = found.meetings.iter().flat_map(|m| [m.pair.0, m.pair.1]);
        let names = names(conn, paired.map(|i| &tracks[i].mover)).await?;
        let party = |i: usize| {
            let mover = &tracks[i].mover;
            let (kind, identifier) = match mover {
                Mover::Aircraft { icao24 } => (Kind::Aircraft, icao24.clone()),
                Mover::Ship { mmsi } => (Kind::Ship, mmsi.to_string()),
            };
            let callsign = tracks[i].callsigns.first().map(String::as_str);
            let name = names.get(mover).and_then(|(name, _)| name.as_deref()).or(callsign);
            Party { kind, identifier, title: name_of(mover, name) }
        };
        answer.meetings = found
            .meetings
            .iter()
            .map(|m| Together {
                pair: [party(m.pair.0), party(m.pair.1)],
                from: m.from,
                to: m.to,
                nearest_m: m.nearest_m.round(),
                nearest_at: m.nearest_at,
                lat: m.lat,
                lon: m.lon,
                distance_m: q.place.off(m.lat, m.lon).distance_m.round(),
                still: m.still,
            })
            .collect();
        Ok(())
    }
}

/// A name and more about it.
type Named = HashMap<Mover, (Option<String>, Value)>;

/// What the collector knows of these.
async fn names(conn: &mut PgConnection, movers: impl Iterator<Item = &Mover>) -> Result<Named> {
    let (mut aircraft, mut ships) = (Vec::new(), Vec::new());
    for mover in movers {
        match mover {
            Mover::Aircraft { icao24 } => aircraft.push(icao24.clone()),
            Mover::Ship { mmsi } => ships.push(*mmsi),
        }
    }
    let mut out = Named::new();
    if !aircraft.is_empty() {
        let rows = sqlx::query!(
            "SELECT icao24, registration, type_code, military FROM geo.aircraft WHERE icao24 = ANY($1)",
            &aircraft,
        )
        .fetch_all(&mut *conn)
        .await?;
        for r in rows {
            let more =
                json!({"registration": r.registration, "type_code": r.type_code, "military": r.military});
            out.insert(Mover::Aircraft { icao24: r.icao24 }, (r.registration, more));
        }
    }
    if !ships.is_empty() {
        let rows = sqlx::query!(
            "SELECT mmsi, name, callsign, imo, ship_type, length_m FROM geo.vessel WHERE mmsi = ANY($1)",
            &ships,
        )
        .fetch_all(&mut *conn)
        .await?;
        for r in rows {
            let more = json!({"name": r.name, "callsign": r.callsign, "imo": r.imo, "ship_type": r.ship_type,
                              "length_m": r.length_m});
            out.insert(Mover::Ship { mmsi: r.mmsi }, (r.name, more));
        }
    }
    Ok(out)
}

/// The mover a hit is a track of.
fn mover_of(hit: &Hit) -> Option<Mover> {
    if let Some(icao24) = hit.details.get("icao24").and_then(Value::as_str) {
        return Some(Mover::Aircraft { icao24: icao24.to_owned() });
    }
    // Global Fishing Watch's ships have the MMSI as text, and their own names.
    let mmsi = hit.details.get("mmsi").and_then(Value::as_i64)?;
    i32::try_from(mmsi).ok().map(|mmsi| Mover::Ship { mmsi })
}

/// Gives the hits that are tracks their names, and what else is known of them.
pub async fn describe(conn: &mut PgConnection, hits: &mut [Hit]) -> Result<()> {
    let movers: Vec<Option<Mover>> = hits.iter().map(mover_of).collect();
    let names = names(conn, movers.iter().flatten()).await?;
    for (hit, mover) in hits.iter_mut().zip(&movers) {
        let Some(mover) = mover else { continue };
        let known = names.get(mover);
        let callsign = hit.details["callsigns"].get(0).and_then(Value::as_str);
        hit.title = name_of(mover, known.and_then(|(name, _)| name.as_deref()).or(callsign));
        if let (Some((_, Value::Object(more))), Some(details)) = (known, hit.details.as_object_mut()) {
            details.extend(more.clone());
        }
    }
    Ok(())
}
