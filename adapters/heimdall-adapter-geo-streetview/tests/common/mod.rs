//! The stand-in viewer page: the parity generator's `StandIn`, call for call. Its state changes with
//! the calls made, never with time, so the adapter's waits run on tokio's paused clock as the
//! reference's run on the generator's virtual clock. A real Chromium is `heimdall-browser`'s to
//! test; an adapter crate may not depend on it.
#![allow(dead_code, clippy::unwrap_used)]

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use heimdall_adapter_geo_streetview::parse::distance_m;
use heimdall_adapter_sdk::browser_kit::{BrowserPage, WaitUntil};
use heimdall_adapter_sdk::pyjson::{DumpOptions, dumps, loads_str};
use heimdall_adapter_sdk::{AdapterError, Cancelled};
use heimdall_core::canonical::sha256_hex;
use serde_json::Value;

pub const START: (f64, f64) = (48.8580, 2.2940);
const CONSENT: [&str; 2] = ["button:has-text(\"Reject all\")", "button:has-text(\"Accept all\")"];
const CHALLENGE: [&str; 2] = ["#captcha-form", "text=/detected unusual traffic/i"];
const PICTURE: &str = "canvas";
const LOADED: &str = "[role=\"navigation\"], [role=\"contentinfo\"]";

/// A panorama on the stand-in's road.
#[derive(Debug, Clone, PartialEq)]
pub struct Pano {
    /// As the address carries it (may be percent-encoded).
    pub url_id: String,
    /// As the viewer names it once read.
    pub id: String,
    pub lat: f64,
    pub lon: f64,
    pub date: String,
    pub contributed: bool,
}

impl Pano {
    pub fn from_json(v: &Value) -> Self {
        Self {
            url_id: v["url_id"].as_str().unwrap().to_owned(),
            id: v["id"].as_str().unwrap().to_owned(),
            lat: v["lat"].as_f64().unwrap(),
            lon: v["lon"].as_f64().unwrap(),
            date: v["date"].as_str().unwrap().to_owned(),
            contributed: v["contributed"].as_bool().unwrap(),
        }
    }
}

/// What the stand-in shows (the generator's `scenario()`).
#[derive(Debug, Clone, PartialEq)]
pub struct Scenario {
    pub reach_m: f64,
    pub lag: usize,
    pub refine: bool,
    pub never_loaded: bool,
    pub date_style: String,
    pub settle_shots: Option<usize>,
    pub no_pano_style: String,
    pub consent_at: Option<usize>,
    pub challenge_at: Option<usize>,
    pub operator: String,
    pub fail_at: Option<usize>,
    pub cancel_at: Option<usize>,
}

impl Default for Scenario {
    fn default() -> Self {
        Self {
            reach_m: 30.0,
            lag: 0,
            refine: false,
            never_loaded: false,
            date_style: "footer".to_owned(),
            settle_shots: Some(2),
            no_pano_style: "street".to_owned(),
            consent_at: None,
            challenge_at: None,
            operator: "solve".to_owned(),
            fail_at: None,
            cancel_at: None,
        }
    }
}

impl Scenario {
    pub fn from_json(v: &Value) -> Self {
        let at = |k: &str| v[k].as_u64().map(|n| usize::try_from(n).unwrap());
        Self {
            reach_m: v["reach_m"].as_f64().unwrap(),
            lag: at("lag").unwrap(),
            refine: v["refine"].as_bool().unwrap(),
            never_loaded: v["never_loaded"].as_bool().unwrap(),
            date_style: v["date_style"].as_str().unwrap().to_owned(),
            settle_shots: at("settle_shots"),
            no_pano_style: v["no_pano_style"].as_str().unwrap().to_owned(),
            consent_at: at("consent_at"),
            challenge_at: at("challenge_at"),
            operator: v["operator"].as_str().unwrap().to_owned(),
            fail_at: at("fail_at"),
            cancel_at: at("cancel_at"),
        }
    }
}

/// Panoramas every `gap_m` metres along a straight road from START (the reference test's `Road`).
pub fn road(count: usize, gap_m: f64, bearing: f64) -> Vec<Pano> {
    use heimdall_adapter_geo_streetview::parse::destination;
    (0..count)
        .map(|n| {
            #[allow(clippy::cast_precision_loss)]
            let (lat, lon) = destination(START.0, START.1, bearing, n as f64 * gap_m);
            Pano {
                url_id: format!("FixturePano{n:011}"),
                id: format!("FixturePano{n:011}"),
                lat,
                lon,
                date: "May 2019".to_owned(),
                contributed: false,
            }
        })
        .collect()
}

#[derive(Default)]
struct State {
    trace: Vec<String>,
    mode: &'static str,
    requested: String,
    settled: String,
    refined: String,
    pano: Option<Pano>,
    reads: usize,
    shots: usize,
    text_calls: usize,
    gotos: usize,
    consent_done: bool,
    solved: bool,
}

