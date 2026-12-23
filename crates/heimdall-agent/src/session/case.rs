//! The tools of a case investigation that work inside its run (AI-009, GEO-026, ADR-0064), and reading
//! what the model gives them. Carrying them out is the run's (`run/case.rs`).
//!
//! What they answer is the runtime's own words and the model's: an entity by its label, a place by the
//! name the model looked up. What evidence or the graph says goes through the reader like a tool's result.

use heimdall_adapter_sdk::SessionTool;
use heimdall_core::canonical::sha256_hex;
use heimdall_geoint_types::vocab::{CLUE_TYPES, is_iso_alpha2};
use heimdall_geoint_types::{Constraint, PlanStep};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::rules::cut;

pub const PROPOSE_PLAN: &str = "propose_plan";
pub const READ: &str = "evidence_read";
pub const SEARCH: &str = "case_search";
pub const FINDINGS: &str = "propose_findings";
pub const CLUES: &str = "add_clues";
pub const PLACES: &str = "add_places";
pub const STATE: &str = "investigation_state";
pub const ALL: [&str; 7] = [PROPOSE_PLAN, READ, SEARCH, FINDINGS, CLUES, PLACES, STATE];

/// The tool that finds a named place; [`PLACES`] takes coordinates from nothing else.
pub const GEOCODER: &str = "geo_nominatim";
/// What [`READ`] reads at once, in characters: as much as the reader takes of one text.
pub const PART_CHARS: usize = 40_000;

pub const MAX_STEPS: usize = 12;
const MAX_TARGETS: usize = 20;
const TARGET_CHARS: usize = 300;
const PURPOSE_CHARS: usize = 500;
const SUMMARY_CHARS: usize = 1000;
pub const MAX_ENTITIES: usize = 40;
pub const MAX_ITEMS: usize = 20;

fn string(what: &str) -> Value {
    json!({"type": "string", "description": what})
}

fn number(what: &str) -> Value {
    json!({"type": "number", "description": what})
}

fn integer(what: &str) -> Value {
    json!({"type": "integer", "description": what})
}

fn list(items: &Value) -> Value {
    json!({"type": "array", "items": items})
}

fn object(fields: &[(&str, Value)]) -> Value {
    let names: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
    let properties: Map<String, Value> = fields.iter().map(|(n, v)| ((*n).to_owned(), v.clone())).collect();
    json!({"type": "object", "properties": properties, "required": names, "additionalProperties": false})
}

