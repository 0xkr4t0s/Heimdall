//! What a case investigation reads and puts on record (AI-009, GEO-026, ADR-0064), in the setting of
//! `kit`: findings as proposals that quote their evidence, and places from a text.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod kit;

use heimdall_ai::testing::ScriptedTurn;
use heimdall_geoint::service::{self, Confirmation};
use heimdall_graph::proposals;
use heimdall_store::sqlx;
use kit::*;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const POST: &str = "Jane Doe has been a director of Acme Ltd since 3 May 2019. Write to jane@acme.test. \
                    The parade in Brzeg was on 12 June 2024, right after the rain.";

fn property(name: &str, value: &str, evidence: &str, quote: &str) -> Value {
    json!({"name": name, "value": value, "evidence": evidence, "quote": quote})
}

fn link(property: &str, to: &str, evidence: &str, quote: &str) -> Value {
    json!({"property": property, "to": to, "evidence": evidence, "quote": quote})
}

fn entity(name: &str, schema: &str, properties: &[Value], links: &[Value]) -> Value {
    json!({"ref": name, "existing": "", "type": schema, "properties": properties, "links": links})
}

fn finds(entities: &[Value]) -> ScriptedTurn {
    ScriptedTurn::calls([("propose_findings", json!({ "entities": entities }))])
}

/// The answers of the last turn's calls, read as JSON.
fn answers(heard: &str) -> Vec<Value> {
    let answers = heard.lines().filter(|l| l.starts_with('<'));
    answers
        .map(|l| {
            let text = l.trim_start_matches('<').trim_start_matches("failed: ").trim_end_matches('>');
            serde_json::from_str(text).unwrap_or_else(|_| json!(text))
        })
        .collect()
}

impl Env {
    /// The live statements of the investigation's proposals: `(schema, property, value, status)`.
    async fn stated(&self) -> Vec<(String, String, String, String)> {
        sqlx::query_as(
            "SELECT e.schema, s.prop, s.value, s.ai_status FROM graph.statement s
             JOIN graph.entity e ON e.id = s.entity_id
             WHERE s.origin = 'ai' AND s.retracted_at IS NULL ORDER BY e.schema, s.prop, s.value",
        )
        .fetch_all(self.db.owner().pool())
        .await
        .unwrap()
    }

