//! Number plates (INV-012, UI-015, ADR-0073): the lookup services and their keys for Settings, and the
//! plates a case's investigations read, for the screens that suggest a lookup or a key.
//!
//! - `GET /plate-services`, `PUT` and `DELETE /plate-services/{service_id}/key`
//! - `GET /cases/{case_id}/plates`
//!
//! Nothing is looked up here: a lookup is a job of the adapter `inv_plate`, which the operator starts.
//! It lives here and not in a domain crate because it needs the clues, the key store and the adapter's
//! runs, which are in crates that don't know each other (docs/02 §5.1).

use std::collections::BTreeMap;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use heimdall_ai::keys::{self, KeyError};
use heimdall_core::plates::{self, COUNTRIES_WITH_STATES, PlateService, SERVICES, SeenPlate, country_code};
use heimdall_core::vault::Vault;
use heimdall_graph::routes::output;
use heimdall_http::{FieldError, PathParams, Problem, RawBody};
use heimdall_jobs::plate_keys::ADAPTER;
use heimdall_store::audit::{self, AuditError, Entry};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use time::format_description::well_known::Rfc3339;

use crate::state::AppState;

const UNREADABLE_KEY: &str = "the key entered here can't be decrypted: HEIMDALL_SECRETS_KEY is missing or \
                              changed, or the stored value is damaged; enter it again";
/// A RegCheck key is a username, so a key can be short.
const KEY_LENGTH: std::ops::RangeInclusive<usize> = 3..=500;

/// The routes, without `/api`; the caller puts them behind the operator check.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/plate-services", get(list_plate_services))
        .route("/plate-services/{service_id}/key", put(set_plate_key).delete(clear_plate_key))
        .route("/cases/{case_id}/plates", get(list_case_plates))
}

/// These routes' part of the API's OpenAPI document.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/plates.json")).unwrap_or(Value::Null)
}

enum Fail {
    Problem(Problem),
    /// Logged, and answered without its text.
    Internal(String),
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Self::Internal(e.to_string())
    }
}

impl From<AuditError> for Fail {
    fn from(e: AuditError) -> Self {
        Self::Internal(e.to_string())
    }
}

impl From<KeyError> for Fail {
    fn from(e: KeyError) -> Self {
        Self::Internal(e.to_string())
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Internal(error) => {
                tracing::error!(module = "api.plates", error, "plates.route_failed");
                Problem::new(500, "internal error").into_response()
            }
        }
    }
}

// ---------- the services and their keys ----------

/// A service as Settings shows it. Of a key entered there only the last characters are given out.
async fn service_json(
    state: &AppState,
    conn: &mut PgConnection,
    service: &PlateService,
) -> Result<Value, Fail> {
    let stored = match service.key {
        Some(_) => keys::info(conn, state.settings.secrets_key.as_ref(), &service.secret_name()).await?,
        None => None,
    };
    let from_environment = service.key.is_some_and(|field| {
        let config = state.registry.get(ADAPTER).map(|reg| &reg.config);
        config.and_then(|c| c.get(field)).and_then(Value::as_str).is_some_and(|key| !key.trim().is_empty())
    });
    let source = match (&stored, from_environment) {
        (Some(_), _) => Some("settings"),
        (None, true) => Some("environment"),
        (None, false) => None,
    };
    let updated_at = stored.as_ref().and_then(|s| s.updated_at).and_then(|at| at.format(&Rfc3339).ok());
    Ok(json!({
        "id": service.id,
        "title": service.title,
        "official": service.official,
        "countries": service.countries,
        "returns": service.returns,
        "terms": service.terms,
        "url": service.url,
        "needs_key": service.key.is_some(),
        // A stored key that can't be read never falls back to the environment's.
        "ready": service.key.is_none() || stored.as_ref().map_or(from_environment, |s| s.readable),
        "key_source": source,
        "key_hint": stored.as_ref().map(|s| s.hint.as_str()).filter(|h| !h.is_empty()),
        "key_updated_at": updated_at,
        "key_problem": stored.as_ref().filter(|s| !s.readable).map(|_| UNREADABLE_KEY),
        "key_env": service.env_name(),
    }))
}

async fn services_json(state: &AppState, conn: &mut PgConnection) -> Result<Value, Fail> {
    let mut services = Vec::with_capacity(SERVICES.len());
    for service in &SERVICES {
        services.push(service_json(state, conn, service).await?);
    }
    Ok(json!({
        "key_storage_ready": Vault::new(state.settings.secrets_key.as_ref()).is_ok(),
        "countries_with_states": COUNTRIES_WITH_STATES,
        "services": services,
    }))
}

/// Every service, with whether its key is set. Nothing is contacted.
async fn list_plate_services(State(state): State<AppState>) -> Result<Response, Fail> {
    let mut conn = state.db.acquire().await?;
    Ok(output::json(StatusCode::OK, &services_json(&state, &mut conn).await?))
}

fn keyed_service(path: &PathParams) -> Result<&'static PlateService, Problem> {
    let service = plates::service(path.get("service_id").unwrap_or_default())
        .ok_or_else(|| Problem::new(404, "there is no such number plate service"))?;
    if service.key.is_none() {
        return Err(Problem::new(409, format!("{} needs no key", service.title)));
    }
    Ok(service)
}

