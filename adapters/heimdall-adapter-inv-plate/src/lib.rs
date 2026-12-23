//! `inv_plate` (INV-012, card W2.17): the vehicle a number plate belongs to.
//!
//! Which services know a country's plates is [`heimdall_core::plates::SERVICES`]. They are asked in its
//! order: the country's own register, then the ones that cover many countries and charge for a lookup,
//! until one has the vehicle. One without a key is not asked, and one that fails doesn't take the others'
//! answers with it. The first result, [`PlateLookup`], says what each did, so a silent service is never
//! read as "no such vehicle".
//!
//! The answers are about vehicles, not people. The services that only state vehicle data are captured as
//! they answer. The others can add more, such as the keeper's name or postcode: of theirs only the named
//! vehicle fields are kept (`services::*_kept`), and that is what is captured.
//!
//! CarJam and CarsXE take their key in the address, so the address of their evidence is written without
//! it, and a key a service repeats in a message is taken out.

pub mod input;
pub mod record;
pub mod services;

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, OsmResponse, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, EmitOptions, RunContext, RunSummary, cancelled,
    emit_result, is_cancelled,
};
use heimdall_core::evidence::EvidenceRef;
use heimdall_core::plates::{PlateService, services_for};
use heimdall_ftm::Props;
use serde_json::{Value, json};

pub use input::PlateInput;
pub use record::{PlateLookup, ServiceState, VehicleRecord};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// The list in the config of services whose key was entered in Settings but can't be read there. The job
/// runner sets it.
pub const UNREADABLE_KEYS: &str = "unreadable_keys";
/// How often CarJam is asked again while it fetches a record.
const CARJAM_TRIES: usize = 6;
/// The longest message of a service that is passed on.
const MESSAGE_CHARS: usize = 200;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("inv_plate's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> InvPlate {
    InvPlate
}

#[derive(Debug, Clone, Copy, Default)]
pub struct InvPlate;

fn config_str<'a>(ctx: &'a dyn RunContext, key: &str) -> Option<&'a str> {
    ctx.config().get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// A whole number of `[config]`; an environment override is text.
fn config_count(ctx: &dyn RunContext, key: &str) -> Result<u64, AdapterError> {
    match ctx.config().get(key) {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| AdapterError::not_configured(format!("inv_plate: {key} must be a whole number")))
}

/// What came of asking one service.
enum Answer {
    Vehicle(Box<VehicleRecord>, EvidenceRef),
    /// It has no such plate; with what it said, when that tells more.
    Nothing(Option<String>),
}

/// Everything but RFC 3986's unreserved characters escaped, so any plate is one path segment.
fn path_segment(text: &str) -> String {
    let escape = |byte: u8| {
        let plain = byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
        if plain { char::from(byte).to_string() } else { format!("%{byte:02X}") }
    };
    text.bytes().map(escape).collect()
}

fn pairs<const N: usize>(items: [(&str, &str); N]) -> Vec<(String, String)> {
    items.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

/// One service, asked about the run's plate.
struct Asking<'a> {
    ctx: &'a dyn RunContext,
    input: &'a PlateInput,
    service: &'static PlateService,
    key: &'a str,
    captured: i64,
}