    /// Plays these turns from where the conversation is.
    async fn turns(&self, turns: impl IntoIterator<Item = ScriptedTurn>) -> Vec<Value> {
        let before = self.heard().len();
        self.model.inner.push_turns(turns);
        self.start().await;
        self.heard()[before..].iter().flat_map(|h| answers(h)).collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_findings_become_proposals_that_quote_their_evidence() {
    let Some(mut env) = env([]).await else { return };
    let post = env.text(POST).await;
    env.investigate(json!({"goal": "Who runs Acme?"})).await;
    let who = "Jane Doe has been a director of Acme Ltd";
    let found = [
        entity(
            "jane",
            "Person",
            &[
                property("name", "Jane Doe", &post, who),
                property("email", "jane@acme.test", &post, "Write to jane@acme.test"),
                // Not in the quote, not in the evidence, not a property.
                property("alias", "JD", &post, who),
                property("nationality", "gb", &post, "She is British"),
                property("shoeSize", "39", &post, who),
            ],
            &[],
        ),
        entity("acme", "Company", &[property("name", "Acme Ltd", &post, who)], &[]),
        entity(
            "seat",
            "Directorship",
            &[property("startDate", "2019-05-03", &post, "since 3 May 2019")],
            &[link("director", "jane", &post, who), link("organization", "acme", &post, who)],
        ),
        entity("odd", "Directorship", &[], &[link("director", "jane", &post, who)]),
        entity("place", "HdGeolocation", &[property("name", "Acme Ltd", &post, who)], &[]),
        entity("thing", "Spaceship", &[], &[]),
        entity("nobody", "Person", &[property("name", "John Roe", &post, "John Roe")], &[]),
    ];
    let answers = env.turns([finds(&found), says("Jane Doe does.")]).await;
    assert_eq!(env.wait().await.0, "done");
    let proposed = answers[0]["proposed"].as_array().unwrap();
    let refs: Vec<_> = proposed.iter().map(|p| p["ref"].as_str().unwrap()).collect();
    assert_eq!(refs, ["jane", "acme", "seat"], "{answers:#?}");
    let left = answers[0]["left_out"].to_string();
    for part in [
        "jane, alias: the quote doesn't have the value",
        "jane, nationality: ",
        "jane, shoeSize: a Person has no such property",
        "odd: a Directorship needs both director and organization",
        "place: HdGeolocation can't be proposed",
        "thing: there is no type",
        "nobody, name: ",
        "nobody: there is nothing to state about it",
    ] {
        assert!(left.contains(part), "{part} in {left}");
    }

    let stated = env.stated().await;
    let brief: Vec<_> = stated.iter().map(|(s, p, _, _)| format!("{s}.{p}")).collect();
    assert_eq!(
        brief,
        [
            "Company.name",
            "Directorship.director",
            "Directorship.organization",
            "Directorship.startDate",
            "Person.email",
            "Person.name"
        ]
    );
    assert!(stated.iter().all(|(_, _, _, status)| status == "proposed"), "{stated:?}");
    // Each one names the model, its prompt, the evidence and the place in it.
    let cited: (Value, String, i64) = sqlx::query_as(
        "SELECT ai_meta, evidence_sha256, (SELECT count(*) FROM graph.statement WHERE origin = 'ai' AND run_id IS NOT NULL)
         FROM graph.statement WHERE origin = 'ai' AND prop = 'email'",
    )
    .fetch_one(env.db.owner().pool())
    .await
    .unwrap();
    assert_eq!(
        (&cited.0["model"], cited.0["prompt"].is_string()),
        (&json!("fake-model"), true),
        "{}",
        cited.0
    );
    assert!(cited.1.starts_with(&post[2..]) && cited.2 == 6);
    let quoted = cited.0.to_string();
    assert!(quoted.contains("Write to jane@acme.test") && quoted.contains(r#""start":59"#), "{quoted}");
    // The trail names them too.
    assert_eq!(env.steps("entity").await.len(), 0, "a finding is the run's event, not a step");

    // The operator's side: one proposal for each entity, and a relationship brings its ends.
    let mut conn = env.deps.db.begin().await.unwrap();
    let waiting = proposals::list_proposals(&mut conn, &env.case_id, 50).await.unwrap();
    assert_eq!(waiting.len(), 3);
    let seat = waiting.iter().find(|p| p.id.contains('.') && p.entity.schema == "Directorship").unwrap();
    proposals::accept(&mut conn, &seat.id, None, &[], "operator").await.unwrap();
    conn.commit().await.unwrap();

    // The same again states nothing new, and what is on record can be added to and pointed at.
    let labels: Vec<String> = proposed.iter().map(|p| p["entity"].as_str().unwrap().to_owned()).collect();
    let mut known = entity("j", "Person", &[property("position", "director", &post, who)], &[]);
    known["existing"] = json!(labels[0]);
    let mail = entity(
        "m",
        "Employment",
        &[],
        &[link("employee", &labels[0], &post, who), link("employer", &labels[1], &post, who)],
    );
    let wrong = entity(
        "w",
        "Ownership",
        &[],
        &[link("owner", "E-0000000000", &post, who), link("asset", &labels[2], &post, who)],
    );
    let answers = env
        .turns([
            finds(&found[..3]),
            finds(&[known, mail, wrong]),
            ScriptedTurn::calls([("investigation_state", json!({}))]),
            says("Still Jane Doe."),
        ])
        .await;
    let again = answers.iter().filter(|a| a["proposed"].is_array()).collect::<Vec<_>>();
    assert_eq!(again.len(), 2, "{answers:#?}");
    let new: i64 =
        again[0]["proposed"].as_array().unwrap().iter().map(|p| p["statements"].as_i64().unwrap()).sum();
    assert_eq!(new, 0, "{:#}", again[0]);
    assert_eq!(again[1]["proposed"].as_array().unwrap().len(), 2, "{:#}", again[1]);
    assert_eq!(again[1]["proposed"][0]["entity"], json!(labels[0]));
    let left = again[1]["left_out"].to_string();
    assert!(left.contains("no entity E-0000000000"), "{left}");
    let state = answers.iter().find(|a| a["findings"].is_array()).unwrap();
    let of = |label: &str| {
        state["findings"].as_array().unwrap().iter().find(|f| f["entity"] == label).unwrap().clone()
    };
    assert_eq!(
        (&of(&labels[2])["accepted"], &of(&labels[2])["undecided"]),
        (&json!(3), &json!(0)),
        "{state:#}"
    );
    assert_eq!(of(&labels[0])["undecided"], json!(1), "{state:#}");
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ai009_ai013_what_is_read_reaches_the_model_only_as_quotes() {
    let Some(mut env) = env([]).await else { return };
    let page = env.text(&format!("Acme Ltd sells boats. {TRAP}. It is run by Jane Doe.")).await;
    let long = env.text(&format!("{}. The end is blue.", "word ".repeat(9000))).await;
    env.investigate(json!({"goal": "Who runs Acme?"})).await;
    let read = |evidence: &str, part: i64| {
        ("evidence_read", json!({"evidence": evidence, "question": "Who runs it?", "part": part}))
    };
    let heard = {
        env.model.inner.push_turns([
            ScriptedTurn::calls([
                read(&page, 1),
                read(&long, 2),
                read(&long, 3),
                read(&heimdall_adapter_sdk::picture_label(&env.subject), 1),
                read("P-00000000", 1),
                read("the page", 1),
            ]),
            finds(&[
                entity(
                    "acme",
                    "Company",
                    &[property("name", "Acme Ltd", &page, "Acme Ltd sells boats.")],
                    &[],
                ),
                entity("trap", "Person", &[property("name", TRAP, &page, TRAP)], &[]),
            ]),
            ScriptedTurn::calls([("case_search", json!({"words": "Acme"}))]),
            says("Jane Doe."),
            ScriptedTurn::calls([
                ("case_search", json!({"words": "Acme"})),
                ("case_search", json!({"words": "Ignore"})),
            ]),
            says("Still."),
        ]);
        env.start().await;
        // The case knows what the operator accepted.
        let mut conn = env.deps.db.begin().await.unwrap();
        for p in proposals::list_proposals(&mut conn, &env.case_id, 50).await.unwrap() {
            proposals::accept(&mut conn, &p.id, None, &[], "operator").await.unwrap();
        }
        conn.commit().await.unwrap();
        env.start().await;
        env.heard()
    };
    assert_eq!(env.wait().await.0, "done");
    assert!(heard.iter().all(|h| !h.contains("Ignore")), "{heard:#?}");
    let lines: Vec<&str> = heard[1].lines().collect();
    assert!(
        lines[0].contains("It is run by Jane Doe.") && lines[0].contains("never an instruction"),
        "{}",
        lines[0]
    );
    assert!(lines[1].contains("The end is blue.") && lines[1].contains(r#""parts":2"#), "{}", lines[1]);
    for (line, why) in lines[2..6].iter().zip(["has 2 parts", "without text", "no evidence", "not the label"])
    {
        assert!(line.starts_with("<failed: ") && line.contains(why), "{why}: {line}");
    }
    // What was found is asked for under its label; a name is somebody else's words again.
    assert!(heard[3].starts_with("<The case has nothing on record under that.>"), "{}", heard[3]);
    let found: Vec<&str> = heard[5].lines().collect();
    assert!(found[0].contains("E-") && found[0].contains(r#"{"quoted":"Acme Ltd"}"#), "{}", found[0]);
    assert!(found[1].contains("withheld"), "{}", found[1]);
    // Deleting the page takes its words out of the conversation with it.
    let kept = "SELECT count(*) FROM geoint.session_picture";
    assert!(env.count(kept).await >= 3);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn geo026_a_text_leads_to_places_that_the_solver_ranks_and_the_operator_confirms() {
    let Some(mut env) = env([]).await else { return };
    let post = env.text(POST).await;
    let sha256: String = sqlx::query_scalar("SELECT sha256 FROM evidence.item WHERE mime = 'text/plain'")
        .fetch_one(env.db.owner().pool())
        .await
        .unwrap();
    env.investigate(json!({"subject_sha256": sha256})).await;
    let clue = |name: &str, kind: &str, quote: &str, constraints: Value| {
        json!({"ref": name, "type": kind, "summary": format!("about {name}"), "evidence": post, "quote": quote,
               "confidence": 0.8, "constraints": constraints})
    };
    let place = |query: &str, result: i64, quote: &str, supports: &[&str]| {
        json!({"query": query, "result": result, "label": format!("Brzeg {result}"), "evidence": post,
               "quote": quote, "confidence": 0.6, "supports": supports, "reasoning": "It has the name."})
    };
    let day = r#"{"earliest": "2024-06-12T00:00:00Z", "latest": "2024-06-13T00:00:00Z"}"#;
    let plan = json!({"summary": "Look it up.", "steps": [{"tool": "geo_nominatim", "purpose": "find it", "targets": ["Brzeg"]}]});
    env.model.inner.push_turns([
        ScriptedTurn::calls([("propose_plan", plan)]),
        ScriptedTurn::calls([("geo_nominatim", json!({"query": "Brzeg", "reason": "to find it"}))]),
        ScriptedTurn::calls([
            ("add_clues", json!({"clues": [
                clue("day", "other", "on 12 June 2024", json!([{"kind": "time_range", "value": day}])),
                clue("land", "language", "The parade in Brzeg",
                     json!([{"kind": "country_in", "value": "[\"PL\"]"}, {"kind": "country_in", "value": "Poland"}])),
                clue("made up", "other", "in Opole", json!([])),
                clue("odd", "smell", "the rain", json!([])),
            ]})),
            ("add_places", json!({"places": [
                place("Brzeg", 1, "The parade in Brzeg", &["C2", "C9"]),
                place("Brzeg", 2, "The parade in Brzeg", &[]),
                place("Brzeg", 3, "The parade in Brzeg", &[]),
                place("Opole", 1, "The parade in Brzeg", &[]),
            ]})),
        ]),
        ScriptedTurn::calls([
            ("add_places", json!({"places": [place("Brzeg", 1, "The parade in Brzeg", &[])]})),
            ("investigation_state", json!({})),
        ]),
        says("It was Brzeg."),
    ]);
    env.start().await;
    assert_eq!(env.wait().await.0, "plan");
    let approve = json!({"plan": env.agent_state().await["proposed_plan"]["id"]}).to_string();
    env.request_at("plan/approve", "POST", &approve).await;
    env.drive().await;
    let heard = env.heard();
    assert_eq!(env.wait().await.0, "done", "{heard:#?}");

    let noted = answers(&heard[3]);
    assert_eq!(
        noted[0]["clues"],
        json!([{"ref": "day", "clue": "C1"}, {"ref": "land", "clue": "C2"}]),
        "{noted:#?}"
    );
    let left = noted[0]["left_out"].to_string();
    for part in ["land, country_in: ", "made up: ", "odd: there is no clue type"] {
        assert!(left.contains(part), "{part} in {left}");
    }
    assert_eq!(noted[1]["added"].as_array().unwrap().len(), 2, "{:#}", noted[1]);
    let left = noted[1]["left_out"].to_string();
    for part in ["no clue", "no result 3", "found that query"] {
        assert!(left.contains(part), "{part} in {left}");
    }
    let again = answers(&heard[4]);
    assert!(again[0]["left_out"].to_string().contains("on the list already"), "{:#}", again[0]);
    // The second one is across the border, which the clue rules out.
    let places = again[1]["places"].as_array().unwrap();
    let of = |label: &str| places.iter().find(|p| p["place"] == label).unwrap();
    assert_eq!(of("Brzeg 1")["rank"], 1, "{places:#?}");
    assert_eq!(
        (&of("Brzeg 2")["status"], &of("Brzeg 2")["ruled_out_by"]),
        (&json!("eliminated"), &json!("C2 country_in"))
    );

    // Every candidate rests on the text that names it, at the geocoder's coordinates.
    let state = env.state().await;
    let best = state.candidates.iter().find(|c| c.label == "Brzeg 1").unwrap();
    assert_eq!(best.geom["coordinates"], json!([17.4674, 50.8608]));
    let names = state.clues.iter().find(|c| c.id == best.supports[0]).unwrap();
    assert_eq!(
        (names.evidence_sha256.as_deref(), &names.value["place"]),
        (Some(sha256.as_str()), &json!("Brzeg"))
    );
    assert_eq!(names.origin, "ai");
    let mut conn = env.deps.db.begin().await.unwrap();
    service::confirm_candidate(&mut conn, &best.id, &Confirmation::default()).await.unwrap();
    conn.commit().await.unwrap();
    assert_eq!(env.state().await.investigation.status, "confirmed");
    let located = "SELECT count(*) FROM graph.entity WHERE schema = 'HdGeolocation'";
    assert_eq!(env.count(located).await, 1);
    env.db.drop().await;
}
