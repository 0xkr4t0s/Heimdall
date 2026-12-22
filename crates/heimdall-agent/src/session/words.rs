//! What a session says to the model besides the adapter's prompt: the tools that run as jobs, their
//! results, and the operator's words (AI-012).

use std::collections::BTreeMap;

use heimdall_adapter_sdk::{SessionAnswer, SessionTool, picture_label};
use heimdall_ai::schema::transform_schema;
use heimdall_geoint_types::{ToolApproval, ToolOffer, ToolResult, ToolStatus};
use serde_json::{Map, Value, json};

use crate::rules::cut;
use crate::session::looking::Name;
use crate::session::reader::{self, Contents};

/// Pictures of one result shown to the model at once; it can look at the others.
pub const PICTURES_PER_RESULT: usize = 4;
/// The most of one note of the operator.
const NOTE_CHARS: usize = 4000;
/// The field a tool that runs as a job gets on top of its own, for the trail.
pub const REASON: &str = "reason";

pub const GO_ON: &str = "The operator read your conclusion and asks you to go on.";
pub const SAY_SOMETHING: &str =
    "You ended your turn without saying anything. Go on, or write your conclusion.";

/// A tool on offer as the model sees it, or `None` when its input schema can't be given to a model.
/// `leaves`: whether its input goes out of the machine. `planned`: it runs only as a step of an approved
/// plan (AI-009).
pub fn job_tool(offer: &ToolOffer, leaves: bool, planned: bool) -> Option<SessionTool> {
    let mut schema = offer.input_schema.clone();
    if !schema.get("properties").is_some_and(Value::is_object) {
        schema.insert("properties".into(), json!({}));
    }
    let own = schema.get("properties").and_then(|p| p.get(REASON)).is_some();
    if !own {
        if let Some(Value::Object(properties)) = schema.get_mut("properties") {
            let about = "Why you call it, in a sentence for the operator.";
            properties.insert(REASON.into(), json!({"type": "string", "description": about}));
        }
        match schema.get_mut("required") {
            Some(Value::Array(required)) => required.push(json!(REASON)),
            _ => {
                schema.insert("required".into(), json!([REASON]));
            }
        }
    }
    let schema = Value::Object(schema);
    transform_schema(&schema).ok()?;
    let mut description =
        format!("{}. Runs as a job; you get its result when every call of your turn has ended.", offer.title);
    if planned {
        description.push_str(" It runs only as a step of the plan the operator approved.");
    }
    if offer.approval != ToolApproval::Auto && !planned {
        description.push_str(
            " It leaves traces outside this machine, so its first call waits for the operator's approval.",
        );
    }
    if leaves && planned {
        description.push_str(
            " Its input goes out, so a call with a name, address, number or note on record in the case waits \
             for the operator, unless it was a target of the plan.",
        );
    } else if leaves {
        description.push_str(
            " Its input goes out, so a call with a name, address, number or note on record in the case waits \
             for the operator.",
        );
    }
    Some(SessionTool { name: offer.tool.clone(), description, input_schema: schema })
}

/// A call's input as the job takes it, and the reason the model gave. `own` is the tool's schema.
pub fn job_input(input: &Value, own: &Map<String, Value>) -> (Map<String, Value>, String) {
    let mut input = input.as_object().cloned().unwrap_or_default();
    if own.get("properties").and_then(|p| p.get(REASON)).is_some() {
        return (input, String::new());
    }
    let reason = input.remove(REASON);
    (input, reason.as_ref().and_then(Value::as_str).unwrap_or_default().to_owned())
}