impl Asking<'_> {
    fn endpoint(&self) -> Result<&str, AdapterError> {
        let field = format!("{}_endpoint", self.service.id);
        let endpoint = config_str(self.ctx, &field).map(|e| e.trim_end_matches('/'));
        endpoint.ok_or_else(|| AdapterError::not_configured(format!("inv_plate: {field} is empty")))
    }

    fn request(&self, method: Method, url: String) -> Result<OsmRequest, AdapterError> {
        let mut req = OsmRequest::new(method, url, self.service.title);
        req.headers = pairs([("Accept", "application/json")]);
        req.max_bytes = usize::try_from(config_count(self.ctx, "max_bytes")?).unwrap_or(usize::MAX);
        // They say in the body why they refuse.
        req.keep_refusals = true;
        Ok(req)
    }

    async fn send(&self, req: &OsmRequest) -> Result<OsmResponse, AdapterError> {
        if self.ctx.cancelled().is_set() {
            return Err(cancelled());
        }
        request(self.ctx, req).await
    }

    /// What a service said, short, on one line and without the key.
    fn said(&self, text: &str) -> String {
        let text = if self.key.is_empty() { text.to_owned() } else { text.replace(self.key, "…") };
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        line.chars().filter(|c| !c.is_control()).take(MESSAGE_CHARS).collect()
    }

    /// The message of a refusal: that field of a JSON answer the services use for it.
    fn message(&self, body: &[u8]) -> Option<String> {
        let value: Value = serde_json::from_slice(body).ok()?;
        let fields = ["/message", "/detail", "/errors/0/detail", "/error/message", "/error", "/title"];
        let text = fields.iter().find_map(|f| value.pointer(f).and_then(Value::as_str))?;
        Some(self.said(text)).filter(|t| !t.is_empty())
    }

    fn key_refused(&self, why: Option<String>) -> AdapterError {
        let why = why.map(|w| format!(": {w}")).unwrap_or_default();
        AdapterError::not_configured(format!("{} refused the key{why}", self.service.title))
    }

    /// The error an answer that isn't the vehicle means.
    fn refusal(&self, answer: &OsmResponse) -> AdapterError {
        let title = self.service.title;
        let why = self.message(&answer.body);
        match answer.status {
            401 | 403 if self.service.key.is_some() => self.key_refused(why),
            403 => AdapterError::blocked(format!("{title}: HTTP 403")),
            status => {
                let why = why.map(|w| format!(" ({w})")).unwrap_or_default();
                let text = format!("{title}: HTTP {status}{why}");
                if status >= 500 {
                    AdapterError::source_unavailable(text)
                } else {
                    AdapterError::parse_error(text)
                }
            }
        }
    }

    fn read(&self, body: &[u8]) -> Result<Value, AdapterError> {
        serde_json::from_slice(body)
            .map_err(|e| AdapterError::parse_error(format!("{} answer: {e}", self.service.title)))
    }

    /// Captures an answer that only has vehicle data, as it came, and reads it.
    async fn keep(&mut self, answer: OsmResponse) -> Result<(Value, EvidenceRef), AdapterError> {
        let value = self.read(&answer.body);
        let kept = self.capture(answer.body, answer.url, "json").await?;
        Ok((value?, kept))
    }

    /// Captures what is kept of an answer that can have more than vehicle data.
    async fn keep_part(&mut self, part: &Value, url: String) -> Result<EvidenceRef, AdapterError> {
        let text = serde_json::to_vec_pretty(part)
            .map_err(|e| AdapterError::parse_error(format!("{}: {e}", self.service.title)))?;
        self.capture(text, url, "vehicle-fields.json").await
    }

    async fn capture(&mut self, body: Vec<u8>, url: String, end: &str) -> Result<EvidenceRef, AdapterError> {
        let options = CaptureOptions {
            mime: Some("application/json".to_owned()),
            source_url: Some(url),
            original_name: Some(format!("{}-{}.{end}", self.service.id, self.input.plate)),
            ..CaptureOptions::default()
        };
        let kept = self.ctx.capture(body.into(), options).await?;
        self.captured += 1;
        Ok(kept)
    }

    fn vehicle(&self, record: VehicleRecord, evidence: EvidenceRef) -> Answer {
        let record = VehicleRecord {
            service: self.service.id,
            title: self.service.title,
            plate: self.input.plate.clone(),
            country: self.input.country.clone(),
            state: self.input.state.clone(),
            evidence_sha256: Some(evidence.sha256.to_string()),
            ..record
        };
        Answer::Vehicle(Box::new(record), evidence)
    }

    async fn ask(&mut self) -> Result<Answer, AdapterError> {
        match self.service.id {
            "rdw" => self.rdw().await,
            "gov_il" => self.gov_il().await,
            "dvla" => self.dvla().await,
            "vegvesen" => self.vegvesen().await,
            "carjam" => self.carjam().await,
            "carsxe" => self.carsxe().await,
            "regcheck" => self.regcheck().await,
            _ => self.by_path().await,
        }
    }

    async fn rdw(&mut self) -> Result<Answer, AdapterError> {
        let mut answers = Vec::new();
        for table in ["m9d7-ebf2", "8ys7-d773"] {
            let mut req = self.request(Method::GET, format!("{}/{table}.json", self.endpoint()?))?;
            req.params = pairs([("kenteken", &self.input.plate)]);
            let answer = self.send(&req).await?;
            if answer.status != 200 {
                return Err(self.refusal(&answer));
            }
            if answers.is_empty() && self.read(&answer.body)?.get(0).is_none() {
                return Ok(Answer::Nothing(None));
            }
            answers.push(self.keep(answer).await?);
        }
        let record = services::rdw(&answers[0].0, &answers[1].0);
        Ok(record.map_or(Answer::Nothing(None), |r| self.vehicle(r, answers.swap_remove(0).1)))
    }

    async fn gov_il(&mut self) -> Result<Answer, AdapterError> {
        // The register's plates are numbers, so letters can't be one of them.
        let Ok(number) = self.input.plate.parse::<u64>() else {
            return Ok(Answer::Nothing(Some("Israeli plates have only digits".to_owned())));
        };
        let mut req = self.request(Method::GET, self.endpoint()?.to_owned())?;
        let filter = json!({"mispar_rechev": number}).to_string();
        req.params = pairs([
            ("resource_id", "053cea08-09bc-40ec-8f7a-156f0677aff3"),
            ("filters", &filter),
            ("limit", "1"),
        ]);
        let answer = self.send(&req).await?;
        if answer.status != 200 {
            return Err(self.refusal(&answer));
        }
        let read = self.read(&answer.body)?;
        if read.pointer("/result/records").and_then(Value::as_array).is_none() {
            return Err(AdapterError::parse_error(format!("{}: no list of records", self.service.title)));
        }
        let Some(record) = services::gov_il(&read) else {
            let covers = "it lists private and light commercial vehicles in use";
            return Ok(Answer::Nothing(Some(covers.to_owned())));
        };
        let (_, evidence) = self.keep(answer).await?;
        Ok(self.vehicle(record, evidence))
    }

    async fn dvla(&mut self) -> Result<Answer, AdapterError> {
        let mut req = self.request(Method::POST, self.endpoint()?.to_owned())?;
        req.headers.extend(pairs([("x-api-key", self.key)]));
        req.json = Some(json!({"registrationNumber": self.input.plate}));
        let answer = self.send(&req).await?;
        match answer.status {
            200 => {
                let (read, evidence) = self.keep(answer).await?;
                Ok(self.vehicle(services::dvla(&read), evidence))
            }
            404 => Ok(Answer::Nothing(None)),
            400 => Ok(Answer::Nothing(self.message(&answer.body))),
            _ => Err(self.refusal(&answer)),
        }
    }

    async fn vegvesen(&mut self) -> Result<Answer, AdapterError> {
        let mut req = self.request(Method::GET, self.endpoint()?.to_owned())?;
        req.params = pairs([("kjennemerke", &self.input.plate)]);
        req.headers.extend(pairs([("SVV-Authorization", &format!("Apikey {}", self.key))]));
        let answer = self.send(&req).await?;
        match answer.status {
            200 => {}
            204 | 404 => return Ok(Answer::Nothing(None)),
            400 => return Ok(Answer::Nothing(self.message(&answer.body))),
            _ => return Err(self.refusal(&answer)),
        }
        let Some(record) = services::vegvesen(&self.read(&answer.body)?) else {
            return Ok(Answer::Nothing(None));
        };
        let (_, evidence) = self.keep(answer).await?;
        Ok(self.vehicle(record, evidence))
    }

    /// The Greek register, MotorAPI and baza-gai: the plate ends the path.
    async fn by_path(&mut self) -> Result<Answer, AdapterError> {
        let url = format!("{}/{}", self.endpoint()?, path_segment(&self.input.plate));
        let mut req = self.request(Method::GET, url)?;
        match self.service.id {
            "motorapi" => {
                req.params = pairs([("identifier_type", "registration_number")]);
                req.headers.extend(pairs([("Authorization", &format!("Bearer {}", self.key))]));
            }
            "baza_gai" => req.headers.extend(pairs([("X-Api-Key", self.key)])),
            _ => {}
        }
        let answer = self.send(&req).await?;
        match answer.status {
            200 => {}
            404 => return Ok(Answer::Nothing(None)),
            400 | 422 => return Ok(Answer::Nothing(self.message(&answer.body))),
            _ => return Err(self.refusal(&answer)),
        }
        if self.service.id == "baza_gai" {
            let read = self.read(&answer.body)?;
            // Half a plate gives a region, with no vehicle in it.
            if read.get("digits").is_none() {
                return Ok(Answer::Nothing(None));
            }
            let kept = services::baza_gai_kept(&read);
            let evidence = self.keep_part(&kept, answer.url).await?;
            return Ok(self.vehicle(services::baza_gai(&kept), evidence));
        }
        let (read, evidence) = self.keep(answer).await?;
        let record = if self.service.id == "motorapi" {
            services::motorapi(&read)
        } else {
            services::opencar_gr(&read)
        };
        Ok(self.vehicle(record, evidence))
    }

    /// CarJam answers `null` while it fetches a record it doesn't have yet.
    async fn carjam(&mut self) -> Result<Answer, AdapterError> {
        let endpoint = self.endpoint()?.to_owned();
        let mut req = self.request(Method::GET, endpoint.clone())?;
        // `mvr=0`: no extra charge for a record CarJam would have to buy.
        req.params = pairs([("key", self.key), ("plate", &self.input.plate), ("mvr", "0")]);
        let wait = Duration::from_secs(config_count(self.ctx, "carjam_wait_s")?);
        for _ in 0..CARJAM_TRIES {
            let answer = self.send(&req).await?;
            if answer.status == 404 {
                return Ok(Answer::Nothing(None));
            }
            let read = self.read(&answer.body).map_err(|e| match answer.status {
                200 => e,
                _ => self.refusal(&answer),
            })?;
            if read.is_null() && answer.status == 200 {
                tokio::select! {
                    () = tokio::time::sleep(wait) => continue,
                    () = self.ctx.cancelled().wait() => return Err(cancelled()),
                }
            }
            if read.get("code").is_some() {
                let said = self.message(&answer.body).unwrap_or_default();
                let lower = said.to_lowercase();
                return if lower.contains("key") {
                    Err(self.key_refused(Some(said)))
                } else if lower.contains("not found") || lower.contains("invalid plate") {
                    Ok(Answer::Nothing(None))
                } else {
                    Err(AdapterError::source_unavailable(format!("{}: {said}", self.service.title)))
                };
            }
            if answer.status != 200 {
                return Err(self.refusal(&answer));
            }
            let kept = services::carjam_kept(&read);
            let url = format!("{endpoint}?plate={}", path_segment(&self.input.plate));
            let evidence = self.keep_part(&kept, url).await?;
            return Ok(self.vehicle(services::carjam(&kept), evidence));
        }
        Err(AdapterError::source_unavailable(format!("{} is still fetching the record", self.service.title)))
    }

    async fn carsxe(&mut self) -> Result<Answer, AdapterError> {
        let endpoint = self.endpoint()?.to_owned();
        let mut req = self.request(Method::GET, endpoint.clone())?;
        let mut open = pairs([("plate", &self.input.plate), ("country", &self.input.country)]);
        open.extend(self.input.state.iter().map(|s| ("state".to_owned(), s.clone())));
        req.params = [pairs([("key", self.key)]), open.clone()].concat();
        req.timeout = Duration::from_secs(60);
        let answer = self.send(&req).await?;
        match answer.status {
            200 => {}
            404 => return Ok(Answer::Nothing(None)),
            400 => return Ok(Answer::Nothing(self.message(&answer.body))),
            _ => return Err(self.refusal(&answer)),
        }
        let read = self.read(&answer.body)?;
        if read.get("success") == Some(&Value::Bool(false)) {
            return Ok(Answer::Nothing(self.message(&answer.body)));
        }
        let kept = services::carsxe_kept(&read);
        let query: Vec<String> = open.iter().map(|(k, v)| format!("{k}={}", path_segment(v))).collect();
        let evidence = self.keep_part(&kept, format!("{endpoint}?{}", query.join("&"))).await?;
        Ok(self.vehicle(services::carsxe(&kept), evidence))
    }

    /// RegCheck answers XML with JSON in it, and says what went wrong in a sentence with status 500.
    async fn regcheck(&mut self) -> Result<Answer, AdapterError> {
        let title = self.service.title;
        let country = self.input.country.as_str();
        let operation = services::regcheck_operation(country)
            .ok_or_else(|| AdapterError::invalid_input(format!("{title} has no lookup for {country}")))?;
        let mut req = self.request(Method::POST, format!("{}/{operation}", self.endpoint()?))?;
        let cyrillic = (country == "UA").then(|| services::cyrillic(&self.input.plate));
        let plate = cyrillic.as_deref().unwrap_or(&self.input.plate);
        let mut form = pairs([("RegistrationNumber", plate), ("username", self.key)]);
        // The parameter is written differently for Canada.
        let field = if country == "CA" { "state" } else { "State" };
        form.extend(self.input.state.iter().map(|s| (field.to_owned(), s.clone())));
        req.data = Some(form);
        req.timeout = Duration::from_secs(90); // some countries take over a minute
        let answer = self.send(&req).await?;
        let text = String::from_utf8_lossy(&answer.body);
        if answer.status != 200 {
            let said = self.said(&text);
            let lower = said.to_lowercase();
            return if answer.status != 500 {
                Err(self.refusal(&answer))
            } else if lower.contains("username") || lower.contains("credit") {
                Err(self.key_refused(Some(said)))
            } else if lower.contains("no data")
                || lower.contains("not found")
                || lower.contains("invalid reg")
            {
                Ok(Answer::Nothing(Some(said)))
            } else {
                Err(AdapterError::source_unavailable(format!("{title}: {said}")))
            };
        }
        let read = services::regcheck_json(&text)
            .map_err(|e| AdapterError::parse_error(format!("{title} answer: {e}")))?;
        let Some(read) = read else { return Ok(Answer::Nothing(None)) };
        let kept = services::regcheck_kept(&read);
        let evidence = self.keep_part(&kept, answer.url).await?;
        Ok(self.vehicle(services::regcheck(&kept), evidence))
    }
}

