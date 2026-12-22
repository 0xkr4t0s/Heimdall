//! What an answer is made of: the sources with how each of them did, their hits by time, and who stayed
//! near whom.

use std::collections::HashSet;

use heimdall_graph::routes::output::time as as_time;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::hit::{Hit, Kind};

/// The hits listed of one source: the nearest.
pub const MAX_HITS: usize = 500;
/// The pairs listed.
pub const MAX_MEETINGS: usize = 200;

/// How a source did. Only `empty` says that there was nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Found,
    /// It was asked and has nothing for this place and time.
    Empty,
    /// It has something, and there is more than was read.
    Incomplete,
    /// It doesn't reach this place or this time.
    NotCovered,
    Failed,
    /// Its run hasn't ended.
    Running,
    /// `message` says why.
    NotAsked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    /// `aircraft`, `ships` or `media` for what Heimdall holds itself, else the adapter. A hit names it too.
    pub source: String,
    pub title: String,
    pub state: State,
    /// Hits in this answer.
    pub hits: usize,
    /// Hits farther away that were left out of the list.
    pub more: usize,
    /// What it has that is too inexact to say anything about this place.
    pub too_vague: usize,
    pub message: Option<String>,
    /// The run that asked it.
    pub run_id: Option<String>,
}

impl Source {
    pub fn new(source: &str, title: &str) -> Self {
        Self {
            source: source.to_owned(),
            title: title.to_owned(),
            state: State::Empty,
            hits: 0,
            more: 0,
            too_vague: 0,
            message: None,
            run_id: None,
        }
    }

    #[must_use]
    pub fn with(mut self, state: State, message: impl Into<Option<String>>) -> Self {
        self.state = state;
        self.message = message.into();
        self
    }

    /// Keeps each thing once (the first of it) and the nearest [`MAX_HITS`], and counts them.
    pub fn take(&mut self, mut hits: Vec<Hit>) -> Vec<Hit> {
        let mut seen = HashSet::new();
        hits.retain(|hit| seen.insert(hit.id.clone()));
        if hits.len() > MAX_HITS {
            hits.sort_by(|a, b| {
                (a.in_place, a.distance_m)
                    .partial_cmp(&(b.in_place, b.distance_m))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            self.more = hits.len() - MAX_HITS;
            hits.truncate(MAX_HITS);
        }
        self.hits = hits.len();
        if !hits.is_empty() && self.state == State::Empty {
            self.state = State::Found;
        }
        for hit in &mut hits {
            hit.source.clone_from(&self.source);
        }
        hits
    }
}

/// One of a pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Party {
    /// `aircraft` or `ship`.
    pub kind: Kind,
    /// The ICAO address or the MMSI.
    pub identifier: String,
    pub title: String,
}

/// Two that stayed near each other. Positions say that, not that anything passed between them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Together {
    pub pair: [Party; 2],
    #[serde(serialize_with = "as_time")]
    pub from: OffsetDateTime,
    #[serde(serialize_with = "as_time")]
    pub to: OffsetDateTime,
    /// The least distance between them, to the minute.
    pub nearest_m: f64,
    #[serde(serialize_with = "as_time")]
    pub nearest_at: OffsetDateTime,
    /// The middle between them then.
    pub lat: f64,
    pub lon: f64,
    /// Of that middle, as a hit's.
    pub distance_m: f64,
    /// Both lay still for most of it, as in a port or on an apron.
    pub still: bool,
}

/// The job behind an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobOut {
    pub id: String,
    pub case_id: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Answer {
    /// As it was read: the window ends now at the latest.
    pub question: Value,
    pub sources: Vec<Source>,
    /// By time, the undated last.
    pub hits: Vec<Hit>,
    /// Those that moved first, each by when it began.
    pub meetings: Vec<Together>,
    /// What the list of pairs lacks.
    pub meetings_note: Option<String>,
    /// None for what Heimdall holds.
    pub job: Option<JobOut>,
    #[serde(serialize_with = "as_time")]
    pub computed_at: OffsetDateTime,
}

impl Answer {
    /// Puts the hits in the order they are shown in.
    #[must_use]
    pub fn sorted(mut self) -> Self {
        let when = |hit: &Hit| {
            let at = hit.nearest_at.or(hit.from);
            (at.is_none(), at.or(hit.to))
        };
        self.hits.sort_by(|a, b| when(a).cmp(&when(b)).then_with(|| a.id.cmp(&b.id)));
        self
    }
}

/// An outside source that got no run, and why. Kept in the job's input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotAsked {
    pub source: String,
    pub reason: String,
}