pub fn tools() -> Vec<SessionTool> {
    let tool = |name: &str, description: &str, input_schema: Value| SessionTool {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema,
    };
    let evidence = || string("The label of the evidence that says it, such as P-1a2b3c4d");
    let quote = || string("The words in it that say it, copied exactly from what you were quoted");
    let property = object(&[
        ("name", string("A property of the type, such as name, alias, email, birthDate")),
        ("value", string("One value, written as the quote has it; a country as its two-letter code")),
        ("evidence", evidence()),
        ("quote", quote()),
    ]);
    let link = object(&[
        ("property", string("A property of the type that points to another entity, such as owner or asset")),
        ("to", string("The ref of an entity in this call, or a label such as E-1a2b3c4d5e")),
        ("evidence", evidence()),
        ("quote", quote()),
    ]);
    let entity = object(&[
        ("ref", string("Your name for it in this call")),
        ("existing", string("The label of an entity on record to add to, or empty for a new one")),
        (
            "type",
            string(
                "A FollowTheMoney schema: Person, Company, Organization, UserAccount, Address, Vehicle, \
                 HdDomain and so on, or a relationship such as Ownership, Directorship, Employment, Family, \
                 UnknownLink",
            ),
        ),
        ("properties", list(&property)),
        ("links", list(&link)),
    ]);
    let constraint = object(&[
        (
            "kind",
            json!({"type": "string", "enum": ["time_range", "country_in", "country_not_in", "within", "near_feature", "lat_band"]}),
        ),
        (
            "value",
            string(
                "Its value as JSON. time_range: {\"earliest\": \"2024-05-01T00:00:00Z\", \"latest\": \
                 \"2024-05-02T00:00:00Z\"}, either can be null. country_in and country_not_in: \
                 [\"PL\", \"CZ\"]. within: a GeoJSON Polygon. near_feature: {\"tags\": {\"amenity\": \
                 \"place_of_worship\"}, \"distance_m\": 200}, which has an effect only after geo_overpass \
                 searched an area for it. lat_band: [48, 52.5]",
            ),
        ),
    ]);
    let clue = object(&[
        ("ref", string("Your name for it in this call")),
        (
            "type",
            json!({"type": "string", "enum": CLUE_TYPES,
                   "description": "A vehicle's number plate is licence_plate: quote only its characters, \
                                   and name its country with country_in if you can tell"}),
        ),
        ("summary", string("What it says about the place or the time, in one line")),
        ("evidence", evidence()),
        ("quote", quote()),
        ("confidence", number("0 to 1")),
        ("constraints", list(&constraint)),
    ]);
    let place = object(&[
        ("query", string("The query of a geo_nominatim call that found it, unchanged")),
        ("result", integer("Which of that call's results it is; the first is 1")),
        ("label", string("The place in your own words, for the operator")),
        ("evidence", evidence()),
        ("quote", string("The words in it that name the place, copied exactly from what you were quoted")),
        ("confidence", number("0 to 1")),
        ("supports", list(&string("A clue that speaks for it: C1"))),
        ("reasoning", string("Why it is this place, and what speaks against it")),
    ]);
    let step = object(&[
        ("tool", string("The name of one of your tools that run as jobs")),
        ("purpose", string("What it should find out, in a sentence for the operator")),
        (
            "targets",
            list(&string(
                "What it will be asked about, as far as you know it now: a name, an address, a picture's label",
            )),
        ),
    ]);
    vec![
        tool(
            PROPOSE_PLAN,
            "Proposes the plan to the operator, and waits for the answer. Nothing that runs as a job runs \
             without an approved plan, and only the tools it names. Say each step's targets: what of the \
             case they give away is approved with the plan. A new plan replaces the old one, so name again \
             what you still need.",
            object(&[
                ("summary", string("How you will go about it, in a few sentences")),
                ("steps", list(&step)),
            ]),
        ),
        tool(
            READ,
            "Reads the text of an item of evidence with a question in mind, and quotes to you what answers \
             it. Reading costs a call of the model.",
            object(&[
                ("evidence", string("The item's label")),
                ("question", string("What you want to know from it")),
                ("part", integer("Which part of a long text to read; the first is 1")),
            ]),
        ),
        tool(
            SEARCH,
            "Looks up entities the case has on record by a part of their name, or by an exact value such as \
             an email address or a phone number, with what is known of each. What you proposed is \
             among them once the operator accepted it.",
            object(&[("words", string("A part of the name, or the value"))]),
        ),
        tool(
            FINDINGS,
            "Proposes entities and how they are connected for the case's graph. The operator decides on each \
             one. Every property and every link needs its evidence and the exact words in it that say so. \
             Give a relationship in the same call as the entities it connects.",
            object(&[("entities", list(&entity))]),
        ),
        tool(
            CLUES,
            "Notes what evidence says about where or when something happened. A clue with constraints \
             narrows the places down.",
            object(&[("clues", list(&clue))]),
        ),
        tool(
            PLACES,
            "Adds a place that geo_nominatim found for you as a candidate, with the evidence that names it. \
             The coordinates are the geocoder's.",
            object(&[("places", list(&place))]),
        ),
        tool(
            STATE,
            "The investigation as it stands: the approved plan, the clues, the places as the solver ranks \
             them, and how the operator decided on what you proposed.",
            object(&[]),
        ),
    ]
}

/// The label of an entity: `E-` and the start of its id's SHA-256. An id can hold a key such as a
/// domain's, and is long to copy.
pub fn entity_label(id: &str) -> String {
    format!("E-{}", &sha256_hex(id.as_bytes())[..LABEL])
}

const LABEL: usize = 10;