pub struct StandIn {
    sc: Scenario,
    panos: Vec<Pano>,
    state: Mutex<State>,
    /// The run's cancel flag, once the context exists.
    pub cancel: OnceLock<Cancelled>,
}

impl StandIn {
    pub fn new(sc: Scenario, panos: Vec<Pano>) -> Arc<Self> {
        let state = State {
            mode: "blank",
            requested: "about:blank".into(),
            settled: "about:blank".into(),
            refined: "about:blank".into(),
            ..State::default()
        };
        Arc::new(Self { sc, panos, state: Mutex::new(state), cancel: OnceLock::new() })
    }

    pub fn trace(&self) -> Vec<String> {
        self.state.lock().unwrap().trace.clone()
    }

    /// The requests the viewer got (the `goto` calls' addresses).
    pub fn requests(&self) -> Vec<String> {
        self.trace()
            .iter()
            .filter_map(|t| t.strip_prefix("goto domcontentloaded ").map(str::to_owned))
            .collect()
    }

    fn current(&self, s: &State) -> String {
        match s.mode {
            "consent" => "https://consent.google.com/m?continue=x".to_owned(),
            "challenge" => "https://www.google.com/sorry/index?continue=x".to_owned(),
            "blank" => "about:blank".to_owned(),
            _ if s.reads <= self.sc.lag => s.requested.clone(),
            _ if self.sc.refine && s.pano.is_some() && s.reads > self.sc.lag + 2 => s.refined.clone(),
            _ => s.settled.clone(),
        }
    }

    fn settled_view(&self, s: &State) -> bool {
        s.mode == "viewer" && s.reads > self.sc.lag && s.pano.is_some()
    }

    fn nearest(&self, lat: f64, lon: f64) -> Option<Pano> {
        let mut best: Option<(&Pano, f64)> = None;
        for p in &self.panos {
            let d = distance_m(lat, lon, p.lat, p.lon);
            if best.is_none_or(|(_, b)| d < b) {
                best = Some((p, d));
            }
        }
        best.filter(|(_, d)| *d <= self.sc.reach_m).map(|(p, _)| p.clone())
    }

    /// The operator's turn during a hand-off.
    pub fn operator(&self) {
        let mut s = self.state.lock().unwrap();
        let action = self.sc.operator.clone();
        s.trace.push(format!("operator {action}"));
        match action.as_str() {
            "solve" => {
                s.solved = true;
                if s.mode == "challenge" {
                    s.mode = "viewer";
                    s.reads = 0;
                }
            }
            "cancel" => self.cancel.get().unwrap().set(),
            _ => {}
        }
    }
}

#[async_trait]
impl BrowserPage for StandIn {
    fn url(&self) -> String {
        let mut s = self.state.lock().unwrap();
        s.trace.push("url".into());
        if s.mode == "viewer" {
            s.reads += 1;
        }
        self.current(&s)
    }

    async fn goto(&self, _url: &str) -> Result<(), AdapterError> {
        Err(AdapterError::parse_error("geo_streetview waits for DOMContentLoaded"))
    }

    async fn goto_until(&self, url: &str, wait_until: WaitUntil) -> Result<(), AdapterError> {
        let mut s = self.state.lock().unwrap();
        let wait = match wait_until {
            WaitUntil::Load => "load",
            WaitUntil::DomContentLoaded => "domcontentloaded",
        };
        s.trace.push(format!("goto {wait} {url}"));
        s.gotos += 1;
        if self.sc.cancel_at == Some(s.gotos) {
            self.cancel.get().unwrap().set();
        }
        if self.sc.fail_at == Some(s.gotos) {
            return Err(AdapterError::source_unavailable(format!("net::ERR_CONNECTION_RESET at {url}")));
        }
        s.requested = url.to_owned();
        (s.reads, s.shots, s.text_calls) = (0, 0, 0);
        let query: Vec<(&str, &str)> =
            url.split_once('?').unwrap().1.split('&').map(|pair| pair.split_once('=').unwrap()).collect();
        let get = |k: &str| query.iter().rev().find(|(key, _)| *key == k).map(|(_, v)| *v);
        let (lat, lon) = get("viewpoint").unwrap().split_once(',').unwrap();
        let (lat, lon): (f64, f64) = (lat.parse().unwrap(), lon.parse().unwrap());
        let pinned = get("pano").and_then(|id| self.panos.iter().find(|p| p.id == id).cloned());
        s.pano = pinned.or_else(|| self.nearest(lat, lon));
        let heading = get("heading").unwrap();
        match s.pano.clone() {
            None if self.sc.no_pano_style == "map" => {
                s.settled = format!("https://www.google.com/maps/@{lat:.7},{lon:.7},17z?entry=ttu");
            }
            None => {
                s.settled = format!(
                    "https://www.google.com/maps/@{lat:.7},{lon:.7},0a,90y,{heading}h,90t/data=!3m3!1e1!3m1!6shttps:%2F%2Fx?hl=en"
                );
            }
            Some(p) => {
                let tilt = format!("{:.2}", get("pitch").unwrap().parse::<f64>().unwrap() + 90.0);
                let made_by = if p.contributed { 10 } else { 0 };
                let tail = format!(
                    "{}y,{heading}h,{tilt}t/data=!3m6!1e1!3m4!1s{}!2e{made_by}!7i13312!8i6656?hl=en",
                    get("fov").unwrap(),
                    p.url_id
                );
                s.settled = format!("https://www.google.com/maps/@{:.7},{:.7},3a,{tail}", p.lat, p.lon);
                s.refined =
                    format!("https://www.google.com/maps/@{:.7},{:.7},3a,{tail}", p.lat + 1e-6, p.lon);
            }
        }
        s.mode = if self.sc.consent_at == Some(s.gotos) && !s.consent_done {
            "consent"
        } else if self.sc.challenge_at.is_some_and(|at| s.gotos >= at) && !s.solved {
            "challenge"
        } else {
            "viewer"
        };
        Ok(())
    }

