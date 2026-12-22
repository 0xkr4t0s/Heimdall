//! `geo_chronolocate`: when a picture at a confirmed place was taken.
//!
//! Its input holds everything the case says: time claims (a dated copy found by reverse search, the
//! upload, an accepted clue about the scene), the shadows of accepted clues and the weather in the
//! picture. The run narrows the time left with one after the other, the most trusted first, as the
//! timeline does (docs/03 §7): what would leave nothing is set aside and named, never silently
//! dropped. The whole working is captured as a report, and the outcome goes to the location's
//! `HdGeolocation` as `timeRange`, citing that report.

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, CaptureOptions, EmitOptions, InputError, RunContext,
    RunSummary, emit_result, from_serde,
};
use heimdall_ftm::Props;
use heimdall_geoint_types::SunValue;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::input::check_place;
use crate::span::{Span, day, intersect, iso, normalise, short};
use crate::sun;
use crate::weather::{ARCHIVE_START, ATTRIBUTION, DAY, Hours, Seen, config_int, fetch};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../chronolocate.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_chronolocate's chronolocate.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoChronolocate {
    GeoChronolocate
}

/// Listed in the result; the report has them all.
const WINDOWS_LISTED: usize = 50;

// ---------- the input ----------

/// How far a claim can be trusted, most first (docs/03 §7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    High,
    Medium,
    Low,
}

impl Trust {
    /// The confidence of a finding that rests on a claim of this trust.
    const fn confidence(self) -> f64 {
        match self {
            Trust::High => 0.95,
            Trust::Medium => 0.8,
            Trust::Low => 0.5,
        }
    }
}

/// One source's word about when the picture was taken.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeClaim {
    pub id: String,
    /// The timeline's kind: `capture`, `upload`, `first_seen`, `scene_clue`, `file_metadata`, `imagery`.
    pub kind: String,
    pub source: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub stated: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    pub trust: Trust,
    /// False for a date that is only compared with the outcome, such as the file's own.
    pub limits: bool,
    /// When the picture can have been taken if the claim is true.
    pub windows: Vec<Span>,
    #[serde(default)]
    pub evidence_sha256: Option<String>,
}

/// Where an accepted clue says the sun stood.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shadow {
    pub clue_id: String,
    #[serde(default)]
    pub source: String,
    pub sun: SunValue,
    #[serde(default)]
    pub evidence_sha256: Option<String>,
}

/// The weather in the picture and who says so.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeenWeather {
    pub seen: Seen,
    /// The clues it was read from; none when the operator gave it with the request.
    #[serde(default)]
    pub clue_ids: Vec<String>,
    #[serde(default)]
    pub evidence_sha256: Option<String>,
}

/// The job input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChronolocateInput {
    pub investigation_id: String,
    /// The located media's entity, the `subject` of the `HdGeolocation`.
    pub subject_id: String,
    /// The located media itself; the report is derived from it.
    pub subject_sha256: String,
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub accuracy_m: Option<f64>,
    /// Applied in this order: the most trusted first.
    pub claims: Vec<TimeClaim>,
    #[serde(default)]
    pub shadows: Vec<Shadow>,
    #[serde(default)]
    pub weather: Option<SeenWeather>,
}

impl ChronolocateInput {
    /// The media and every evidence item the input cites, once.
    fn cited(&self) -> Vec<&str> {
        let mut all: Vec<&str> = (self.claims.iter().map(|c| &c.evidence_sha256))
            .chain(self.shadows.iter().map(|s| &s.evidence_sha256))
            .chain(self.weather.iter().map(|w| &w.evidence_sha256))
            .filter_map(|sha| sha.as_deref())
            .chain([self.subject_sha256.as_str()])
            .collect();
        all.sort_unstable();
        all.dedup();
        all
    }
}

