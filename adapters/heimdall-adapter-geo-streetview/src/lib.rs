//! `geo_streetview`: look at street view at a chosen position and direction, in a web viewer on the
//! warm browser profiles (GEO-022, 13 §6, card A26). Port of `backend/heimdall/adapters/geo_streetview/`.
//!
//! The input is numbers only (a position, a camera, and optionally a walk), so no case media can leave.
//! The adapter builds the viewer address itself, waits for the panorama, hides the interface, takes a
//! screenshot and reads the panorama id, its own position and the capture date. Each view is one
//! evidence item. A walk steps along the road from the first panorama and sweeps the headings at each
//! stop; it never takes more steps than asked, nor more than `max_steps`, and the whole run never
//! loads more than `max_loads` viewer pages.
//!
//! Sources are data: a section of `selectors.yaml` plus an address reader in [`parse`]. Google Maps
//! Street View is the one implemented.

pub mod parse;
pub mod pyunicode;

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::{
    BrowserPage, Selectors, WaitUntil, dismiss_consent, first_match, pause, pause_default,
};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, CaptureData, CaptureOptions, InputError, RunContext,
    RunSummary, cancelled, emit_result,
};
use heimdall_core::canonical::py_float_repr;
use heimdall_geoint_types::lax;
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::time::Instant;

pub use parse::{ViewKind, ViewState};

/// The manifest, as the reference's `adapter.toml` (a copy; the catalogue's parity test checks it).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// The viewers' DOM knowledge, a copy of the reference's `selectors.yaml`, and its lock.
pub const SELECTORS_YAML: &str = include_str!("../selectors.yaml");
pub const SELECTORS_LOCK: &str = include_str!("../selectors.lock");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_streetview's adapter.toml is valid")
});

static SEL: LazyLock<Result<Selectors, AdapterError>> =
    LazyLock::new(|| Selectors::from_yaml(SELECTORS_YAML));

/// `SEL`: the adapter's selectors.
pub fn selectors() -> Result<&'static Selectors, AdapterError> {
    SEL.as_ref().map_err(Clone::clone)
}

/// For the panorama to appear, per page.
pub const VIEW_TIMEOUT: Duration = Duration::from_secs(45);
/// The address has to stay without a panorama this long to count as "no panorama".
pub const NO_PANORAMA: Duration = Duration::from_secs(5);
/// The date label is drawn a little after the picture.
pub const DATE_WAIT: Duration = Duration::from_secs(3);
/// For the picture to stop changing (tiles sharpening) before the screenshot.
pub const SETTLE: Duration = Duration::from_secs(8);
pub const SETTLE_POLL: Duration = Duration::from_millis(600);
pub const MAX_HANDOFFS: u32 = 2;
pub const HANDOFF_SETTLE: Duration = Duration::from_secs(10);
pub const POLL: Duration = Duration::from_millis(400);
/// `ctx.needs_human`'s default.
pub const HANDOFF_TIMEOUT_S: i64 = 600;
/// A step that lands closer than this to the last stop didn't move.
pub const MOVED_M: f64 = 1.0;
/// A sharper change of direction is a snap to a side road, not the road bending.
pub const MAX_TURN_DEG: f64 = 100.0;
pub const JPEG_QUALITY: u8 = 90;

/// Hide every element that is neither the picture, nor around it, nor inside it. The picture is the
/// largest visible match of the selector. Returns false when there is no picture to keep. The
/// reference's script, character for character.
pub const KEEP_ONLY_PICTURE: &str = r"([picture, extra]) => {
  let best = null, area = 0;
  for (const el of document.querySelectorAll(picture)) {
    const r = el.getBoundingClientRect();
    if (r.width * r.height > area) { best = el; area = r.width * r.height; }
  }
  if (!best) return false;
  const hide = (el) => el.style.setProperty('visibility', 'hidden', 'important');
  for (const el of document.body.querySelectorAll('*')) {
    if (el === best || el.contains(best) || best.contains(el)) {
      el.style.setProperty('visibility', 'visible', 'important');
    } else if (!['SCRIPT', 'STYLE', 'LINK', 'TEMPLATE'].includes(el.tagName)) hide(el);
  }
  for (const selector of extra) document.querySelectorAll(selector).forEach(hide);
  return true;
}";