/// Writes the vehicle as a `Vehicle`. The same plate is one entity whichever service had it.
async fn emit_vehicle(
    ctx: &dyn RunContext,
    input: &PlateInput,
    record: &VehicleRecord,
    evidence: &EvidenceRef,
) -> Result<(), AdapterError> {
    let mut props = Props::new();
    props
        .set("name", record.name().map(|name| format!("{name} ({})", record.plate)))
        .set("registrationNumber", [record.plate.clone()])
        .set("country", [record.country.to_lowercase()])
        .set("model", record.name())
        .set("type", record.vehicle_type.clone())
        .set("registrationDate", record.first_registered.clone())
        .set("description", {
            let parts = [&record.colour, &record.body, &record.fuel, &record.year];
            let text = parts.into_iter().flatten().cloned().collect::<Vec<_>>().join(", ");
            Some(text).filter(|t| !t.is_empty())
        })
        .set("notes", record.vin.as_ref().map(|vin| format!("Chassis number (VIN): {vin}")));
    let options = EmitOptions {
        evidence: Some(evidence.clone()),
        skip_invalid: true, // an odd date; the result keeps it
        record: Some(input.record()),
        ..EmitOptions::default()
    };
    ctx.emit_entity("Vehicle", &props, options).await?;
    Ok(())
}