impl AdapterInput for ChronolocateInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let input: Self = from_serde(raw)?;
        let mut errors = Vec::new();
        check_place(input.latitude, input.longitude, &mut errors);
        if input.accuracy_m.is_some_and(|m| !m.is_finite() || m < 0.0) {
            errors.push(InputError::at("accuracy_m", "Input should be greater than or equal to 0"));
        }
        for (field, text) in
            [("investigation_id", &input.investigation_id), ("subject_id", &input.subject_id)]
        {
            if text.trim().is_empty() {
                errors.push(InputError::at(field, "Input should not be empty"));
            }
        }
        if input.claims.iter().any(|c| c.windows.iter().any(Span::is_empty)) {
            errors.push(InputError::at("claims", "a window ends before it begins"));
        }
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    fn json_schema() -> Value {
        let text = || json!({"type": "string"});
        let optional = |inner: Value| json!({"anyOf": [inner, {"type": "null"}], "default": null});
        let window = json!({
            "additionalProperties": false,
            "properties": {
                "from": optional(json!({"format": "date-time", "type": "string"})),
                "to": optional(json!({"format": "date-time", "type": "string"})),
            },
            "type": "object",
        });
        let claim = json!({
            "additionalProperties": false,
            "properties": {
                "id": text(), "kind": text(), "source": text(), "reason": text(), "stated": optional(text()),
                "url": optional(text()),
                "trust": {"enum": ["high", "medium", "low"], "type": "string"},
                "limits": {"type": "boolean"},
                "windows": {"items": window, "type": "array"},
                "evidence_sha256": optional(text()),
            },
            "required": ["id", "kind", "source", "trust", "limits", "windows"],
            "type": "object",
        });
        let shadow = json!({
            "additionalProperties": false,
            "properties": {
                "clue_id": text(), "source": text(), "evidence_sha256": optional(text()),
                "sun": {"description": "The value of a sun constraint (13 §5.4)", "type": "object"},
            },
            "required": ["clue_id", "sun"],
            "type": "object",
        });
        let weather = json!({
            "additionalProperties": false,
            "properties": {
                "seen": Seen::json_schema(),
                "clue_ids": {"items": text(), "type": "array"},
                "evidence_sha256": optional(text()),
            },
            "required": ["seen"],
            "type": "object",
        });
        json!({
            "additionalProperties": false,
            "properties": {
                "investigation_id": text(),
                "subject_id": text(),
                "subject_sha256": text(),
                "latitude": {"maximum": 90, "minimum": -90, "type": "number"},
                "longitude": {"maximum": 180, "minimum": -180, "type": "number"},
                "accuracy_m": optional(json!({"minimum": 0, "type": "number"})),
                "claims": {"items": claim, "type": "array"},
                "shadows": {"items": shadow, "type": "array"},
                "weather": optional(weather),
            },
            "required": ["investigation_id", "subject_id", "subject_sha256", "latitude", "longitude", "claims"],
            "title": "ChronolocateInput",
            "type": "object",
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

// ---------- the result ----------

/// What a claim, a shadow or the weather did to the time left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// It ruled some of the time out.
    Narrowed,
    /// It fits, and ruled nothing out.
    Fits,
    /// With what came before it no time would be left, so it was not used.
    SetAside,
    /// It sets no limit.
    Compared,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimOutcome {
    #[serde(flatten)]
    pub claim: TimeClaim,
    pub effect: Effect,
    /// For the file's own date: whether it lies in the outcome.
    pub agrees: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShadowOutcome {
    #[serde(flatten)]
    pub shadow: Shadow,
    pub effect: Effect,
    /// How many times the sun stood like that in the time that was left.
    pub windows_total: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherOutcome {
    #[serde(flatten)]
    pub weather: SeenWeather,
    pub effect: Effect,
    pub hours: Hours,
    /// The archive's answer.
    pub archive_sha256: String,
    pub grid_latitude: f64,
    pub grid_longitude: f64,
    pub attribution: String,
}

/// The result: when the picture was taken, and what says so.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chronolocation {
    pub investigation_id: String,
    pub subject_id: String,
    pub latitude: f64,
    pub longitude: f64,
    /// UTC; `to` is always known, `from` only when something says how old the picture can be.
    pub time_range: Span,
    /// The times left inside the part that was searched, the first 50.
    pub windows: Vec<Span>,
    pub windows_total: usize,
    /// The days those windows are on.
    pub days_total: usize,
    /// Where shadows and weather were checked; none when there were none to check.
    pub searched: Option<Span>,
    /// The lowest trust among what narrowed the outcome.
    pub trust: Trust,
    pub claims: Vec<ClaimOutcome>,
    pub shadows: Vec<ShadowOutcome>,
    pub weather: Option<WeatherOutcome>,
    /// The `HdGeolocation` that holds the outcome.
    pub entity_id: String,
    /// The report.
    pub evidence_sha256: String,
}

// ---------- the run ----------

/// The time left, and the least trusted thing that narrowed it.
struct Left {
    spans: Vec<Span>,
    trust: Trust,
}

impl Left {
    /// Cuts what is left to `allowed`, unless nothing would be left.
    fn apply(&mut self, allowed: &[Span], trust: Trust) -> Effect {
        let next = intersect(&self.spans, allowed);
        if next.is_empty() {
            return Effect::SetAside;
        }
        if next == self.spans {
            return Effect::Fits;
        }
        self.spans = next;
        self.trust = self.trust.max(trust);
        Effect::Narrowed
    }
}

/// `2024-06-01T10:00:00Z/2024-08-01T12:00:00Z`: an ISO 8601 interval, `..` for an open start.
pub fn interval(range: &Span) -> String {
    let end = |at: Option<i64>| at.map_or_else(|| "..".to_owned(), iso);
    format!("{}/{}", end(range.from), end(range.to))
}

fn message(range: &Span, windows: &[Span], days: usize, set_aside: usize) -> String {
    let to = range.to.map(short).unwrap_or_default();
    let mut text = match range.from {
        Some(from) => format!("Taken between {} and {to} UTC", short(from)),
        None => format!("Taken by {to} UTC"),
    };
    if windows.len() > 1 {
        let s = if days == 1 { "" } else { "s" };
        text.push_str(&format!(", at one of {} times on {days} day{s}", windows.len()));
    }
    if set_aside > 0 {
        let is = if set_aside == 1 { "source contradicts" } else { "sources contradict" };
        text.push_str(&format!("; {set_aside} {is} this"));
    }
    text
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct GeoChronolocate;

#[async_trait]
impl Adapter for GeoChronolocate {
    type Input = ChronolocateInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: ChronolocateInput) -> Result<RunSummary, AdapterError> {
        // A finding may rest only on evidence of this case.
        for sha256 in input.cited() {
            if ctx.read_evidence(sha256).await?.is_none() {
                return Err(AdapterError::invalid_input(format!("evidence {sha256} is not in this case")));
            }
        }
        let place = (input.latitude, input.longitude);
        let accuracy = input.accuracy_m.unwrap_or(0.0);

        // Whatever the case says, the picture exists now.
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let mut left = Left { spans: vec![Span { from: None, to: Some(now) }], trust: Trust::High };
        let mut claims: Vec<ClaimOutcome> = Vec::with_capacity(input.claims.len());
        for claim in &input.claims {
            let effect = if claim.limits {
                left.apply(&normalise(claim.windows.clone()), claim.trust)
            } else {
                Effect::Compared
            };
            claims.push(ClaimOutcome { claim: claim.clone(), effect, agrees: None });
        }

        // Shadows and weather are checked back from the latest time, as far as the limit allows. What
        // lies before that was not looked at, so it stays possible.
        let known_from = left.spans.first().and_then(|s| s.from);
        let latest = left.spans.last().and_then(|s| s.to).unwrap_or(now);
        let search_from = latest - config_int(ctx, "max_days")? * DAY;
        let to_search = Span::new(known_from.map_or(search_from, |from| from.max(search_from)), latest);
        let whole = known_from.is_some_and(|from| from >= search_from);
        let nothing_to_check = input.shadows.is_empty() && input.weather.is_none();
        let mut checked = Left { spans: intersect(&left.spans, &[to_search]), trust: left.trust };

        ctx.progress(10.0, "checking the sun").await?;
        let mut shadows = Vec::with_capacity(input.shadows.len());
        for shadow in &input.shadows {
            // Minutes of three years: long enough to keep off the runtime's threads.
            let (sun, spans) = (shadow.sun.clone(), checked.spans.clone());
            let found =
                tokio::task::spawn_blocking(move || sun::windows(place.0, place.1, accuracy, &sun, &spans))
                    .await
                    .map_err(|_| AdapterError::parse_error("the sun check failed"))?;
            let effect = checked.apply(&found, Trust::Medium);
            shadows.push(ShadowOutcome { shadow: shadow.clone(), effect, windows_total: found.len() });
        }

        // Shadows need the sun, whether or not anybody noted the weather.
        let shines = shadows.iter().any(|s| s.effect != Effect::SetAside);
        let weather = match &input.weather {
            Some(weather) => Some(SeenWeather {
                seen: Seen { sun_out: weather.seen.sun_out || shines, ..weather.seen },
                ..weather.clone()
            }),
            None if shines => Some(SeenWeather {
                seen: Seen { sun_out: true, ..Seen::default() },
                clue_ids: input.shadows.iter().map(|s| s.clue_id.clone()).collect(),
                evidence_sha256: None,
            }),
            None => None,
        };
        let mut evidence = 1;
        let weather = match weather.filter(|w| !w.seen.is_empty()) {
            None => None,
            Some(weather) => {
                let first =
                    checked.spans.first().and_then(|s| s.from).unwrap_or(to_search.from.unwrap_or(latest));
                let last = checked.spans.last().and_then(|s| s.to).unwrap_or(latest);
                if last < ARCHIVE_START {
                    None
                } else {
                    ctx.progress(50.0, "asking Open-Meteo").await?;
                    let (hourly, archive_sha256) = fetch(ctx, place, first.max(ARCHIVE_START), last).await?;
                    evidence += 1;
                    let fits = hourly.check(&weather.seen, &checked.spans);
                    let effect = checked.apply(&fits.left, Trust::Medium);
                    Some(WeatherOutcome {
                        weather,
                        effect,
                        hours: fits.hours,
                        archive_sha256,
                        grid_latitude: hourly.latitude,
                        grid_longitude: hourly.longitude,
                        attribution: ATTRIBUTION.to_owned(),
                    })
                }
            }
        };

        // Before the part that was searched only the claims speak.
        let from =
            if whole && !nothing_to_check { checked.spans.first().and_then(|s| s.from) } else { known_from };
        let windows = if nothing_to_check { left.spans.clone() } else { checked.spans };
        let time_range = Span { from, to: windows.last().and_then(|s| s.to).or(Some(latest)) };
        let mut possible = windows.clone();
        if !whole && !nothing_to_check {
            possible.push(Span { from: known_from, to: to_search.from });
        }
        let possible = normalise(possible);
        for outcome in claims.iter_mut().filter(|o| o.claim.kind == "file_metadata") {
            let stated = normalise(outcome.claim.windows.clone());
            outcome.agrees = Some(!intersect(&stated, &possible).is_empty());
        }
        let set_aside = claims.iter().filter(|c| c.effect == Effect::SetAside).count()
            + shadows.iter().filter(|s| s.effect == Effect::SetAside).count()
            + usize::from(weather.as_ref().is_some_and(|w| w.effect == Effect::SetAside));
        let mut days: Vec<String> = windows
            .iter()
            .filter_map(|w| Some((w.from?, w.to?)))
            .flat_map(|(from, to)| (from.div_euclid(DAY)..=to.div_euclid(DAY)).map(|d| day(d * DAY)))
            .collect();
        days.dedup();

        let mut result = Chronolocation {
            investigation_id: input.investigation_id.clone(),
            subject_id: input.subject_id.clone(),
            latitude: input.latitude,
            longitude: input.longitude,
            time_range,
            windows_total: windows.len(),
            days_total: days.len(),
            windows,
            searched: (!nothing_to_check).then_some(to_search),
            trust: checked.trust,
            claims,
            shadows,
            weather,
            entity_id: String::new(),
            evidence_sha256: String::new(),
        };
        let text = message(&time_range, &result.windows, days.len(), set_aside);

        let report = capture_report(ctx, &input, &result, &text).await?;
        let mut props = Props::new();
        props.set("subject", [input.subject_id.as_str()]);
        props.set("investigation", [input.investigation_id.as_str()]);
        props.set("timeRange", [interval(&time_range)]);
        let options = EmitOptions {
            evidence: Some(report.clone()),
            confidence: Some(result.trust.confidence()),
            ..EmitOptions::default()
        };
        result.entity_id = ctx.emit_entity("HdGeolocation", &props, options).await?.id;
        result.evidence_sha256 = report.sha256.to_string();
        result.windows.truncate(WINDOWS_LISTED);
        emit_result(ctx, &result).await?;
        Ok(RunSummary { message: text, results: 1, evidence, tool_version: None })
    }
}

/// The working as JSON: the result with every window, and in the record of how it was made the
/// evidence it rests on.
async fn capture_report(
    ctx: &dyn RunContext,
    input: &ChronolocateInput,
    result: &Chronolocation,
    text: &str,
) -> Result<heimdall_core::evidence::EvidenceRef, AdapterError> {
    let unwritable = |_| AdapterError::parse_error("the report could not be written");
    let mut report = match serde_json::to_value(result).map_err(unwritable)? {
        Value::Object(report) => report,
        _ => Map::new(),
    };
    // Not known until the report itself is stored.
    report.remove("entity_id");
    report.remove("evidence_sha256");
    report.insert("summary".to_owned(), json!(text));
    let bytes = serde_json::to_vec_pretty(&report).map_err(unwritable)?;
    let mut sources: Vec<&str> = input.cited();
    sources.extend(result.weather.as_ref().map(|w| w.archive_sha256.as_str()));
    let transform = json!({
        "op": "chronolocate",
        "investigation_id": input.investigation_id,
        "sources": sources,
    });
    let options = CaptureOptions {
        mime: Some("application/json".to_owned()),
        origin: Some("derived".to_owned()),
        original_name: Some(format!("chronolocation_{}.json", input.investigation_id)),
        derived_from: Some(input.subject_sha256.clone()),
        transform: transform.as_object().cloned(),
        ..CaptureOptions::default()
    };
    ctx.capture(bytes.into(), options).await
}
