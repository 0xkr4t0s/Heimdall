//! Carrying out the tools of a case investigation ([`case`](crate::session::case)).

use std::collections::BTreeMap;

use heimdall_adapter_sdk::{SessionAnswer, picture_label};
use heimdall_ai::conversation::ToolCall;
use heimdall_ftm::{PropertyType, Props, Schema};
use heimdall_geoint::service;
use heimdall_geoint_types::{
    CandidateIn, ClueIn, ClueView, GeointState, Plan, PyDateTime, ToolEvidence, ToolResult, ToolStatus,
};
use heimdall_graph::GraphError;
use heimdall_graph::queries;
use heimdall_graph::service::{Citations, Source, WriteOptions, root_of, write_entity};
use heimdall_jobs::findings::cluster_statements;
use heimdall_jobs::models;
use serde_json::{Map, Value, json};
use sqlx::Acquire as _;

use super::{Runner, Step};
use crate::guard;
use crate::rules::cut;
use crate::runtime::parse_agent;
use crate::session::case::{
    self, CluesIn, EntityIn, FindingsIn, LinkIn, MAX_ENTITIES, MAX_ITEMS, PART_CHARS, PlacesIn, PlanIn,
    ReadIn, SearchIn, entity_label, label_digits,
};
use crate::session::looking::{self, Name};
use crate::session::quote;
use crate::session::reader::Contents;
use crate::session::store;
use crate::session::store::Writing;

/// Entities `case_search` tells of, and values of each.
const FOUND: usize = 20;
const VALUES: i64 = 25;
/// The largest file of data that is read as text.
const DATA_BYTES: i64 = 8_000_000;
/// The schemata the agent doesn't write: a place becomes one when the operator confirms it.
const NOT_WRITTEN: [&str; 1] = ["HdGeolocation"];
const SUMMARY_CHARS: usize = 500;
const LABEL_CHARS: usize = 300;
const REASONING_CHARS: usize = 4000;
const QUOTE_CHARS: usize = 500;

/// What a tool inside the run comes to.
pub(super) enum Said {
    Answer(SessionAnswer),
    /// Words from outside or of the case, which the reader takes first.
    Read(Box<ToolResult>, Contents),
    /// The operator has to decide.
    Plan(Plan),
}

/// An item of evidence and what it says.
#[derive(Clone)]
struct Text {
    sha256: String,
    mime: String,
    size: i64,
    text: String,
    /// The text is kept with the item, so that a place in it can be named.
    kept: bool,
}

/// A value or a link that holds, and the passage that says it.
struct Cited {
    name: String,
    value: String,
    quote: Map<String, Value>,
}

/// An entity of a call: what of it holds, by evidence.
struct Entity<'a> {
    given: &'a EntityIn,
    schema: &'static Schema,
    /// Its id once it is known.
    id: Option<String>,
    values: BTreeMap<String, Vec<Cited>>,
    links: BTreeMap<String, Vec<Link<'a>>>,
    stated: i64,
}

/// A link of an entity whose evidence says it.
struct Link<'a> {
    given: &'a LinkIn,
    /// What it points to, when that is an entity on record and not one of the call.
    to: Option<(String, &'static Schema)>,
    quote: Map<String, Value>,
}

fn problem(why: impl Into<String>) -> Said {
    Said::Answer(SessionAnswer::error(why))
}

fn said(done: &str, items: &[Value], left_out: &[String]) -> Said {
    let mut out = Map::new();
    out.insert(done.to_owned(), json!(items));
    if !left_out.is_empty() {
        out.insert("left_out".to_owned(), json!(left_out));
    }
    let answer = SessionAnswer::new(Value::Object(out).to_string());
    Said::Answer(SessionAnswer { is_error: items.is_empty() && !left_out.is_empty(), ..answer })
}

fn clue_label(clues: &[ClueView], id: &str) -> Option<String> {
    clues.iter().position(|c| c.id == id).map(|n| format!("C{}", n + 1))
}

/// Whether text is written down in this kind of file, though it isn't kept as the item's text.
fn is_data(mime: &str) -> bool {
    mime == "application/json"
        || mime.ends_with("+json")
        || mime == "application/xml"
        || mime.ends_with("+xml")
}