/// The digits of an entity's label, or `None` when the text is none.
pub fn label_digits(text: &str) -> Option<&str> {
    let digits = text.trim().strip_prefix("E-")?;
    (digits.len() == LABEL && digits.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then_some(digits)
}

#[derive(Debug, Deserialize)]
pub struct PlanIn {
    pub summary: String,
    pub steps: Vec<StepIn>,
}

#[derive(Debug, Deserialize)]
pub struct StepIn {
    pub tool: String,
    pub purpose: String,
    #[serde(default)]
    pub targets: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReadIn {
    pub evidence: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub part: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct SearchIn {
    pub words: String,
}

#[derive(Debug, Deserialize)]
pub struct FindingsIn {
    pub entities: Vec<EntityIn>,
}

#[derive(Debug, Deserialize)]
pub struct EntityIn {
    #[serde(rename = "ref")]
    pub name: String,
    #[serde(default)]
    pub existing: Option<String>,
    #[serde(rename = "type")]
    pub schema: String,
    #[serde(default)]
    pub properties: Vec<PropertyIn>,
    #[serde(default)]
    pub links: Vec<LinkIn>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PropertyIn {
    pub name: String,
    pub value: String,
    pub evidence: String,
    pub quote: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LinkIn {
    pub property: String,
    pub to: String,
    pub evidence: String,
    pub quote: String,
}

#[derive(Debug, Deserialize)]
pub struct CluesIn {
    pub clues: Vec<ClueGiven>,
}

#[derive(Debug, Deserialize)]
pub struct ClueGiven {
    #[serde(rename = "ref")]
    pub name: String,
    #[serde(rename = "type")]
    pub clue_type: String,
    pub summary: String,
    pub evidence: String,
    pub quote: String,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub constraints: Vec<ConstraintIn>,
}

#[derive(Debug, Deserialize)]
pub struct ConstraintIn {
    pub kind: String,
    pub value: Value,
}

#[derive(Debug, Deserialize)]
pub struct PlacesIn {
    pub places: Vec<PlaceIn>,
}

#[derive(Debug, Deserialize)]
pub struct PlaceIn {
    pub query: String,
    #[serde(default)]
    pub result: Option<usize>,
    #[serde(default)]
    pub label: String,
    pub evidence: String,
    pub quote: String,
    #[serde(default)]
    pub confidence: Option<f64>,
    #[serde(default)]
    pub supports: Vec<String>,
    #[serde(default)]
    pub reasoning: String,
}

/// Reads a call's input, or says what is wrong with it.
pub fn read<T: DeserializeOwned>(input: &Value) -> Result<T, String> {
    T::deserialize(input).map_err(|e| format!("that input can't be read: {e}"))
}

/// The steps of a plan, once `offered` knows the tool of each: its title, whether its input leaves the
/// machine and whether it leaves a trace.
pub fn steps(
    given: PlanIn,
    offered: impl Fn(&str) -> Option<(String, bool, bool)>,
) -> Result<(String, Vec<PlanStep>), String> {
    let summary = cut(Some(&given.summary), SUMMARY_CHARS);
    if summary.is_empty() {
        return Err("a plan needs a summary for the operator".to_owned());
    }
    if !(1..=MAX_STEPS).contains(&given.steps.len()) {
        return Err(format!("a plan has 1 to {MAX_STEPS} steps, one for each tool and purpose"));
    }
    let mut steps = Vec::new();
    for (n, step) in given.steps.into_iter().enumerate() {
        let n = n + 1;
        let Some((title, leaves, outside)) = offered(&step.tool) else {
            return Err(format!("step {n}: {:?} is not a tool on offer that runs as a job", step.tool));
        };
        let purpose = cut(Some(&step.purpose), PURPOSE_CHARS);
        if purpose.is_empty() {
            return Err(format!("step {n} doesn't say what it is for"));
        }
        let mut targets: Vec<String> = Vec::new();
        for target in step.targets.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            // Cutting one would hide what is approved.
            if target.chars().count() > TARGET_CHARS {
                return Err(format!("step {n}: a target has at most {TARGET_CHARS} characters"));
            }
            if !targets.iter().any(|t| t == target) {
                targets.push(target.to_owned());
            }
        }
        if targets.len() > MAX_TARGETS {
            return Err(format!("step {n}: at most {MAX_TARGETS} targets"));
        }
        steps.push(PlanStep {
            tool: step.tool,
            title,
            purpose,
            targets,
            leaves,
            outside,
            private: Vec::new(),
        });
    }
    Ok((summary, steps))
}

/// A constraint as the model writes it: its value is JSON in a string, or a plain list of countries.
pub fn constraint(given: &ConstraintIn) -> Result<Constraint, String> {
    let kind = given.kind.trim().to_lowercase();
    let mut value = match &given.value {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| json!(text.trim())),
        other => other.clone(),
    };
    if kind.starts_with("country") {
        let codes: Vec<String> = match &value {
            Value::String(text) => {
                text.split([',', ' ', ';']).filter(|c| !c.is_empty()).map(str::to_uppercase).collect()
            }
            Value::Array(items) => {
                items.iter().map(|c| c.as_str().unwrap_or_default().trim().to_uppercase()).collect()
            }
            _ => Vec::new(),
        };
        if let Some(bad) = codes.iter().find(|c| !is_iso_alpha2(c)) {
            return Err(format!("{:?} is not a two-letter country code", cut(Some(bad), 20)));
        }
        value = json!(codes);
    }
    serde_json::from_value(json!({"kind": kind, "value": value})).map_err(|e| cut(Some(&e.to_string()), 200))
}

#[cfg(test)]
mod tests {
    use super::*;
    use heimdall_ai::schema::transform_schema;

    #[test]
    fn ai009_every_tool_can_be_given_to_a_model() {
        let tools = tools();
        assert_eq!(tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ALL);
        for tool in tools {
            transform_schema(&tool.input_schema).unwrap();
            assert!(!crate::rules::is_offered(&tool.name, true), "{} is an adapter's name too", tool.name);
        }
    }

    #[test]
    fn ai009_an_entitys_label_says_nothing_of_it() {
        let label = entity_label("hd-domain-example.test");
        assert_eq!(label.len(), 12);
        assert_eq!(label_digits(&format!(" {label} ")), Some(&label[2..]));
        for not in ["E-", "E-123", "P-1234567890", "E-12345678zz", "Jane"] {
            assert_eq!(label_digits(not), None, "{not}");
        }
    }

    #[test]
    fn ai009_a_plan_names_tools_on_offer_and_what_they_are_for() {
        let offered = |tool: &str| (tool == "inv_username").then(|| ("Usernames".to_owned(), true, false));
        let plan = |value: Value| steps(read(&value).unwrap(), offered);
        let step =
            json!({"tool": "inv_username", "purpose": "find profiles", "targets": [" jdoe ", "jdoe", ""]});
        let (summary, steps) = plan(json!({"summary": "Look around.", "steps": [step]})).unwrap();
        assert_eq!(
            (summary.as_str(), steps[0].targets.as_slice()),
            ("Look around.", &["jdoe".to_owned()][..])
        );
        assert!(steps[0].leaves && !steps[0].outside && steps[0].title == "Usernames");
        let long = "x".repeat(TARGET_CHARS + 1);
        for (bad, why) in [
            (json!({"summary": "", "steps": [step]}), "summary"),
            (json!({"summary": "s", "steps": []}), "1 to 12"),
            (json!({"summary": "s", "steps": [{"tool": "rm", "purpose": "p", "targets": []}]}), "step 1"),
            (
                json!({"summary": "s", "steps": [step, {"tool": "inv_username", "purpose": " ", "targets": []}]}),
                "step 2",
            ),
            (
                json!({"summary": "s", "steps": [{"tool": "inv_username", "purpose": "p", "targets": [long]}]}),
                "300",
            ),
        ] {
            let refused = plan(bad).unwrap_err();
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn geo026_a_constraint_is_read_as_the_model_writes_it() {
        let read = |kind: &str, value: Value| constraint(&ConstraintIn { kind: kind.into(), value });
        assert_eq!(
            read("country_in", json!("[\"pl\", \"CZ\"]")).unwrap(),
            read("Country_in", json!("CZ, PL")).unwrap()
        );
        let window = json!("{\"earliest\": \"2024-05-01T00:00:00Z\", \"latest\": null}");
        assert_eq!(read("time_range", window).unwrap().kind(), "time_range");
        assert!(read("country_in", json!("Poland")).unwrap_err().contains("two-letter"));
        assert!(read("vibes", json!("good")).is_err());
    }
}