    async fn is_visible(&self, selector: &str) -> Result<bool, AdapterError> {
        let mut s = self.state.lock().unwrap();
        s.trace.push(format!("visible {selector}"));
        Ok(match s.mode {
            "consent" => CONSENT.contains(&selector),
            "challenge" => CHALLENGE.contains(&selector),
            _ if self.settled_view(&s) && selector == PICTURE => true,
            _ if self.settled_view(&s) && selector == LOADED => !self.sc.never_loaded,
            _ => false,
        })
    }

    async fn click(&self, selector: &str) -> Result<(), AdapterError> {
        let mut s = self.state.lock().unwrap();
        s.trace.push(format!("click {selector}"));
        if s.mode == "consent" && CONSENT.contains(&selector) {
            s.consent_done = true;
            s.mode = "viewer";
            return Ok(());
        }
        Err(AdapterError::timeout(format!("nothing to click: {selector}")))
    }

    async fn screenshot_png(&self) -> Result<Vec<u8>, AdapterError> {
        Err(AdapterError::parse_error("geo_streetview takes JPEG screenshots"))
    }

    async fn content(&self) -> Result<String, AdapterError> {
        Err(AdapterError::parse_error("geo_streetview does not read the HTML"))
    }

    async fn all_inner_texts(&self, selector: &str) -> Result<Vec<String>, AdapterError> {
        let mut s = self.state.lock().unwrap();
        s.trace.push(format!("texts {selector}"));
        s.text_calls += 1;
        if !self.settled_view(&s) {
            return Ok(Vec::new());
        }
        let date = s.pano.as_ref().unwrap().date.clone();
        let style = self.sc.date_style.as_str();
        if style == "late" && s.text_calls <= 4 {
            return Ok(Vec::new());
        }
        let footer = selector == "[role=\"contentinfo\"]";
        let title = selector == "[role=\"navigation\"]";
        Ok(match style {
            "footer" | "late" if footer => {
                vec![format!("Image capture: {date} \u{a9} 2026 Google Global Terms")]
            }
            "footer" | "late" | "title" if title => vec![format!("Seine\nGoogle Street View\n{date}")],
            "title" if footer => vec!["\u{a9} 2026 Google".to_owned(), "Report a problem".to_owned()],
            _ => Vec::new(),
        })
    }

    async fn inner_text(&self, selector: &str) -> Result<String, AdapterError> {
        let mut s = self.state.lock().unwrap();
        s.trace.push(format!("text {selector}"));
        if !self.settled_view(&s) {
            return Ok(String::new());
        }
        let date = &s.pano.as_ref().unwrap().date;
        Ok(match self.sc.date_style.as_str() {
            "body" => format!("Paris\nCaptured on {date}\nmore"),
            "plain" => format!("Paris\n{date}"),
            _ => "Paris".to_owned(),
        })
    }

    async fn evaluate_with(&self, script: &str, arg: Value) -> Result<Value, AdapterError> {
        let mut s = self.state.lock().unwrap();
        let arg = dumps(&loads_str(&arg.to_string()).unwrap(), &DumpOptions::default());
        s.trace.push(format!("evaluate {} {arg}", &sha256_hex(script)[..16]));
        Ok(Value::Bool(true))
    }

    async fn screenshot_jpeg(&self, quality: u8) -> Result<Vec<u8>, AdapterError> {
        let mut s = self.state.lock().unwrap();
        s.trace.push(format!("screenshot jpeg {quality}"));
        s.shots += 1;
        let n = self.sc.settle_shots.map_or(s.shots, |cap| s.shots.min(cap));
        Ok(format!("jpeg:{quality}:{}:{n}", self.current(&s)).into_bytes())
    }
}