/// What the catalogue holds.
pub fn adapter() -> GeoStreetView {
    GeoStreetView { pauses: true }
}

/// The viewer (`Source`, a closed choice).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Google,
}

impl Source {
    pub const fn as_str(self) -> &'static str {
        match self {
            Source::Google => "google",
        }
    }
}

/// The job input (`StreetViewInput`): numbers and a closed choice only, so nothing of the case can
/// be put in a request (13 §6).
#[derive(Debug, Clone, PartialEq)]
pub struct StreetViewInput {
    pub source: Source,
    pub lat: f64,
    pub lon: f64,
    /// Compass degrees, 0 = north.
    pub heading: f64,
    /// Degrees up (+) or down (-).
    pub pitch: f64,
    /// 1 = a 90° wide view.
    pub zoom: f64,
    /// 0 = one stop, no walk.
    pub steps: i64,
    pub step_m: f64,
    /// Defaults to the heading.
    pub bearing: Option<f64>,
    /// Headings per stop, spread around 360°.
    pub sweep: i64,
    /// `zoom` was left out. pydantic doesn't validate a default, so the reference keeps `zoom=1` as
    /// the int it is written as, which shows in the evidence record's `requested.zoom`.
    pub zoom_defaulted: bool,
}

impl StreetViewInput {
    /// An input at a position with every default.
    pub fn at(lat: f64, lon: f64) -> Self {
        Self {
            source: Source::Google,
            lat,
            lon,
            heading: 0.0,
            pitch: 0.0,
            zoom: 1.0,
            steps: 0,
            step_m: 15.0,
            bearing: None,
            sweep: 1,
            zoom_defaulted: true,
        }
    }
}

/// A float as the reference holds it: an int when the field was left at its int default.
fn number(value: f64, defaulted: bool) -> Value {
    #[allow(clippy::cast_possible_truncation)] // the defaults are small whole numbers
    if defaulted { json!(value as i64) } else { json!(value) }
}

/// A float field with `ge`/`le` bounds, checked in pydantic's order (`le` first, so NaN fails it).
fn bounded_float(value: &Value, ge: i64, le: i64) -> Result<f64, String> {
    let f = lax::float(value)?;
    #[allow(clippy::cast_precision_loss)] // small bounds
    if f.is_nan() || f > le as f64 {
        return Err(format!("Input should be less than or equal to {le}"));
    }
    #[allow(clippy::cast_precision_loss)]
    if f < ge as f64 {
        return Err(format!("Input should be greater than or equal to {ge}"));
    }
    Ok(f)
}

/// An int field with `ge`/`le` bounds.
fn bounded_int(value: &Value, ge: i64, le: i64) -> Result<i64, String> {
    if let Value::Number(n) = value
        && n.is_u64()
        && n.as_i64().is_none()
    {
        // Python's ints have no bound: past i64 is past every bound here.
        return Err(format!("Input should be less than or equal to {le}"));
    }
    let n = lax::int(value)?;
    if n > le {
        return Err(format!("Input should be less than or equal to {le}"));
    }
    if n < ge {
        return Err(format!("Input should be greater than or equal to {ge}"));
    }
    Ok(n)
}