impl Runner<'_> {
    pub(super) async fn case_tool(&self, call: &ToolCall) -> Step<Said> {
        macro_rules! input {
            () => {
                match case::read(&call.input) {
                    Ok(input) => input,
                    Err(why) => return Ok(problem(why)),
                }
            };
        }
        match call.name.as_str() {
            case::PROPOSE_PLAN => self.propose_plan(call, input!()).await,
            case::READ => self.evidence_read(call, input!()).await,
            case::SEARCH => self.case_search(call, &input!()).await,
            case::FINDINGS => self.propose_findings(&input!()).await,
            case::CLUES => self.add_clues(input!()).await,
            case::PLACES => self.add_places(input!()).await,
            case::STATE => self.investigation_state().await,
            other => Ok(problem(format!("there is no tool {other}"))),
        }
    }

    /// Why a job tool can't be asked for, when the approved plan doesn't have it.
    pub(super) async fn unplanned(&self, tool: &str) -> Step<Option<String>> {
        if !self.case {
            return Ok(None);
        }
        let plan = self.approved().await?;
        let how = "propose_plan asks the operator for it";
        Ok(match plan {
            None => Some(format!("not run: there is no approved plan yet; {how}")),
            Some(plan) if plan.step(tool).is_none() => {
                Some(format!("not run: {tool} is not in the approved plan; {how}"))
            }
            Some(_) => None,
        })
    }

    async fn approved(&self) -> Step<Option<Plan>> {
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        let inv = service::get_investigation(&mut conn, &self.round.investigation_id).await;
        let st = inv.and_then(|inv| parse_agent(&inv.agent)).map_err(|e| self.geoint(e))?;
        Ok(st.plan)
    }

    async fn propose_plan(&self, call: &ToolCall, given: PlanIn) -> Step<Said> {
        let (id, case_id) = (&self.round.investigation_id, &self.round.case_id);
        let offered = self.runtime.tools(id, Some(case_id)).await.map_err(|e| self.geoint(e))?;
        let find = |tool: &str| {
            let offer = offered.tools.iter().find(|o| o.tool == tool)?;
            let leaves = self.runtime.registry.get(tool).is_none_or(|r| guard::leaves(r.adapter.meta()));
            Some((offer.title.clone(), leaves, self.runtime.is_outside(tool, true)))
        };
        Ok(match case::steps(given, find) {
            Err(why) => problem(format!("not proposed: {why}")),
            Ok((summary, steps)) => {
                let since = PyDateTime::from_offset(models::now());
                Said::Plan(Plan { id: call.id.clone(), summary, steps, since })
            }
        })
    }

    // ---------- reading ----------

    /// The text of the item a label names, or why there is none.
    async fn text_of(&self, label: &str) -> Step<Result<Text, String>> {
        let Some(name) = Name::parse(label).filter(|n| n.part.is_none()) else {
            return Ok(Err(format!("{:?} is not the label of an item of evidence", cut(Some(label), 40))));
        };
        let row = {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            let found = looking::resolve(&mut conn, &self.round.case_id, &name.hash).await;
            let sha256 = match found.map_err(|e| self.db(e))? {
                Ok(sha256) => sha256,
                Err(why) => return Ok(Err(why)),
            };
            sqlx::query!(
                r#"SELECT sha256, mime, size, coalesce(text_content, '') AS "text!" FROM evidence.item
                   WHERE case_id = $1 AND sha256 = $2 AND deleted_at IS NULL"#,
                self.round.case_id,
                sha256
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(|e| self.db(e))?
        };
        let Some(row) = row else { return Ok(Err(format!("the case has no evidence {label}"))) };
        let mut found =
            Text { sha256: row.sha256, mime: row.mime, size: row.size, kept: true, text: row.text };
        if !found.text.is_empty() {
            return Ok(Ok(found));
        }
        let label = picture_label(&found.sha256);
        if !is_data(&found.mime) {
            return Ok(Err(format!("{label} is {} without text", found.mime)));
        }
        if found.size > DATA_BYTES {
            return Ok(Err(format!("{label} is too large to be read")));
        }
        let Some(file) = self.run.ctx.read_evidence(&found.sha256).await? else {
            return Ok(Err(format!("the case has no evidence {label}")));
        };
        let raw = match tokio::fs::read(&file.path).await {
            Ok(raw) => raw,
            Err(e) => return Ok(Err(format!("{label} could not be read: {}", e.kind()))),
        };
        // JSON is spelt out, so that words in it aren't hidden behind escapes.
        found.text = match serde_json::from_slice::<Value>(&raw) {
            Ok(data) => serde_json::to_string_pretty(&data).unwrap_or_default(),
            Err(_) => String::from_utf8_lossy(&raw).into_owned(),
        };
        found.kept = false;
        Ok(Ok(found))
    }

    /// A tool's result that this run made itself.
    fn found(&self, call: &ToolCall, reason: String) -> ToolResult {
        ToolResult {
            call_id: call.id.clone(),
            round: 0,
            tool: call.name.clone(),
            input: call.input.as_object().cloned().unwrap_or_default(),
            reason,
            status: ToolStatus::Succeeded,
            detail: String::new(),
            error_class: None,
            summary: String::new(),
            results: Vec::new(),
            results_total: 0,
            evidence: Vec::new(),
            evidence_total: 0,
            job_id: None,
            run_id: Some(self.round.run_id.clone()),
        }
    }

    async fn evidence_read(&self, call: &ToolCall, given: ReadIn) -> Step<Said> {
        let item = match self.text_of(&given.evidence).await? {
            Ok(item) => item,
            Err(why) => return Ok(problem(why)),
        };
        let parts = item.text.chars().count().div_ceil(PART_CHARS).max(1);
        let part = given.part.unwrap_or(1).max(1);
        if part > parts {
            return Ok(problem(format!("{} has {parts} parts", picture_label(&item.sha256))));
        }
        let text: String = item.text.chars().skip((part - 1) * PART_CHARS).take(PART_CHARS).collect();
        let mut result = self.found(call, given.question);
        let about = json!({"kind": "Text", "payload": {"part": part, "parts": parts}});
        result.results = about.as_object().cloned().into_iter().collect();
        result.results_total = 1;
        result.evidence =
            vec![ToolEvidence { sha256: item.sha256.clone(), mime: item.mime, size: item.size }];
        result.evidence_total = 1;
        Ok(Said::Read(Box::new(result), Contents::from([(item.sha256, text)])))
    }

    async fn case_search(&self, call: &ToolCall, given: &SearchIn) -> Step<Said> {
        let words = given.words.trim();
        if words.is_empty() {
            return Ok(problem("say what to look for"));
        }
        let case_id = &self.round.case_id;
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        let mut entities = queries::list_entities(&mut conn, case_id, None, Some(words), FOUND)
            .await
            .map_err(|e| self.geoint(e.into()))?;
        let holding = queries::find_by_value(&mut conn, words, Some(case_id), FOUND)
            .await
            .map_err(|e| self.geoint(e.into()))?;
        for hit in holding {
            if !entities.iter().any(|e| e.id == hit.entity.id) {
                entities.push(hit.entity);
            }
        }
        entities.truncate(FOUND);
        let ids: Vec<String> = entities.iter().map(|e| e.id.clone()).collect();
        let stated = cluster_statements(&mut conn, &ids, VALUES, &[]).await.map_err(|e| self.db(e))?;
        let mut result = self.found(call, "to see what the case knows".to_owned());
        for entity in &entities {
            let mut values: BTreeMap<&str, Vec<String>> = BTreeMap::new();
            for st in stated.get(&entity.id).into_iter().flat_map(|(sts, _)| sts) {
                let value = if st.prop_type == "entity" { entity_label(&st.value) } else { st.value.clone() };
                let of = values.entry(&st.prop).or_default();
                if !of.contains(&value) {
                    of.push(value);
                }
            }
            let payload = json!({"entity": entity_label(&entity.id), "properties": values});
            let row = json!({"kind": entity.schema, "payload": payload});
            result.results.extend(row.as_object().cloned());
        }
        result.results_total = i64::try_from(result.results.len()).unwrap_or(i64::MAX);
        if result.results.is_empty() {
            return Ok(Said::Answer(SessionAnswer::new("The case has nothing on record under that.")));
        }
        Ok(Said::Read(Box::new(result), Contents::new()))
    }

    // ---------- findings ----------

    /// Where evidence says a passage, checked once per item.
    async fn cite(
        &self,
        texts: &mut BTreeMap<String, Result<Text, String>>,
        label: &str,
        passage: &str,
    ) -> Step<Result<(String, Map<String, Value>), String>> {
        if !texts.contains_key(label) {
            let text = self.text_of(label).await?;
            texts.insert(label.to_owned(), text);
        }
        let item = match texts.get(label) {
            Some(Ok(item)) => item,
            Some(Err(why)) => return Ok(Err(why.clone())),
            None => return Ok(Err("no such evidence".to_owned())),
        };
        if passage.chars().count() > QUOTE_CHARS {
            return Ok(Err(format!("a quote has at most {QUOTE_CHARS} characters")));
        }
        let Some((start, end)) = quote::find(&item.text, passage) else {
            return Ok(Err(format!("{label} doesn't have those words; copy them from what you were quoted")));
        };
        let words: String = item.text.chars().skip(start).take(end - start).collect();
        let mut cited = Map::from_iter([("quote".to_owned(), json!(words))]);
        if item.kept {
            cited.insert("start".to_owned(), json!(start));
            cited.insert("end".to_owned(), json!(end));
        }
        Ok(Ok((item.sha256.clone(), cited)))
    }

    /// The entity of the case a label names.
    async fn entity_of(&self, label: &str) -> Step<Result<(String, String), String>> {
        let Some(digits) = label_digits(label) else {
            return Ok(Err(format!("{:?} is not the label of an entity", cut(Some(label), 40))));
        };
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        let row = sqlx::query!(
            "SELECT id, schema FROM graph.entity
             WHERE case_id = $1 AND starts_with(encode(sha256(convert_to(id, 'UTF8')), 'hex'), $2) LIMIT 1",
            self.round.case_id,
            digits
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| self.db(e))?;
        Ok(row.map(|r| (r.id, r.schema)).ok_or_else(|| format!("the case has no entity {}", label.trim())))
    }

    async fn propose_findings(&self, given: &FindingsIn) -> Step<Said> {
        if !(1..=MAX_ENTITIES).contains(&given.entities.len()) {
            return Ok(problem(format!("give 1 to {MAX_ENTITIES} entities")));
        }
        let mut left = Vec::new();
        let mut texts = BTreeMap::new();
        let mut entities: Vec<Entity<'_>> = Vec::new();
        for one in &given.entities {
            if one.name.is_empty() || entities.iter().any(|e| e.given.name == one.name) {
                left.push(format!("{:?}: every entity needs a ref of its own", one.name));
                continue;
            }
            match self.checked(given, one, &mut texts, &mut left).await? {
                Ok(entity) => entities.push(entity),
                Err(why) => left.push(format!("{}: {why}", one.name)),
            }
        }
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        let ai = store::turn_ai(&mut conn, &self.round.investigation_id).await.map_err(|e| self.geoint(e))?;
        drop(conn);
        let ai: Map<String, Value> = ai.into_iter().map(|(k, v)| (k, json!(v))).collect();
        // The evidence cited is held, so that none of it is deleted between the check and the write.
        let cited: Vec<String> = texts.values().flatten().map(|t| t.sha256.clone()).collect();
        let mut w = self.writing(None, &cited).await?;
        // The entities first: a relationship needs those it connects.
        entities.sort_by_key(|e| e.schema.edge);
        for entity in &mut entities {
            self.write_values(&mut w, entity, &ai, &mut left).await?;
        }
        let mut ids: BTreeMap<String, (String, &'static Schema)> =
            entities.iter().filter_map(|e| Some((e.given.name.clone(), (e.id.clone()?, e.schema)))).collect();
        for entity in &mut entities {
            self.write_links(&mut w, entity, &ids, &ai, &mut left).await?;
            if let Some(id) = &entity.id {
                ids.insert(entity.given.name.clone(), (id.clone(), entity.schema));
            }
        }
        self.commit(w).await?;
        let proposed: Vec<Value> = entities
            .iter()
            .filter_map(|e| {
                let id = e.id.as_ref()?;
                Some(json!({"ref": e.given.name, "entity": entity_label(id), "type": e.schema.name,
                            "statements": e.stated}))
            })
            .collect();
        Ok(said("proposed", &proposed, &left))
    }

    /// What of an entity holds: its type, and each property and link whose evidence says it.
    async fn checked<'e>(
        &self,
        all: &'e FindingsIn,
        given: &'e EntityIn,
        texts: &mut BTreeMap<String, Result<Text, String>>,
        left: &mut Vec<String>,
    ) -> Step<Result<Entity<'e>, String>> {
        let existing = match given.existing.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
            None => None,
            Some(label) => match self.entity_of(label).await? {
                Ok(found) => Some(found),
                Err(why) => return Ok(Err(why)),
            },
        };
        let name = existing.as_ref().map_or(given.schema.trim(), |(_, schema)| schema.as_str());
        let schema = match heimdall_ftm::model().get(name) {
            Some(schema) if !schema.is_abstract && !NOT_WRITTEN.contains(&name) => schema,
            Some(_) => return Ok(Err(format!("{name} can't be proposed"))),
            None => return Ok(Err(format!("there is no type {:?}", cut(Some(name), 40)))),
        };
        let mut entity = Entity {
            given,
            schema,
            id: existing.map(|(id, _)| id),
            values: BTreeMap::new(),
            links: BTreeMap::new(),
            stated: 0,
        };
        for p in &given.properties {
            let at = format!("{}, {}", given.name, cut(Some(&p.name), 40));
            let kind = match schema.get(&p.name) {
                Some(prop) if !prop.stub && prop.prop_type != PropertyType::Entity => prop.prop_type,
                Some(_) => {
                    left.push(format!("{at}: it points to an entity, so give it under links"));
                    continue;
                }
                None => {
                    left.push(format!("{at}: a {} has no such property", schema.name));
                    continue;
                }
            };
            if !quote::says(kind, &p.value, &p.quote) {
                left.push(format!("{at}: the quote doesn't have the value"));
                continue;
            }
            match self.cite(texts, &p.evidence, &p.quote).await? {
                Err(why) => left.push(format!("{at}: {why}")),
                Ok((sha256, quote)) => entity.values.entry(sha256).or_default().push(Cited {
                    name: p.name.clone(),
                    value: p.value.clone(),
                    quote,
                }),
            }
        }
        for l in &given.links {
            let at = format!("{}, {}", given.name, cut(Some(&l.property), 40));
            let points =
                schema.get(&l.property).is_some_and(|p| !p.stub && p.prop_type == PropertyType::Entity);
            if !points {
                left.push(format!("{at}: a {} has no such link", schema.name));
                continue;
            }
            let to = if all.entities.iter().any(|e| e.name == l.to) {
                None
            } else {
                match self.entity_of(&l.to).await? {
                    Err(why) => {
                        left.push(format!("{at}: {why}"));
                        continue;
                    }
                    Ok((id, schema)) => heimdall_ftm::model().get(&schema).map(|s| (id, s)),
                }
            };
            match self.cite(texts, &l.evidence, &l.quote).await? {
                Err(why) => left.push(format!("{at}: {why}")),
                Ok((sha256, quote)) => {
                    entity.links.entry(sha256).or_default().push(Link { given: l, to, quote });
                }
            }
        }
        Ok(Ok(entity))
    }

    /// The id of a new entity without a key of its own: the same finding made again is the same entity.
    fn record(&self, schema: &str, of: &Value) -> String {
        let record =
            format!("{}:{}", self.round.investigation_id, heimdall_core::canonical::canonical_json(of));
        heimdall_ftm::record_id(&self.round.case_id, schema, self.run.adapter, &record)
    }

    async fn write_values(
        &self,
        w: &mut Writing,
        entity: &mut Entity<'_>,
        ai: &Map<String, Value>,
        left: &mut Vec<String>,
    ) -> Step<()> {
        let values: Vec<(&str, &str)> =
            entity.values.values().flatten().map(|c| (c.name.as_str(), c.value.as_str())).collect();
        if values.is_empty() || (entity.schema.edge && entity.id.is_none()) {
            return Ok(()); // a relationship is written with its ends
        }
        let schema = entity.schema.name.clone();
        let record = self.record(&schema, &json!(values));
        // What identifies it goes first, so that the rest is stated on the same entity.
        let mut by_evidence: Vec<(String, Props, Citations)> =
            entity.values.iter().map(|(sha256, cited)| props(sha256, cited)).collect();
        by_evidence.sort_by_key(|(_, p, _)| !matches!(heimdall_ftm::strong_key(&schema, p), Ok(Some(_))));
        for (sha256, props, citations) in by_evidence {
            let made = self.write(w, entity, &sha256, &props, &citations, Some(record.clone()), ai).await?;
            left.extend(made.into_iter().map(|why| format!("{}: {why}", entity.given.name)));
        }
        Ok(())
    }

    async fn write_links(
        &self,
        w: &mut Writing,
        entity: &mut Entity<'_>,
        ids: &BTreeMap<String, (String, &'static Schema)>,
        ai: &Map<String, Value>,
        left: &mut Vec<String>,
    ) -> Step<()> {
        let mut cited: BTreeMap<String, Vec<Cited>> = BTreeMap::new();
        let mut ends = Vec::new();
        for (sha256, links) in std::mem::take(&mut entity.links) {
            for Link { given: link, to, quote } in links {
                let at = format!("{}, {}", entity.given.name, link.property);
                let Some((id, to)) = to.or_else(|| ids.get(&link.to).cloned()) else {
                    left.push(format!("{at}: {:?} was left out itself", cut(Some(&link.to), 40)));
                    continue;
                };
                let range = entity.schema.get(&link.property).and_then(|p| p.range.as_deref());
                if let Some(range) = range.filter(|r| !to.is_a(r)) {
                    left.push(format!("{at}: it points to a {range}, and that is a {}", to.name));
                    continue;
                }
                ends.push(link.property.clone());
                cited.entry(sha256.clone()).or_default().push(Cited {
                    name: link.property.clone(),
                    value: id,
                    quote,
                });
            }
        }
        let new_edge = entity.schema.edge && entity.id.is_none();
        if new_edge {
            let has = |p: Option<&heimdall_ftm::Property>| p.is_some_and(|p| ends.contains(&p.name));
            let (from, to) = (entity.schema.source_prop(), entity.schema.target_prop());
            if !has(from) || !has(to) {
                let name = |p: Option<&heimdall_ftm::Property>| p.map_or("", |p| p.name.as_str()).to_owned();
                let (from, to) = (name(from), name(to));
                left.push(format!(
                    "{}: a {} needs both {from} and {to}",
                    entity.given.name, entity.schema.name
                ));
                return Ok(());
            }
            // What is known of the relationship itself goes with its ends.
            for (sha256, values) in std::mem::take(&mut entity.values) {
                cited.entry(sha256).or_default().extend(values);
            }
        }
        if cited.is_empty() {
            if entity.id.is_none() {
                left.push(format!("{}: there is nothing to state about it", entity.given.name));
            }
            return Ok(());
        }
        let values: Vec<(&str, &str)> =
            cited.values().flatten().map(|c| (c.name.as_str(), c.value.as_str())).collect();
        let record = self.record(&entity.schema.name, &json!(values));
        // One item can say who the owner is and another what is owned: the ends stay on one entity.
        for (sha256, cited) in &cited {
            let (sha256, props, citations) = props(sha256, cited);
            let made = self.write(w, entity, &sha256, &props, &citations, Some(record.clone()), ai).await?;
            left.extend(made.into_iter().map(|why| format!("{}: {why}", entity.given.name)));
        }
        Ok(())
    }

    /// States one item's values on the entity as a proposal; what couldn't be is returned.
    #[allow(clippy::too_many_arguments)]
    async fn write(
        &self,
        w: &mut Writing,
        entity: &mut Entity<'_>,
        sha256: &str,
        props: &Props,
        citations: &Citations,
        record: Option<String>,
        ai: &Map<String, Value>,
    ) -> Step<Vec<String>> {
        let schema = entity.schema.name.as_str();
        let run_id = &self.round.run_id;
        let source = Source::for_run(self.run.adapter, "ai", run_id, Some(sha256), None, Some(ai.clone()));
        let mut skipped = Vec::new();
        let mut report = |why: String| skipped.push(why);
        let opts = WriteOptions {
            entity_id: entity.id.clone(),
            unkeyed_id: record.clone().filter(|_| entity.id.is_none()),
            citations: Some(citations),
            on_invalid: Some(&mut report),
            resolve: true,
        };
        let mut savepoint = w.conn().begin().await.map_err(|e| self.db(e))?;
        let written = write_entity(&mut savepoint, &self.round.case_id, schema, props, &source, opts).await;
        match written {
            Ok(written) => {
                savepoint.commit().await.map_err(|e| self.db(e))?;
                entity.id = Some(written.entity.id.clone());
                entity.stated += written.new_statements;
                let payload = json!({
                    "id": written.entity.id, "schema": written.entity.schema, "caption": written.entity.caption,
                    "created": written.created, "statements": written.new_statements,
                });
                w.entity(payload).await.map_err(|e| self.geoint(e))?;
            }
            Err(GraphError::Refused { status, detail }) => {
                savepoint.rollback().await.map_err(|e| self.db(e))?;
                // All of it is on record: the entity is there, and links can point to it.
                if status == 409 && entity.id.is_none() {
                    let keyed = matches!(heimdall_ftm::strong_key(schema, props), Ok(Some(_)));
                    let id = if keyed {
                        heimdall_ftm::entity_id(&self.round.case_id, schema, props).ok()
                    } else {
                        record
                    };
                    if let Some(id) = id {
                        entity.id = root_of(w.conn(), &id).await.ok();
                    }
                }
                skipped.push(detail);
            }
            Err(e) => return Err(self.geoint(e.into())),
        }
        Ok(skipped)
    }

    // ---------- clues and places ----------

    async fn state(&self) -> Step<GeointState> {
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        service::read_state(&mut conn, &self.round.investigation_id, Some(&self.round.case_id), 0)
            .await
            .map_err(|e| self.geoint(e))
    }

    async fn turn_ai(&self) -> Step<BTreeMap<String, String>> {
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        store::turn_ai(&mut conn, &self.round.investigation_id).await.map_err(|e| self.geoint(e))
    }

    async fn add_clues(&self, given: CluesIn) -> Step<Said> {
        if !(1..=MAX_ITEMS).contains(&given.clues.len()) {
            return Ok(problem(format!("give 1 to {MAX_ITEMS} clues")));
        }
        let state = self.state().await?;
        let (mut left, mut texts) = (Vec::new(), BTreeMap::new());
        let (mut add, mut names, mut out) = (Vec::new(), Vec::new(), Vec::new());
        for one in given.clues {
            let Ok(clue_type) = one.clue_type.parse() else {
                left.push(format!("{}: there is no clue type {:?}", one.name, cut(Some(&one.clue_type), 40)));
                continue;
            };
            let (sha256, cited) = match self.cite(&mut texts, &one.evidence, &one.quote).await? {
                Ok(cited) => cited,
                Err(why) => {
                    left.push(format!("{}: {why}", one.name));
                    continue;
                }
            };
            let mut clue = ClueIn::new(clue_type);
            clue.summary = cut(Some(&one.summary), SUMMARY_CHARS);
            let same = |c: &&ClueView| {
                c.evidence_sha256.as_deref() == Some(sha256.as_str())
                    && c.clue_type == clue_type.as_str()
                    && c.summary == clue.summary
            };
            if let Some(known) = state.clues.iter().find(same) {
                out.push(json!({"ref": one.name, "clue": clue_label(&state.clues, &known.id)}));
                continue;
            }
            clue.value.insert("quote".to_owned(), cited["quote"].clone());
            clue.confidence = one.confidence.filter(|c| (0.0..=1.0).contains(c)).unwrap_or(0.5);
            for c in &one.constraints {
                match case::constraint(c) {
                    Ok(constraint) => clue.constraints.push(constraint),
                    Err(why) => left.push(format!("{}, {}: {why}; noted without it", one.name, c.kind)),
                }
            }
            clue.evidence_sha256 = Some(sha256);
            names.push(one.name);
            add.push(clue);
        }
        if !add.is_empty() {
            let ai = self.turn_ai().await?;
            let ids = self.run.ctx.geoint()?.add_clues(&self.round.investigation_id, add, &ai).await?;
            let state = self.state().await?;
            let named = names.iter().zip(&ids);
            out.extend(named.map(|(name, id)| json!({"ref": name, "clue": clue_label(&state.clues, id)})));
        }
        Ok(said("clues", &out, &left))
    }

    async fn add_places(&self, given: PlacesIn) -> Step<Said> {
        if !(1..=MAX_ITEMS).contains(&given.places.len()) {
            return Ok(problem(format!("give 1 to {MAX_ITEMS} places")));
        }
        let (mut left, mut texts, mut out) = (Vec::new(), BTreeMap::new(), Vec::new());
        for one in given.places {
            let state = self.state().await?;
            let query = one.query.trim();
            let at = format!("{:?}", cut(Some(query), 80));
            let nth = one.result.unwrap_or(1);
            let spot = match self.looked_up(query, nth).await? {
                Ok(spot) => spot,
                Err(why) => {
                    left.push(format!("{at}: {why}"));
                    continue;
                }
            };
            if state.candidates.iter().any(|c| spot.is_at(&c.geom)) {
                left.push(format!("{at}: that place is on the list already"));
                continue;
            }
            let (sha256, cited) = match self.cite(&mut texts, &one.evidence, &one.quote).await? {
                Ok(cited) => cited,
                Err(why) => {
                    left.push(format!("{at}: {why}"));
                    continue;
                }
            };
            let mut supports = Vec::new();
            for name in &one.supports {
                let n = name.trim().strip_prefix('C').and_then(|n| n.parse::<usize>().ok());
                match n.and_then(|n| state.clues.get(n.checked_sub(1)?)) {
                    Some(clue) if clue.status != "rejected" => supports.push(clue.id.clone()),
                    _ => left.push(format!("{at}: no clue {:?}; added without it", cut(Some(name), 20))),
                }
            }
            let names_it = |c: &&ClueView| {
                c.evidence_sha256.as_deref() == Some(sha256.as_str())
                    && c.value.get("place").and_then(Value::as_str) == Some(query)
            };
            let confidence = one.confidence.filter(|c| (0.0..=1.0).contains(c)).unwrap_or(0.5);
            let ai = self.turn_ai().await?;
            let g = self.run.ctx.geoint()?;
            let id = &self.round.investigation_id;
            let named = match state.clues.iter().find(names_it) {
                Some(clue) if clue.status == "rejected" => {
                    left.push(format!("{at}: the operator rejected that this evidence names it"));
                    continue;
                }
                Some(clue) => clue.id.clone(),
                None => {
                    let mut clue = ClueIn::new(heimdall_geoint_types::ClueType::Other);
                    let label = picture_label(&sha256);
                    clue.summary = cut(Some(&format!("{label} names {query}")), SUMMARY_CHARS);
                    clue.value.insert("place".to_owned(), json!(query));
                    clue.value.insert("quote".to_owned(), cited["quote"].clone());
                    clue.confidence = confidence;
                    clue.evidence_sha256 = Some(sha256);
                    match g.add_clues(id, vec![clue], &ai).await?.pop() {
                        Some(id) => id,
                        None => continue,
                    }
                }
            };
            // First, because a goal's place is the place of the page that names it.
            supports.insert(0, named);
            supports.dedup();
            let label = cut(Some(if one.label.trim().is_empty() { query } else { &one.label }), LABEL_CHARS);
            let place = json!({
                "geom": {"type": "Point", "coordinates": [spot.lon, spot.lat]}, "radius_m": spot.radius_m.round(),
                "label": label, "confidence": confidence, "supports": supports,
                "reasoning": cut(Some(&one.reasoning), REASONING_CHARS),
            });
            let place: CandidateIn = match serde_json::from_value(place) {
                Ok(place) => place,
                Err(e) => {
                    left.push(format!("{at}: {e}"));
                    continue;
                }
            };
            g.add_candidates(id, vec![place], &ai).await?;
            out.push(json!({"place": label, "query": query, "result": nth}));
        }
        Ok(said("added", &out, &left))
    }

    /// What the geocoder found under a query.
    async fn looked_up(&self, query: &str, nth: usize) -> Step<Result<Spot, String>> {
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        let results = sqlx::query_scalar!(
            r#"SELECT payload->'results' AS "results!" FROM geoint.step
               WHERE investigation_id = $1 AND kind = 'tool_result' AND payload->>'tool' = $2
                 AND payload->>'status' = 'succeeded' AND payload->'input'->>'query' = $3
               ORDER BY seq DESC LIMIT 1"#,
            self.round.investigation_id,
            case::GEOCODER,
            query
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| self.db(e))?;
        let Some(results) = results else {
            return Ok(Err(format!("no {} call of this investigation found that query", case::GEOCODER)));
        };
        let found = nth.checked_sub(1).and_then(|n| results.get(n)).and_then(|r| Spot::read(&r["payload"]));
        Ok(found.ok_or_else(|| format!("that call has no result {nth}")))
    }

    // ---------- where it stands ----------

    async fn investigation_state(&self) -> Step<Said> {
        let state = self.state().await?;
        let plan = self.approved().await?;
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        let findings = sqlx::query!(
            r#"SELECT e.id, e.schema,
                      count(*) FILTER (WHERE s.ai_status = 'proposed' AND s.retracted_at IS NULL) AS "open!",
                      count(*) FILTER (WHERE s.ai_status = 'accepted' AND s.retracted_at IS NULL) AS "accepted!",
                      count(*) FILTER (WHERE s.ai_status = 'rejected' OR s.retracted_at IS NOT NULL) AS "rejected!"
               FROM graph.statement s JOIN graph.entity e ON e.id = s.entity_id
                    JOIN jobs.adapter_run r ON r.id = s.run_id JOIN jobs.job j ON j.id = r.job_id
               WHERE s.case_id = $1 AND s.origin = 'ai' AND j.investigation_id = $2
               GROUP BY e.id, e.schema ORDER BY min(s.id) LIMIT 200"#,
            self.round.case_id,
            self.round.investigation_id
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| self.db(e))?;
        let plan = plan.map(|p| {
            let steps =
                p.steps.iter().map(|s| json!({"tool": s.tool, "purpose": s.purpose, "targets": s.targets}));
            json!({"summary": p.summary, "steps": steps.collect::<Vec<_>>()})
        });
        let label = |id: &String| clue_label(&state.clues, id);
        let clues = state.clues.iter().map(|c| {
            json!({"clue": label(&c.id), "type": c.clue_type, "summary": c.summary, "status": c.status,
                   "evidence": c.evidence_sha256.as_deref().map(picture_label), "constraints": c.constraints})
        });
        let places = state.candidates.iter().map(|c| {
            let by = c.eliminated_by.as_deref().map(|by| {
                let (id, rest) = by.split_once('#').unwrap_or((by, ""));
                let kind = rest.split_once(':').map_or("", |(_, kind)| kind);
                format!("{} {kind}", label(&id.to_owned()).unwrap_or_else(|| "a clue".to_owned()))
            });
            json!({"place": c.label, "status": c.status, "rank": c.rank, "score": c.score, "ruled_out_by": by,
                   "radius_m": c.radius_m, "supports": c.supports.iter().filter_map(label).collect::<Vec<_>>()})
        });
        let findings = findings.iter().map(|f| {
            json!({"entity": entity_label(&f.id), "type": f.schema, "undecided": f.open, "accepted": f.accepted,
                   "rejected": f.rejected})
        });
        let text = json!({
            "approved_plan": plan,
            "clues": clues.collect::<Vec<_>>(),
            "places": places.collect::<Vec<_>>(),
            "findings": findings.collect::<Vec<_>>(),
        });
        Ok(Said::Answer(SessionAnswer::new(text.to_string())))
    }
}