/// The picture labels in a value, wherever a string is one.
pub fn labels(value: &Value, found: &mut BTreeMap<String, Name>) {
    match value {
        Value::String(text) if text.trim().starts_with("P-") => {
            if let Some(name) = Name::parse(text) {
                found.insert(text.clone(), name);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| labels(v, found)),
        Value::Object(fields) => fields.values().for_each(|v| labels(v, found)),
        _ => {}
    }
}

/// Puts the hashes in the labels' place.
pub fn put_hashes(value: &mut Value, hashes: &BTreeMap<String, String>) {
    match value {
        Value::String(text) => {
            if let Some(sha256) = hashes.get(text.as_str()) {
                text.clone_from(sha256);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| put_hashes(v, hashes)),
        Value::Object(fields) => fields.values_mut().for_each(|v| put_hashes(v, hashes)),
        _ => {}
    }
}

/// A finished job as the answer to the model's call. **Everything a tool brings from outside reaches the
/// model through this function and no other**, and each such text goes through `outside`, which gets the
/// field or file it is from and says what stands in its place (AI-013, [`reader`]). `contents` are the
/// texts of the captured files.
pub fn job_answer(
    result: &ToolResult,
    contents: &Contents,
    outside: &mut dyn FnMut(&str, &str) -> Value,
) -> SessionAnswer {
    let mut out = Map::new();
    out.insert("status".into(), json!(result.status));
    if !result.detail.is_empty() {
        out.insert("detail".into(), outside("error", &result.detail));
    }
    if let Some(class) = result.error_class.as_deref().filter(|c| !c.is_empty()) {
        out.insert("error_class".into(), json!(class));
    }
    if !result.summary.is_empty() {
        out.insert("summary".into(), outside("summary", &result.summary));
    }
    if result.results_total > 0 {
        let results: Vec<Value> = result
            .results
            .iter()
            .map(|r| {
                // `kind` is the adapter's own; the rest is the payload, or the start of its JSON.
                let field = |(k, v): (&String, &Value)| {
                    (k.clone(), if k == "kind" { v.clone() } else { reader::walk(k, v, outside) })
                };
                Value::Object(r.iter().map(field).collect())
            })
            .collect();
        out.insert("results".into(), json!(results));
        out.insert("results_total".into(), json!(result.results_total));
    }
    let mut pictures = Vec::new();
    if result.evidence_total > 0 {
        let captured: Vec<Value> = result
            .evidence
            .iter()
            .map(|e| {
                let label = picture_label(&e.sha256);
                let text = contents.get(&e.sha256).map(|text| outside(&label, text));
                let mut item = json!({"evidence": label, "type": e.mime, "bytes": e.size});
                if let Some(text) = text {
                    item["text"] = text;
                }
                item
            })
            .collect();
        out.insert("captured".into(), json!(captured));
        out.insert("captured_total".into(), json!(result.evidence_total));
        let images = result.evidence.iter().filter(|e| e.mime.starts_with("image/"));
        pictures.extend(images.take(PICTURES_PER_RESULT).map(|e| e.sha256.clone()));
    }
    SessionAnswer {
        text: Value::Object(out).to_string(),
        pictures,
        is_error: result.status != ToolStatus::Succeeded,
    }
}

/// What the runtime itself has to say about a step of the operator's. `None`: nothing, or the adapter
/// knows.
pub fn operator_step(action: &str, payload: &Map<String, Value>) -> Option<String> {
    match action {
        "feedback" => {
            let text = cut(payload.get("text").and_then(Value::as_str), NOTE_CHARS);
            (!text.is_empty()).then(|| format!("A note from the operator:\n{text}"))
        }
        "outside_tools.allow" => Some("The operator allowed the tools that leave traces outside.".to_owned()),
        "outside_tools.withdraw" => {
            Some("The operator took back the approval for tools that leave traces outside.".to_owned())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use heimdall_geoint_types::ToolEvidence;

    fn offer(schema: Value) -> ToolOffer {
        ToolOffer {
            tool: "geo_x".into(),
            title: "X".into(),
            approval: ToolApproval::Auto,
            input_schema: schema.as_object().unwrap().clone(),
        }
    }

    #[test]
    fn ai012_a_job_tool_asks_for_a_reason_and_the_job_never_sees_it() {
        let own = json!({"type": "object", "properties": {"q": {"type": "string"}}, "required": ["q"]});
        let offered = offer(own);
        let tool = job_tool(&offered, false, false).unwrap();
        assert_eq!(tool.input_schema["required"], json!(["q", "reason"]));
        let (input, reason) = job_input(&json!({"q": "a", "reason": "why"}), &offered.input_schema);
        assert_eq!((json!(input), reason.as_str()), (json!({"q": "a"}), "why"));
        // Its own field of that name stays its own.
        let offered = offer(json!({"type": "object", "properties": {"reason": {"type": "string"}}}));
        assert_eq!(job_tool(&offered, false, false).unwrap().input_schema, json!(offered.input_schema));
        let (input, reason) = job_input(&json!({"reason": "why"}), &offered.input_schema);
        assert_eq!((json!(input), reason.as_str()), (json!({"reason": "why"}), ""));
        // No fields at all, and a schema no model takes.
        assert!(job_tool(&offer(json!({"type": "object"})), true, true).is_some());
        assert!(job_tool(&offer(json!({"type": "object", "properties": {"q": {}}})), true, false).is_none());
    }

    #[test]
    fn ai012_labels_in_an_input_become_hashes() {
        let mut input =
            json!({"a": "P-ab12cd34", "b": ["P-ab12cd34[0,0,1,1]", "P-xyz", 3], "c": {"d": "P-ff00ff00"}});
        let mut found = BTreeMap::new();
        labels(&input, &mut found);
        assert_eq!(found.len(), 3);
        assert!(found["P-ab12cd34[0,0,1,1]"].part.is_some());
        put_hashes(&mut input, &BTreeMap::from([("P-ff00ff00".to_owned(), "ff".repeat(32))]));
        assert_eq!(input["c"]["d"], "ff".repeat(32));
        assert_eq!(input["a"], "P-ab12cd34");
    }

    #[test]
    fn ai012_a_result_shows_its_first_pictures_and_names_the_rest() {
        let item = |n: u8, mime: &str| ToolEvidence {
            sha256: format!("{n:02x}").repeat(32),
            mime: mime.into(),
            size: 9,
        };
        let mut evidence: Vec<_> = (1..=6).map(|n| item(n, "image/png")).collect();
        evidence.insert(0, item(0, "application/json"));
        let result = ToolResult {
            call_id: "1.1".into(),
            round: 1,
            tool: "geo_tiles".into(),
            input: Map::new(),
            reason: String::new(),
            status: ToolStatus::Succeeded,
            detail: String::new(),
            error_class: None,
            summary: "seven".into(),
            results: Vec::new(),
            results_total: 0,
            evidence_total: 7,
            evidence,
            job_id: None,
            run_id: None,
        };
        let answer = job_answer(&result, &Contents::new(), &mut |_, text| json!(text));
        assert!(!answer.is_error);
        assert_eq!(answer.pictures.len(), PICTURES_PER_RESULT);
        assert_eq!(answer.pictures[0], "01".repeat(32));
        let said: Value = serde_json::from_str(&answer.text).unwrap();
        assert_eq!((said["captured"].as_array().unwrap().len(), &said["captured_total"]), (7, &json!(7)));
        assert!(said.get("results").is_none() && said.get("detail").is_none());
        let refused =
            ToolResult { status: ToolStatus::Refused, detail: "off".into(), evidence_total: 0, ..result };
        let answer = job_answer(&refused, &Contents::new(), &mut |_, text| json!(text));
        assert!(answer.is_error && answer.pictures.is_empty() && answer.text.contains("\"off\""));
    }

    #[test]
    fn ai012_the_operator_is_heard() {
        let step =
            |action: &str, text: &str| operator_step(action, json!({"text": text}).as_object().unwrap());
        assert_eq!(step("feedback", " look left ").unwrap(), "A note from the operator:\nlook left");
        assert!(step("feedback", " ").is_none() && step("agent.pause", "").is_none());
        assert!(step("outside_tools.allow", "").is_some());
    }
}