/// A field with a default: missing is `None` (the default stays), anything else goes through `read`.
fn given<T>(
    object: &Map<String, Value>,
    name: &str,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Option<T> {
    let value = object.get(name)?;
    read(value).map_err(|msg| errors.push(InputError::at(name, msg))).ok()
}

/// A required field.
fn required<T>(
    object: &Map<String, Value>,
    name: &str,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> Option<T> {
    if !object.contains_key(name) {
        errors.push(InputError::at(name, "Field required"));
        return None;
    }
    given(object, name, errors, read)
}

impl AdapterInput for StreetViewInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of StreetViewInput",
            )]);
        };
        let mut errors = Vec::new();
        let mut input = StreetViewInput::at(0.0, 0.0);
        if let Some(source) = given(object, "source", &mut errors, |v| match v.as_str() {
            Some("google") => Ok(Source::Google),
            _ => Err("Input should be 'google'".to_owned()),
        }) {
            input.source = source;
        }
        input.lat = required(object, "lat", &mut errors, |v| bounded_float(v, -90, 90)).unwrap_or(0.0);
        input.lon = required(object, "lon", &mut errors, |v| bounded_float(v, -180, 180)).unwrap_or(0.0);
        if let Some(f) = given(object, "heading", &mut errors, |v| bounded_float(v, 0, 360)) {
            input.heading = f;
        }
        if let Some(f) = given(object, "pitch", &mut errors, |v| bounded_float(v, -90, 90)) {
            input.pitch = f;
        }
        input.zoom_defaulted = !object.contains_key("zoom");
        if let Some(f) = given(object, "zoom", &mut errors, |v| bounded_float(v, 1, 8)) {
            input.zoom = f;
        }
        if let Some(n) = given(object, "steps", &mut errors, |v| bounded_int(v, 0, 20)) {
            input.steps = n;
        }
        if let Some(f) = given(object, "step_m", &mut errors, |v| bounded_float(v, 5, 100)) {
            input.step_m = f;
        }
        input.bearing = given(object, "bearing", &mut errors, |v| match v {
            Value::Null => Ok(None),
            v => bounded_float(v, 0, 360).map(Some),
        })
        .flatten();
        if let Some(n) = given(object, "sweep", &mut errors, |v| bounded_int(v, 1, 8)) {
            input.sweep = n;
        }
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`.
    fn dump(&self) -> Option<Value> {
        Some(json!({
            "source": self.source.as_str(),
            "lat": self.lat,
            "lon": self.lon,
            "heading": self.heading,
            "pitch": self.pitch,
            "zoom": self.zoom,
            "steps": self.steps,
            "step_m": self.step_m,
            "bearing": self.bearing,
            "sweep": self.sweep,
        }))
    }

    fn json_schema() -> Value {
        let bounded = |min: i64, max: i64, extra: Value| {
            let mut schema = json!({"maximum": max, "minimum": min, "type": "number"});
            if let (Some(s), Value::Object(e)) = (schema.as_object_mut(), extra) {
                s.extend(e);
            }
            schema
        };
        json!({
            "description": "Numbers and a closed choice only: nothing of the case can be put in a request (13 \u{a7}6).",
            "properties": {
                "source": {"const": "google", "default": "google", "title": "Viewer", "type": "string"},
                "lat": bounded(-90, 90, json!({"title": "Latitude"})),
                "lon": bounded(-180, 180, json!({"title": "Longitude"})),
                "heading": bounded(0, 360, json!({
                    "default": 0, "description": "Compass degrees, 0 = north", "title": "Heading",
                })),
                "pitch": bounded(-90, 90, json!({
                    "default": 0, "description": "Degrees up (+) or down (-)", "title": "Pitch",
                })),
                "zoom": bounded(1, 8, json!({
                    "default": 1, "description": "1 = a 90\u{b0} wide view", "title": "Zoom",
                })),
                "steps": {
                    "default": 0, "description": "0 = one stop, no walk", "maximum": 20, "minimum": 0,
                    "title": "Walk: steps", "type": "integer",
                },
                "step_m": bounded(5, 100, json!({"default": 15, "title": "Walk: metres per step"})),
                "bearing": {
                    "anyOf": [{"maximum": 360, "minimum": 0, "type": "number"}, {"type": "null"}],
                    "default": null,
                    "description": "Defaults to the heading",
                    "title": "Walk: direction",
                },
                "sweep": {
                    "default": 1, "description": "Spread around 360\u{b0}", "maximum": 8, "minimum": 1,
                    "title": "Headings per stop", "type": "integer",
                },
            },
            "required": ["lat", "lon"],
            "title": "StreetViewInput",
            "type": "object",
        })
    }
}

/// A camera: a position and where it looks.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Camera {
    pub lat: f64,
    pub lon: f64,
    pub heading: f64,
    pub pitch: f64,
}

/// One look (`StreetView`). `found` false: the viewer has no panorama near the requested position
/// (no evidence).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StreetView {
    pub source: String,
    pub found: bool,
    /// 0 = the start, then one per step of the walk.
    pub stop: i64,
    pub requested: Camera,
    pub zoom: f64,
    /// The panorama's own position, and the camera the viewer reports.
    pub actual: Option<Camera>,
    pub fov: Option<f64>,
    /// From the requested position to the panorama's.
    pub offset_m: Option<f64>,
    pub pano_id: Option<String>,
    /// YYYY-MM, as the viewer shows it.
    pub capture_date: Option<String>,
    /// A visitor's photo sphere: position and date are the uploader's.
    pub contributed: bool,
    pub url: Option<String>,
    pub evidence_sha256: Option<String>,
}

/// A source's section of `selectors.yaml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Viewer {
    pub url: String,
    pub pano_url: String,
    pub picture: String,
    pub hide: Vec<String>,
    pub loaded: String,
    pub capture_date: Vec<String>,
    pub no_panorama: Vec<String>,
    pub challenge: Vec<String>,
    pub consent: Vec<String>,
}