/// The key of `{"key": "..."}`. A refusal never repeats it.
fn read_key(raw: &RawBody) -> Result<String, Problem> {
    let refused = |loc: &[&str], msg: &str| {
        Problem::invalid(vec![FieldError::new(loc.iter().copied(), msg.to_owned())])
    };
    let RawBody::Json(Value::Object(object)) = raw else {
        return Err(refused(&["body"], heimdall_http::body::NOT_AN_OBJECT));
    };
    let key = match object.get("key") {
        None => return Err(refused(&["body", "key"], heimdall_http::params::FIELD_REQUIRED)),
        Some(Value::String(key)) => key.trim(),
        Some(_) => return Err(refused(&["body", "key"], "Input should be a valid string")),
    };
    // It goes into a request header, so only what a header can hold.
    if !KEY_LENGTH.contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(refused(&["body", "key"], "That doesn't look like a key"));
    }
    Ok(key.to_owned())
}

/// Stores a service's key, encrypted (ADR-0028); the next lookup uses it. 409 without
/// `HEIMDALL_SECRETS_KEY`.
async fn set_plate_key(
    State(state): State<AppState>,
    path: PathParams,
    raw: RawBody,
) -> Result<Response, Fail> {
    let service = keyed_service(&path)?;
    let key = read_key(&raw)?;
    let vault =
        Vault::new(state.settings.secrets_key.as_ref()).map_err(|e| Problem::new(409, e.to_string()))?;
    let name = service.secret_name();
    let mut tx = state.db.begin().await?;
    keys::put(&mut tx, &vault, &name, &key).await?;
    audit::append(&mut tx, Entry::new("operator", "settings.secret_set").subject("secret", &name)).await?;
    let answer = services_json(&state, &mut tx).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &answer))
}

/// Removes the key entered in Settings; the environment's, if any, applies again.
async fn clear_plate_key(State(state): State<AppState>, path: PathParams) -> Result<Response, Fail> {
    let service = keyed_service(&path)?;
    let name = service.secret_name();
    let mut tx = state.db.begin().await?;
    if keys::clear(&mut tx, &name).await? {
        audit::append(&mut tx, Entry::new("operator", "settings.secret_clear").subject("secret", &name))
            .await?;
    }
    let answer = services_json(&state, &mut tx).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &answer))
}

// ---------- the plates of a case ----------

/// What a case's clues say about one plate.
#[derive(Default)]
struct Found {
    countries: Vec<String>,
    investigations: Vec<String>,
}

/// The plates the case's investigations read, the newest first, from the clues nobody rejected. For each
/// the countries it can be from, and the lookups already made or running.
async fn list_case_plates(State(state): State<AppState>, path: PathParams) -> Result<Response, Fail> {
    let case_id = path.get("case_id").unwrap_or_default();
    let mut conn = state.db.acquire().await?;
    sqlx::query_scalar!(r#"SELECT id FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| Problem::new(404, "case not found"))?;

    let clues = sqlx::query!(
        "SELECT c.investigation_id, c.value, c.summary, c.constraints
         FROM geoint.clue c JOIN geoint.investigation i ON i.id = c.investigation_id
         WHERE i.case_id = $1 AND c.type = 'licence_plate' AND c.status <> 'rejected'
         ORDER BY c.created_at DESC, c.id DESC",
        case_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let empty = Map::new();
    let mut order: Vec<String> = Vec::new();
    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    for clue in &clues {
        let value = clue.value.as_object().unwrap_or(&empty);
        let constraints = clue.constraints.as_array().map(Vec::as_slice).unwrap_or_default();
        let Some(SeenPlate { plate, countries }) = plates::read_clue(value, &clue.summary, constraints)
        else {
            continue;
        };
        if !found.contains_key(&plate) {
            order.push(plate.clone());
        }
        let entry = found.entry(plate).or_default();
        for country in countries {
            if !entry.countries.contains(&country) {
                entry.countries.push(country);
            }
        }
        if !entry.investigations.contains(&clue.investigation_id) {
            entry.investigations.push(clue.investigation_id.clone());
        }
    }

    let lookups = lookups(&mut conn, case_id).await?;
    let out: Vec<Value> = order
        .into_iter()
        .filter_map(|plate| {
            let entry = found.get(&plate)?;
            let made: Vec<&Value> =
                lookups.iter().filter(|(looked_up, _)| *looked_up == plate).map(|(_, l)| l).collect();
            Some(json!({
                "complete": !plate.contains('?'),
                "plate": plate,
                "countries": entry.countries,
                "investigation_ids": entry.investigations,
                "lookups": made,
            }))
        })
        .collect();
    Ok(output::json(StatusCode::OK, &Value::Array(out)))
}

/// The case's `inv_plate` runs that ended well or still go on, by plate, the newest first.
async fn lookups(conn: &mut PgConnection, case_id: &str) -> Result<Vec<(String, Value)>, sqlx::Error> {
    let runs = sqlx::query!(
        "SELECT r.job_id, r.status, r.input FROM jobs.adapter_run r JOIN jobs.job j ON j.id = r.job_id
         WHERE j.case_id = $1 AND r.adapter = $2 AND r.status NOT IN ('failed', 'cancelled')
         ORDER BY j.created_at DESC, r.id DESC",
        case_id,
        ADAPTER
    )
    .fetch_all(conn)
    .await?;
    let read = |input: &Value| {
        let text = |key: &str| input.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        // A pivot's input holds both in one text, `gb:AB12CDE` or `us-ca:7ABC123`.
        let plate = text("plate");
        let (prefix, number) = plate.split_once(':').unwrap_or(("", &plate));
        let named = prefix.split('-').next().unwrap_or_default();
        let country = country_code(named).or_else(|| country_code(&text("country")));
        Some((plates::normalize(number)?, country))
    };
    let lookups = runs.into_iter().filter_map(|run| {
        let (plate, country) = read(&run.input)?;
        Some((plate, json!({"job_id": run.job_id, "status": run.status, "country": country})))
    });
    Ok(lookups.collect())
}