fn describe(
    input: &PlateInput,
    lookup: &PlateLookup,
    records: &[(Box<VehicleRecord>, EvidenceRef)],
) -> String {
    let plate = format!("{} ({})", input.plate, input.country);
    let mut out = match records {
        [] => format!("No vehicle found for {plate}"),
        [(record, _), ..] => {
            let name = record.name().unwrap_or_else(|| "a vehicle".to_owned());
            let more: Vec<&str> =
                [&record.colour, &record.year].into_iter().flatten().map(String::as_str).collect();
            let more = if more.is_empty() { String::new() } else { format!(", {}", more.join(", ")) };
            format!("{plate} is {name}{more} ({})", record.title)
        }
    };
    for state in lookup.services.iter().filter(|s| s.status == "failed" || s.needs_key) {
        if let Some(detail) = &state.detail {
            out += &format!(". {detail}");
        }
    }
    out
}

#[async_trait]
impl Adapter for InvPlate {
    type Input = PlateInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: PlateInput) -> Result<RunSummary, AdapterError> {
        let unreadable = |id: &str| {
            let list = ctx.config().get(UNREADABLE_KEYS).and_then(Value::as_array);
            list.is_some_and(|ids| ids.iter().any(|v| v == id))
        };
        let mut states: Vec<ServiceState> = Vec::new();
        let mut records: Vec<(Box<VehicleRecord>, EvidenceRef)> = Vec::new();
        let mut errors: Vec<AdapterError> = Vec::new();
        let mut captured = 0;
        for service in services_for(&input.country) {
            let mut state = |status, detail: Option<String>, needs_key| {
                states.push(ServiceState {
                    service: service.id,
                    title: service.title,
                    status,
                    detail,
                    needs_key,
                });
            };
            let title = service.title;
            if !records.is_empty() && !input.all_services {
                state("not_asked", Some("Another service had the vehicle".to_owned()), false);
                continue;
            }
            if unreadable(service.id) {
                let why = format!("The key for {title} can't be decrypted; enter it again in Settings");
                errors.push(AdapterError::not_configured(why.clone()));
                state("failed", Some(why), true);
                continue;
            }
            let key = match service.key.map(|field| config_str(ctx, field)) {
                None => "",
                Some(Some(key)) => key,
                Some(None) => {
                    state("not_asked", Some(format!("{title} needs a key: enter it in Settings")), true);
                    continue;
                }
            };
            ctx.progress(10.0, &format!("Asking {title}")).await?;
            let mut asking = Asking { ctx, input: &input, service, key, captured: 0 };
            let answer = asking.ask().await;
            captured += asking.captured;
            match answer {
                Ok(Answer::Vehicle(record, evidence)) => {
                    records.push((record, evidence));
                    state("found", None, false);
                }
                Ok(Answer::Nothing(detail)) => state("nothing", detail, false),
                Err(e) if is_cancelled(&e) => return Err(e),
                Err(e) => {
                    state("failed", Some(e.message.clone()), false);
                    errors.push(e);
                }
            }
        }

        let lookup = PlateLookup {
            plate: input.plate.clone(),
            country: input.country.clone(),
            state: input.state.clone(),
            services: states,
            vehicles: records.len(),
        };
        // With a vehicle in hand, a service that failed is only named. Otherwise the run fails, and before
        // a retry nothing is given out, so that it repeats nothing.
        let mut failure = None;
        if records.is_empty() {
            if let Some(at) = errors.iter().position(AdapterError::retryable) {
                return Err(errors.swap_remove(at));
            }
            failure = errors.into_iter().next();
            if failure.is_none() && lookup.services.iter().all(|s| s.needs_key) {
                let titles: Vec<&str> = lookup.services.iter().map(|s| s.title).collect();
                failure = Some(AdapterError::not_configured(format!(
                    "Plates of {} need a key: enter one in Settings for {}",
                    input.country,
                    titles.join(" or ")
                )));
            }
        }
        emit_result(ctx, &lookup).await?;
        if let Some(error) = failure {
            return Err(error);
        }
        for (record, evidence) in &records {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            emit_result(ctx, &**record).await?;
            emit_vehicle(ctx, &input, record, evidence).await?;
        }
        Ok(RunSummary {
            message: describe(&input, &lookup, &records),
            results: i64::try_from(records.len()).unwrap_or(i64::MAX),
            evidence: captured,
            tool_version: None,
        })
    }
}