impl Viewer {
    /// `SEL.at(f"sources.{source}")`.
    pub fn of(sel: &Selectors, source: Source) -> Result<Self, AdapterError> {
        let at = |key: &str| format!("sources.{}.{key}", source.as_str());
        Ok(Self {
            url: sel.at_str(&at("url"))?.to_owned(),
            pano_url: sel.at_str(&at("pano_url"))?.to_owned(),
            picture: sel.at_str(&at("picture"))?.to_owned(),
            hide: sel.at_list(&at("hide"))?,
            loaded: sel.at_str(&at("loaded"))?.to_owned(),
            capture_date: sel.at_list(&at("capture_date"))?,
            no_panorama: sel.at_list(&at("no_panorama"))?,
            challenge: sel.at_list(&at("challenge"))?,
            consent: sel.at_list(&at("consent"))?,
        })
    }
}

/// `int(value)` of a config value. Python raises on what it can't read (an internal error); here
/// that is a `ParseError` with the same text.
fn config_int(config: &Map<String, Value>, name: &str) -> Result<i64, AdapterError> {
    let crash = |msg: String| AdapterError::parse_error(msg);
    let value = config.get(name).ok_or_else(|| crash(format!("KeyError: '{name}'")))?;
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => Ok(i),
            (None, Some(f)) if f.is_finite() && f.abs() < 9.2e18 => {
                #[allow(clippy::cast_possible_truncation)] // int() truncates; in range, checked
                Ok(f.trunc() as i64)
            }
            _ => Err(crash(format!("int() of {n}"))),
        },
        Value::String(s) => {
            let text = lax::py_strip(s).replace('_', "");
            text.parse::<i64>()
                .map_err(|_| crash(format!("invalid literal for int() with base 10: {}", pystr_repr(s))))
        }
        _ => Err(crash(format!("int() argument must be a string or a real number, not {value}"))),
    }
}

fn pystr_repr(s: &str) -> String {
    heimdall_adapter_sdk::pystr::repr(s)
}

/// `str(value)` of a config value, as an f-string shows it.
fn config_text(config: &Map<String, Value>, name: &str) -> String {
    match config.get(name) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if n.is_f64() => py_float_repr(f),
            _ => n.to_string(),
        },
        Some(Value::Null) | None => "None".to_owned(),
        Some(other) => other.to_string(),
    }
}