fn props(sha256: &str, cited: &[Cited]) -> (String, Props, Citations) {
    let mut values: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut citations = Citations::new();
    for c in cited {
        values.entry(&c.name).or_default().push(c.value.clone());
        citations.entry(c.name.clone()).or_default().insert(c.value.clone(), c.quote.clone());
    }
    let mut props = Props::new();
    for (name, values) in values {
        props.set(name, values);
    }
    (sha256.to_owned(), props, citations)
}

/// A place the geocoder answered with.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Spot {
    lat: f64,
    lon: f64,
    radius_m: f64,
}

impl Spot {
    /// With the distance from its point to the farthest corner of its box; without one, a guess by how
    /// large such a place is (Nominatim's rank: 4 country … 30 building).
    fn read(payload: &Value) -> Option<Self> {
        let (lat, lon) = (payload["lat"].as_f64()?, payload["lon"].as_f64()?);
        let corners: Vec<f64> =
            payload["bbox"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
        let radius = match corners[..] {
            [w, s, e, n] => [(s, w), (s, e), (n, w), (n, e)]
                .into_iter()
                .map(|corner| distance_m((lat, lon), corner))
                .fold(0.0, f64::max),
            _ => match payload["place_rank"].as_i64().unwrap_or(16) {
                i64::MIN..=4 => 1_000_000.0,
                5..=8 => 200_000.0,
                9..=12 => 50_000.0,
                13..=16 => 10_000.0,
                17..=25 => 2_000.0,
                _ => 200.0,
            },
        };
        Some(Self { lat, lon, radius_m: radius.clamp(100.0, 5_000_000.0) })
    }

    /// Whether a candidate is this very point.
    fn is_at(&self, geom: &Map<String, Value>) -> bool {
        let at = |n: usize| geom.get("coordinates").and_then(|c| c.get(n)).and_then(Value::as_f64);
        match (at(1), at(0)) {
            (Some(lat), Some(lon)) => distance_m((self.lat, self.lon), (lat, lon)) < 25.0,
            _ => false,
        }
    }
}

/// On a sphere, which is near enough for a radius.
fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la, lb) = (a.0.to_radians(), b.0.to_radians());
    let (dlat, dlon) = (lb - la, (b.1 - a.1).to_radians());
    let h = (dlat / 2.0).sin().powi(2) + la.cos() * lb.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6_371_000.0 * h.sqrt().min(1.0).asin()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo026_a_place_is_as_wide_as_the_geocoder_says() {
        let spot =
            Spot::read(&json!({"lat": 50.0, "lon": 20.0, "bbox": [19.9, 49.95, 20.1, 50.05]})).unwrap();
        assert!((8_000.0..10_000.0).contains(&spot.radius_m), "{spot:?}");
        let house = Spot::read(&json!({"lat": 50.0, "lon": 20.0, "place_rank": 30})).unwrap();
        assert!((house.radius_m - 200.0).abs() < 1.0 && Spot::read(&json!({"lat": 50.0})).is_none());
        let geom =
            |lon: f64| json!({"type": "Point", "coordinates": [lon, 50.0]}).as_object().unwrap().clone();
        assert!(house.is_at(&geom(20.0001)) && !house.is_at(&geom(20.01)));
        assert!(!house.is_at(
            &json!({"type": "Polygon", "coordinates": [[[20.0, 50.0]]]}).as_object().unwrap().clone()
        ));
    }

    #[test]
    fn ai009_the_tools_of_a_case_are_not_all_jobs() {
        assert!(is_data("application/ld+json") && !is_data("application/pdf"));
        assert!(!case::ALL.iter().any(|t| crate::rules::matches(t, &["geo_*", "inv_*"])));
    }
}
