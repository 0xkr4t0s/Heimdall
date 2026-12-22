//! What else was at a place in a window of time (GEO-030, `heimdall-nearby`).

use async_trait::async_trait;
use heimdall_core::timeutil::utcnow;
use heimdall_http::FieldError;
use heimdall_nearby::question::Raw;
use heimdall_nearby::{Question, held};
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::{Found, ReadTool, ToolError, checked, explained, typed, wrong};

pub struct Nearby;

/// What the route takes. It passes over a field it doesn't know, and a misspelt radius would then answer
/// another question.
const FIELDS: [&str; 6] = ["point", "radius_m", "area", "from", "to", "together"];

/// What only opens a hit on a screen, and nothing can be cited by.
const INTERNAL: [&str; 4] = ["id", "job_id", "run_id", "result_id"];

fn question(raw: Raw) -> Result<Question, Vec<FieldError>> {
    let faults = |faults: Vec<_>| faults.into_iter().map(heimdall_nearby::question::Fault::in_body).collect();
    Question::read(raw, utcnow()).map_err(faults)
}

#[async_trait]
impl ReadTool for Nearby {
    fn name(&self) -> &'static str {
        "nearby"
    }

    fn description(&self) -> &'static str {
        "What Heimdall holds about a place in a window of time: aircraft and ships that passed, pictures and videos made there, and the fires, news events, ship activity and satellite scenes that earlier searches found; and which ships or aircraft stayed near each other (meetings). It asks no outside source. Take coordinates from another result, never from memory. Each hit says how far it was, how exact its place and time are, and whether it was there (inside) or only may have been (maybe). Look at the state of each source before you say that nothing was there: only `empty` means that it was looked at and has nothing. A hit with no id or file of its own is cited by the search."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "point": {
                    "type": "object",
                    "properties": {"lat": {"type": "number"}, "lon": {"type": "number"}},
                    "required": ["lat", "lon"],
                    "additionalProperties": false,
                },
                "radius_m": {"type": "number", "description": "From 1 to 100000; 5000 without it."},
                "from": {"type": "string", "description": "With its zone, such as 2026-12-20T08:00:00Z."},
                "to": {"type": "string", "description": "At most 28 days after from."},
                "together": {
                    "type": "object",
                    "description": "What counts as a meeting; within 500 m for 10 minutes without it.",
                    "properties": {
                        "within_m": {"type": "number", "description": "From 50 to 5000."},
                        "minutes": {"type": "integer", "description": "From 5 to 1440."},
                    },
                    "required": ["within_m", "minutes"],
                    "additionalProperties": false,
                },
            },
            "required": ["point", "from", "to"],
            "additionalProperties": false,
        })
    }

    /// Takes all that `POST /nearby` does, an area as well, which the operator can put in.
    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        let unknown = input.as_object().and_then(|i| i.keys().find(|k| !FIELDS.contains(&k.as_str())));
        if let Some(field) = unknown {
            return Err(wrong(format!("{field}: there is no such field")));
        }
        question(typed(input)?)?;
        Ok(input.clone())
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        let asked = question(checked(input)?).map_err(|e| ToolError::Refused(explained(&e)))?;
        let answer =
            held(conn, &asked, Some(scope), utcnow()).await.map_err(|e| ToolError::Broken(e.to_string()))?;
        let mut result = serde_json::to_value(answer).map_err(|e| ToolError::Broken(e.to_string()))?;
        for hit in result["hits"].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
            hit.retain(|field, value| !INTERNAL.contains(&field.as_str()) && !value.is_null());
        }
        if let Some(result) = result.as_object_mut() {
            result.remove("job");
        }
        // What was too vague and who met whom comes from cases that it doesn't name.
        Ok(Found { result, of_all: true, outside: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai015_a_place_and_a_window_are_checked_as_the_route_does() {
        let asked = |extra: Value| {
            let mut input = json!({"point": {"lat": 56, "lon": 12.6}, "from": "2026-12-20T08:00:00Z",
                                   "to": "2026-12-20T10:00:00Z"});
            input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            Nearby.check(&input).map_err(|e| explained(&e))
        };
        assert!(asked(json!({"radius_m": 2000})).is_ok());
        let ring = json!([[12, 55], [13, 55], [13, 56], [12, 55]]);
        assert!(asked(json!({"point": null, "area": {"type": "Polygon", "coordinates": [ring]}})).is_ok());
        assert!(asked(json!({"radius": 2000})).unwrap_err().starts_with("radius: "));
        assert!(asked(json!({"to": "2026-12-20T07:00:00Z"})).unwrap_err().starts_with("to: "));
        assert!(asked(json!({"point": null})).is_err());
    }
}