/// The adapter. `pauses` off skips the human-paced gaps between actions (tests, as the reference's
/// tests patch `pause` out).
#[derive(Debug, Clone, Copy)]
pub struct GeoStreetView {
    pub pauses: bool,
}

impl GeoStreetView {
    /// Without the paced gaps, for tests on a virtual clock.
    pub fn without_pauses() -> Self {
        Self { pauses: false }
    }
}

/// Viewer pages this run may still load.
struct Budget {
    left: i64,
}

impl Budget {
    fn take(&mut self) -> bool {
        if self.left <= 0 {
            return false;
        }
        self.left -= 1;
        true
    }
}

/// One run's state: the views so far and the panoramas already seen.
struct Walk<'a> {
    ctx: &'a dyn RunContext,
    viewer: Viewer,
    input: &'a StreetViewInput,
    headings: Vec<f64>,
    fov: f64,
    total: i64,
    views: Vec<StreetView>,
    seen: HashSet<String>,
    budget: Budget,
    pauses: bool,
}

impl Walk<'_> {
    async fn look(
        &mut self,
        stop: i64,
        at: (f64, f64),
        heading: f64,
        pano_id: Option<String>,
    ) -> Result<StreetView, AdapterError> {
        if self.total == 0 {
            return Err(AdapterError::parse_error("ZeroDivisionError: division by zero"));
        }
        #[allow(clippy::cast_precision_loss)] // small counts
        let pct = (100 * self.views.len() as i64) as f64 / self.total as f64;
        let pct = if pct < 95.0 { pct } else { 95.0 };
        self.ctx.progress(pct, &format!("Stop {stop}: looking {heading:.0}\u{b0}")).await?;
        let view = self.look_once(stop, at, heading, pano_id.as_deref()).await?;
        self.views.push(view.clone());
        emit_result(self.ctx, &view).await?;
        Ok(view)
    }

    /// Every heading at one stop: the first view finds the panorama, the rest stay on it. Returns
    /// that first view and whether its panorama is new to this run (only then are the other
    /// headings looked at). None when the budget ran out before the first view.
    async fn stop_at(
        &mut self,
        stop: i64,
        at: (f64, f64),
    ) -> Result<Option<(StreetView, bool)>, AdapterError> {
        if !self.budget.take() {
            return Ok(None);
        }
        let first = self.look(stop, at, self.headings[0], None).await?;
        let (Some(actual), Some(pano_id)) = (first.actual.filter(|_| first.found), first.pano_id.clone())
        else {
            return Ok(Some((first, false)));
        };
        if self.seen.contains(&pano_id) {
            return Ok(Some((first, false)));
        }
        self.seen.insert(pano_id.clone());
        let others: Vec<f64> = self.headings[1..].to_vec();
        for heading in others {
            if self.ctx.cancelled().is_set() || !self.budget.take() {
                break;
            }
            self.look(stop, (actual.lat, actual.lon), heading, Some(pano_id.clone())).await?;
        }
        Ok(Some((first, true)))
    }

    /// Open one view and capture it. One page load, one rate-limit token.
    async fn look_once(
        &self,
        stop: i64,
        (lat, lon): (f64, f64),
        heading: f64,
        pano_id: Option<&str>,
    ) -> Result<StreetView, AdapterError> {
        let ctx = self.ctx;
        let session = ctx.browser()?;
        let page = session.page();
        let inp = self.input;
        let requested = Camera { lat, lon, heading, pitch: inp.pitch };
        let camera = (lat, lon, heading, inp.pitch);
        let by_position = || parse::view_url(&self.viewer.url, camera, self.fov, None);
        let url = match pano_id {
            Some(id) => match parse::view_url(&self.viewer.pano_url, camera, self.fov, Some(id)) {
                Ok(url) => url,
                // An id that isn't a plain token: ask by position instead.
                Err(_) => by_position()?,
            },
            None => by_position()?,
        };
        ctx.rate().acquire().await?;
        if self.pauses {
            pause(Duration::from_millis(300), Duration::from_millis(1200)).await;
        }
        page.goto_until(&url, WaitUntil::DomContentLoaded).await?;
        let state = self.wait_for_view(page).await?;
        let not_found = || StreetView {
            source: inp.source.as_str().to_owned(),
            found: false,
            stop,
            requested,
            zoom: inp.zoom,
            actual: None,
            fov: None,
            offset_m: None,
            pano_id: None,
            capture_date: None,
            contributed: false,
            url: None,
            evidence_sha256: None,
        };
        let Some(mut state) = state else {
            ctx.log().info(
                "streetview.no_panorama",
                &[("source", json!(inp.source.as_str())), ("stop", json!(stop))],
            );
            return Ok(not_found());
        };
        let (Some(mut at_lat), Some(mut at_lon)) = (state.lat, state.lon) else {
            ctx.log().info(
                "streetview.no_panorama",
                &[("source", json!(inp.source.as_str())), ("stop", json!(stop))],
            );
            return Ok(not_found());
        };
        let date = self.capture_date(page).await?;
        // The address may have been refined while the date was read.
        let latest = parse::read_state(inp.source, &page.url());
        if latest.kind == ViewKind::Pano
            && let (Some(la), Some(lo)) = (latest.lat, latest.lon)
        {
            (at_lat, at_lon) = (la, lo);
            state = latest;
        }
        let actual = Camera {
            lat: at_lat,
            lon: at_lon,
            heading: state.heading.unwrap_or(heading),
            pitch: state.pitch.unwrap_or(inp.pitch),
        };
        let shown_url = page.url();
        let image = self.settled_screenshot(page).await?;
        let offset_m = parse::py_round(parse::distance_m(lat, lon, actual.lat, actual.lon), 1);
        let mut view = StreetView {
            source: inp.source.as_str().to_owned(),
            found: true,
            stop,
            requested,
            zoom: inp.zoom,
            actual: Some(actual),
            fov: state.fov,
            offset_m: Some(offset_m),
            pano_id: state.pano_id.clone(),
            capture_date: date.clone(),
            contributed: state.contributed,
            url: Some(shown_url.clone()),
            evidence_sha256: None,
        };
        let mut requested_record = Map::new();
        for (k, v) in [("lat", lat), ("lon", lon), ("heading", heading), ("pitch", inp.pitch)] {
            requested_record.insert(k.to_owned(), json!(v));
        }
        requested_record.insert("zoom".to_owned(), number(inp.zoom, inp.zoom_defaulted));
        let mut transform = Map::new();
        transform.insert("op".to_owned(), json!("streetview"));
        transform.insert("source".to_owned(), json!(inp.source.as_str()));
        transform.insert("pano_id".to_owned(), json!(view.pano_id));
        transform.insert("capture_date".to_owned(), json!(date));
        transform.insert("contributed".to_owned(), json!(state.contributed));
        transform.insert("requested".to_owned(), Value::Object(requested_record));
        transform.insert(
            "actual".to_owned(),
            json!({
                "lat": actual.lat, "lon": actual.lon, "heading": actual.heading, "pitch": actual.pitch,
                "fov": state.fov,
            }),
        );
        transform.insert("offset_m".to_owned(), json!(offset_m));
        transform.insert("browser".to_owned(), json!(session.browser_version()));
        let options = CaptureOptions {
            mime: Some("image/jpeg".to_owned()),
            source_url: Some(shown_url),
            original_name: Some(format!("streetview_{}_{stop:02}_{heading:03.0}.jpg", inp.source.as_str())),
            transform: Some(transform),
            ..CaptureOptions::default()
        };
        let evidence = ctx.capture(CaptureData::Bytes(image), options).await?;
        view.evidence_sha256 = Some(evidence.sha256.to_string());
        Ok(view)
    }

    /// Until the viewer shows a panorama (its state) or settles on having none (None).
    ///
    /// Consent screens are dismissed; a challenge or sign-in wall pauses the run for the operator,
    /// as `browser_kit::wait_for_ready` does for the search engines. The viewer counts as having no
    /// panorama when it says so, or when its address stays without a panorama for [`NO_PANORAMA`].
    async fn wait_for_view(&self, page: &dyn BrowserPage) -> Result<Option<ViewState>, AdapterError> {
        let ctx = self.ctx;
        let v = &self.viewer;
        let mut handoffs = 0;
        let mut deadline = Instant::now() + VIEW_TIMEOUT;
        let mut settle_until: Option<Instant> = None;
        let mut none_since: Option<Instant> = None;
        loop {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            let state = parse::read_state(self.input.source, &page.url());
            if state.kind == ViewKind::Pano
                && page.is_visible(&v.picture).await?
                && page.is_visible(&v.loaded).await?
            {
                return Ok(Some(state));
            }
            if dismiss_consent(page, &v.consent).await? {
                ctx.log().info("browser.consent_dismissed", &[("url", Value::String(page.url()))]);
                if self.pauses {
                    pause_default().await;
                }
                continue;
            }
            let challenge = first_match(page, &v.challenge).await?;
            let now = Instant::now();
            if challenge.is_some() && settle_until.is_some_and(|until| now < until) {
                tokio::time::sleep(POLL).await;
                continue;
            }
            if let Some(challenge) = challenge {
                if handoffs >= MAX_HANDOFFS {
                    return Err(AdapterError::challenge_required(format!(
                        "challenge still shown after {handoffs} hand-offs: {challenge}"
                    )));
                }
                handoffs += 1;
                ctx.log().info(
                    "browser.challenge",
                    &[("url", Value::String(page.url())), ("selector", Value::String(challenge))],
                );
                let reason = format!("Challenge on {}. Solve it in the live view, then resume.", page.url());
                ctx.needs_human(&reason, HANDOFF_TIMEOUT_S).await?;
                let until = Instant::now() + HANDOFF_SETTLE;
                settle_until = Some(until);
                deadline = until + VIEW_TIMEOUT;
                none_since = None;
                continue;
            }
            if first_match(page, &v.no_panorama).await?.is_some() {
                return Ok(None);
            }
            if state.kind == ViewKind::None {
                let since = *none_since.get_or_insert(now);
                if now - since >= NO_PANORAMA {
                    return Ok(None);
                }
            } else {
                none_since = None;
            }
            if now > deadline {
                return Err(AdapterError::timeout(format!(
                    "no panorama and no answer within {}s",
                    VIEW_TIMEOUT.as_secs()
                )));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// The capture date the viewer shows, read before the interface is hidden. None when it shows none.
    async fn capture_date(&self, page: &dyn BrowserPage) -> Result<Option<String>, AdapterError> {
        let deadline = Instant::now() + DATE_WAIT;
        loop {
            for selector in &self.viewer.capture_date {
                for text in page.all_inner_texts(selector).await? {
                    if let Some(found) = parse::capture_date(Some(&text), false) {
                        return Ok(Some(found));
                    }
                }
            }
            let found = parse::capture_date(Some(&page.inner_text("body").await?), true);
            if found.is_some() || Instant::now() > deadline {
                return Ok(found);
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Leave only the picture visible (and hide what `hide` names besides). Called before every
    /// screenshot, so interface that appears late is hidden too. Gone with the next page load.
    async fn hide_interface(&self, page: &dyn BrowserPage) -> Result<(), AdapterError> {
        page.evaluate_with(KEEP_ONLY_PICTURE, json!([self.viewer.picture, self.viewer.hide])).await?;
        Ok(())
    }

    /// A screenshot of the picture alone, once two in a row are the same (the picture has stopped
    /// sharpening), or the last one after [`SETTLE`].
    async fn settled_screenshot(&self, page: &dyn BrowserPage) -> Result<Vec<u8>, AdapterError> {
        let shoot = || async {
            self.hide_interface(page).await?;
            page.screenshot_jpeg(JPEG_QUALITY).await
        };
        let deadline = Instant::now() + SETTLE;
        let mut shot = shoot().await?;
        while Instant::now() < deadline {
            tokio::time::sleep(SETTLE_POLL).await;
            let again = shoot().await?;
            if again == shot {
                return Ok(again);
            }
            shot = again;
        }
        Ok(shot)
    }
}

fn moved(a: &Camera, b: &Camera) -> bool {
    parse::distance_m(a.lat, a.lon, b.lat, b.lon) >= MOVED_M
}

#[async_trait]
impl Adapter for GeoStreetView {
    type Input = StreetViewInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, inp: StreetViewInput) -> Result<RunSummary, AdapterError> {
        let viewer = Viewer::of(selectors()?, inp.source)?;
        let steps = inp.steps.min(config_int(ctx.config(), "max_steps")?);
        let budget = Budget { left: config_int(ctx.config(), "max_loads")? };
        let headings = parse::sweep_headings(inp.heading, inp.sweep);
        let total = (steps + 1) * i64::try_from(headings.len()).unwrap_or(i64::MAX);
        let mut walk = Walk {
            ctx,
            viewer,
            input: &inp,
            fov: parse::fov_for_zoom(inp.zoom),
            headings,
            total,
            views: Vec::new(),
            seen: HashSet::new(),
            budget,
            pauses: self.pauses,
        };

        let mut note = String::new();
        let start = walk.stop_at(0, (inp.lat, inp.lon)).await?;
        let mut here = start.map(|(view, _)| view);
        let mut bearing = inp.bearing.unwrap_or(inp.heading);
        for stop in 1..=steps {
            let Some(origin) = here.as_ref().and_then(|h| h.actual) else {
                note = "no panorama to walk from".to_owned();
                break;
            };
            if ctx.cancelled().is_set() {
                break;
            }
            let mut landed = None;
            // One longer try when a step lands nowhere new.
            for stride in [inp.step_m, 2.0 * inp.step_m] {
                landed =
                    walk.stop_at(stop, parse::destination(origin.lat, origin.lon, bearing, stride)).await?;
                if landed.as_ref().is_none_or(|(_, fresh)| *fresh) {
                    break;
                }
            }
            let Some((there, fresh)) = landed else {
                note = format!("stopped at the limit of {} views", config_text(ctx.config(), "max_loads"));
                break;
            };
            let arrived = there.actual.filter(|actual| fresh && moved(&origin, actual));
            let Some(actual) = arrived else {
                note = format!("the road ended after {} steps", stop - 1);
                break;
            };
            let way = parse::bearing_deg(origin.lat, origin.lon, actual.lat, actual.lon);
            if parse::turn_deg(way, bearing) <= MAX_TURN_DEG {
                bearing = way; // follow the road as it bends
            }
            here = Some(there);
        }

        let views = &walk.views;
        let shown = views.iter().filter(|v| v.found).count();
        let stops = views.iter().filter(|v| v.found).map(|v| v.pano_id.clone()).collect::<HashSet<_>>().len();
        let mut message =
            if shown > 0 { format!("{shown} views at {stops} stops") } else { "no panorama here".to_owned() };
        if shown > 0 && views.len() > shown {
            message.push_str(&format!(", {} looks found none", views.len() - shown));
        }
        if !note.is_empty() {
            message.push_str(&format!("; {note}"));
        }
        ctx.progress(100.0, &message).await?;
        Ok(RunSummary {
            message,
            results: i64::try_from(views.len()).unwrap_or(i64::MAX),
            evidence: i64::try_from(shown).unwrap_or(i64::MAX),
            tool_version: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_and_the_selectors_read() {
        assert_eq!(Adapter::meta(&adapter()).name, "geo_streetview");
        let viewer = Viewer::of(selectors().unwrap(), Source::Google).unwrap();
        assert_eq!(viewer.picture, "canvas");
    }
}
