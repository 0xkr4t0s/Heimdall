//! What a dossier's blocks show today, read from the case. The screen and the export are both made
//! from [`Now`], so what goes out is what the operator saw, and nothing else.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_evidence::FilesystemBlobStore;
use heimdall_explore::chains::{self, Found, Thing};
use heimdall_explore::check::check_view;
use heimdall_explore::links::LinkKind;
use heimdall_explore::query::{Find, Test, ValueTest};
use heimdall_explore::run::{self as explore, Asked};
use heimdall_explore::{Chains, ExploreError, Set, View};
use heimdall_ftm::{PropertyType, model};
use heimdall_graph::service::{clusters_of, roots_of};
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;
use heimdall_timeline::{MediaTimeline, case_timeline};
use serde::Serialize;
use sqlx::{Connection as _, PgConnection};

use super::block::{Block, Linked, MapView, OneEntity, OneItem, Show, Table, Timeline};
use crate::gather::{
    self, EntityRow, GEOLOCATION, GatherError, Item, Location, Source, StatementRow, locate,
};
use crate::run::ADAPTER;

/// Places drawn on one map.
pub const MAX_PLACES: usize = 500;
/// Media listed in one timeline.
pub const MAX_LISTED: usize = 200;

type Result<T, E = GatherError> = std::result::Result<T, E>;
/// What a block shows, or why it can't.
type Tried<T> = std::result::Result<T, Vec<FieldError>>;

/// An entity by name only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub id: String,
    pub schema: String,
    pub caption: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Value {
    /// Of a value that names an entity, that entity's id.
    pub text: String,
    pub entity: Option<Named>,
    pub sources: Vec<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prop {
    pub name: String,
    pub label: String,
    pub values: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityNow {
    #[serde(flatten)]
    pub is: Named,
    /// The schema as people read it.
    pub kind: String,
    /// Every property is shown, not a choice of them.
    pub whole: bool,
    pub props: Vec<Prop>,
    /// A confirmed location shown whole brings what it rests on.
    pub location: Option<Location>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Column {
    /// The property.
    pub name: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SetNow {
    pub heading: String,
    pub columns: Vec<Column>,
    pub rows: Vec<EntityNow>,
    /// All of the set, listed or not.
    pub total: i64,
}

/// One end or station of a chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Station {
    #[serde(flatten)]
    pub is: Named,
    pub kind: String,
}

/// A value of an entity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Said {
    pub entity: String,
    pub prop: String,
    pub value: String,
}

/// What links an entity of a chain to the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChainLink {
    /// `relation`, `property` or `value`, as in `heimdall-explore`.
    pub kind: &'static str,
    pub label: String,
    /// From the earlier to the later; None when it has no direction.
    pub forward: Option<bool>,
    /// The relationship's own entity, and what it says of itself.
    pub relation: Option<String>,
    pub props: Vec<Prop>,
    /// The value both hold, as each of them writes it.
    pub values: Vec<String>,
    pub sources: Vec<Source>,
    /// What of the case this gives away.
    #[serde(skip)]
    pub says: Vec<Said>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OneChain {
    pub things: Vec<Station>,
    /// What links each to the next; one shorter than `things`.
    pub links: Vec<Vec<ChainLink>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChainNow {
    pub heading: String,
    pub chains: Vec<OneChain>,
    /// Chains found, listed or not, and whether there are still more.
    pub total: usize,
    pub more: bool,
    /// Entities at each end, and in both: those are connected without a link.
    pub from: usize,
    pub to: usize,
    pub both: usize,
    pub in_both: Vec<Station>,
    /// Every chain of up to this many links was looked at.
    pub searched: usize,
    /// It wasn't all that was asked for.
    pub cut_short: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Place {
    #[serde(flatten)]
    pub is: Named,
    pub kind: String,
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy_m: Option<f64>,
    pub sources: Vec<Source>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MapNow {
    pub heading: String,
    pub places: Vec<Place>,
    /// Entities of the set with coordinates, drawn or not.
    pub total: i64,
    pub view: Option<[f64; 4]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemNow {
    pub item: Item,
    pub caption: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimelineNow {
    pub heading: String,
    pub items: Vec<MediaTimeline>,
    pub total: usize,
    /// Of the files named, those the case's timeline doesn't have any more.
    pub gone: Vec<String>,
}

/// What a block shows now.
#[derive(Debug, Clone, PartialEq)]
pub enum Now {
    Text(String),
    Entity(EntityNow),
    Set(SetNow),
    Chain(ChainNow),
    Map(MapNow),
    Evidence(ItemNow),
    Timeline(TimelineNow),
    /// It can't be shown, and why.
    Missing(String),
}

impl Now {
    /// Why an export can't have this block.
    pub fn problem(&self) -> Option<String> {
        match self {
            Self::Missing(why) => Some(why.clone()),
            Self::Timeline(t) if !t.gone.is_empty() => {
                Some(format!("{} is no longer on the case's timeline", t.gone.join(", ")))
            }
            _ => None,
        }
    }
}

/// Some entities of the case with their live statements, everything under the roots.
#[derive(Default)]
struct Held {
    roots: BTreeMap<String, String>,
    entities: HashMap<String, EntityRow>,
    statements: HashMap<String, Vec<StatementRow>>,
}

impl Held {
    /// The entity `id` stands for, when it is one of the case with something live to say.
    fn root(&self, id: &str) -> Option<&str> {
        let root = self.roots.get(id)?;
        (self.entities.contains_key(root) && self.statements.contains_key(root)).then_some(root)
    }

    fn named(&self, root: &str) -> Option<Named> {
        let row = self.entities.get(self.root(root)?)?;
        Some(Named { id: root.to_owned(), schema: row.schema.clone(), caption: row.caption.clone() })
    }
}

/// Reads `ids` with what they were merged into.
async fn hold(conn: &mut PgConnection, case_id: &str, ids: impl IntoIterator<Item = String>) -> Result<Held> {
    let mut roots = roots_of(conn, ids).await?;
    // A root is found by its own id too, which the caller may not have named.
    let own: Vec<String> = roots.values().cloned().collect();
    roots.extend(own.into_iter().map(|id| (id.clone(), id)));
    let clusters = clusters_of(conn, roots.values().cloned()).await?;
    let root_of: HashMap<&str, &str> = clusters
        .iter()
        .flat_map(|(root, members)| members.iter().map(move |member| (member.as_str(), root.as_str())))
        .collect();
    let wanted: Vec<String> = clusters.keys().cloned().collect();
    let entities = sqlx::query!(
        "SELECT id, schema, caption FROM graph.entity WHERE case_id = $1 AND id = ANY($2::varchar[])",
        case_id,
        &wanted,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| (r.id, EntityRow { schema: r.schema, caption: r.caption }))
    .collect();
    let members: Vec<String> = root_of.keys().map(|id| (*id).to_owned()).collect();
    let rows = sqlx::query!(
        "SELECT id, entity_id, prop, prop_type, value, origin, adapter, evidence_sha256, first_seen, \
                ai_status, ai_meta->>'model' AS model, ai_meta->>'quote' AS quote \
         FROM graph.statement \
         WHERE case_id = $1 AND entity_id = ANY($2::varchar[]) \
           AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') \
         ORDER BY id",
        case_id,
        &members,
    )
    .fetch_all(&mut *conn)
    .await?;
    let named = rows.iter().filter(|r| r.prop_type == PropertyType::Entity.name()).map(|r| r.value.clone());
    let targets = roots_of(conn, named).await?;
    let mut statements: HashMap<String, Vec<StatementRow>> = HashMap::new();
    for r in rows {
        let Some(root) = root_of.get(r.entity_id.as_str()).copied() else { continue };
        let value = if r.prop_type == PropertyType::Entity.name() {
            targets.get(&r.value).cloned().unwrap_or(r.value)
        } else {
            r.value
        };
        statements.entry(root.to_owned()).or_default().push(StatementRow {
            root: root.to_owned(),
            prop: r.prop,
            prop_type: r.prop_type,
            value,
            source: Source {
                statement_id: r.id,
                evidence_sha256: r.evidence_sha256,
                origin: r.origin,
                adapter: r.adapter,
                quote: r.ai_status.as_ref().and(r.quote),
                model: r.ai_status.map(|_| r.model.unwrap_or_else(|| "unknown model".to_owned())),
                first_seen: r.first_seen,
            },
        });
    }
    Ok(Held { roots, entities, statements })
}

/// The entities that `held` names in the properties `shown`, themselves by name only.
async fn targets(
    conn: &mut PgConnection,
    case_id: &str,
    held: &Held,
    shown: impl Fn(&str) -> bool,
) -> Result<Held> {
    let ids: BTreeSet<String> = held
        .statements
        .values()
        .flatten()
        .filter(|st| st.prop_type == PropertyType::Entity.name() && shown(&st.prop))
        .map(|st| st.value.clone())
        .collect();
    if ids.is_empty() { Ok(Held::default()) } else { hold(conn, case_id, ids).await }
}

/// The schema as people read it.
fn kind(schema: &str) -> String {
    model().get(schema).map_or_else(|| schema.to_owned(), |s| s.label.clone())
}

fn describe(held: &Held, targets: &Held, root: &str, only: Option<&[String]>) -> Option<EntityNow> {
    let is = held.named(root)?;
    let schema = model().get(&is.schema);
    // Featured properties first, then by label, as the report always had them; a choice in its order.
    let mut props: BTreeMap<(usize, String, String), Vec<Value>> = BTreeMap::new();
    for st in held.statements.get(root)? {
        let place = match only {
            Some(only) => match only.iter().position(|name| *name == st.prop) {
                Some(place) => place,
                None => continue,
            },
            None => {
                schema.and_then(|s| s.featured.iter().position(|name| *name == st.prop)).unwrap_or(usize::MAX)
            }
        };
        let entity = if st.prop_type == PropertyType::Entity.name() {
            // A merge can leave an entity naming itself; one only a model proposed isn't there yet.
            match targets.named(&st.value).filter(|target| target.id != root) {
                Some(target) => Some(target),
                None => continue,
            }
        } else {
            None
        };
        let label = schema.and_then(|s| s.get(&st.prop)).map_or_else(|| st.prop.clone(), |p| p.label.clone());
        let values = props.entry((place, label, st.prop.clone())).or_default();
        match values.iter_mut().find(|v| v.text == st.value) {
            Some(value) => value.sources.push(st.source.clone()),
            None => values.push(Value { text: st.value.clone(), entity, sources: vec![st.source.clone()] }),
        }
    }
    let props = props.into_iter().map(|((_, label, name), values)| Prop { name, label, values }).collect();
    Some(EntityNow { kind: kind(&is.schema), is, whole: only.is_none(), props, location: None })
}

/// What an [`ExploreError`] is to a block: the database failing is no fault of it.
fn cant(error: ExploreError, loc: &[LocPart]) -> Result<Vec<FieldError>> {
    match error {
        ExploreError::Invalid(errors) => Ok(errors),
        ExploreError::Database(e) => Err(e.into()),
        ExploreError::Audit(e) => Err(e.into()),
        other => Ok(vec![FieldError { loc: loc.to_vec(), msg: other.to_string() }]),
    }
}

/// Reads blocks of one case, on one connection inside the caller's snapshot.
pub struct Reader<'a> {
    pub conn: &'a mut PgConnection,
    pub store: &'a FilesystemBlobStore,
    pub case_id: &'a str,
    timeline: Option<Vec<MediaTimeline>>,
}

impl<'a> Reader<'a> {
    pub fn new(conn: &'a mut PgConnection, store: &'a FilesystemBlobStore, case_id: &'a str) -> Self {
        Self { conn, store, case_id, timeline: None }
    }

    /// What the block shows now. One that can't be shown says why; the others go on.
    pub async fn now(&mut self, block: &Block) -> Result<Now> {
        Ok(match self.read(&block.show, &[]).await? {
            Ok(now) => now,
            Err(errors) => Now::Missing(errors.into_iter().map(|e| e.msg).collect::<Vec<_>>().join("; ")),
        })
    }

    /// The same for a block being put in: `loc` is where the request has it.
    pub async fn read(&mut self, show: &Show, loc: &[LocPart]) -> Result<Tried<Now>> {
        Ok(match show {
            Show::Text(x) => Ok(Now::Text(x.text.clone())),
            Show::Entity(x) => self.entity(x, loc).await?.map(Now::Entity),
            Show::Set(x) => self.set(x, loc).await?.map(Now::Set),
            Show::Chain(x) => self.chain(x, loc).await?.map(Now::Chain),
            Show::Map(x) => self.map(x, loc).await?.map(Now::Map),
            Show::Evidence(x) => self.item(x, loc).await?.map(Now::Evidence),
            Show::Timeline(x) => self.media(x, loc).await?.map(Now::Timeline),
        })
    }

    async fn entity(&mut self, x: &OneEntity, loc: &[LocPart]) -> Result<Tried<EntityNow>> {
        let at = |field: &str| loc.iter().cloned().chain([field.into()]).collect::<Vec<_>>();
        if let Some(props) = &x.props {
            let view = View { columns: props.clone(), sort: Vec::new() };
            if let Err(errors) = check_view(&view, &loc.to_vec()) {
                // It speaks of columns; here they are `props`.
                let named = errors.into_iter().map(|e| {
                    let rest = e.loc.into_iter().skip(loc.len() + 1);
                    FieldError { loc: at("props").into_iter().chain(rest).collect(), msg: e.msg }
                });
                return Ok(Err(named.collect()));
            }
        }
        let held = hold(self.conn, self.case_id, [x.entity.clone()]).await?;
        let Some(root) = held.root(&x.entity).map(str::to_owned) else {
            let msg = "this entity is not in the case, or nothing is left that says anything about it";
            return Ok(Err(vec![FieldError { loc: at("entity"), msg: msg.to_owned() }]));
        };
        let only = x.props.as_deref();
        let shown = |prop: &str| only.is_none_or(|only| only.iter().any(|name| name == prop));
        let targets = targets(self.conn, self.case_id, &held, shown).await?;
        let Some(mut entity) = describe(&held, &targets, &root, only) else {
            return Err(GatherError::Database(sqlx::Error::RowNotFound));
        };
        if entity.whole && entity.is.schema == GEOLOCATION {
            let rows: Vec<&StatementRow> = held.statements.get(&root).into_iter().flatten().collect();
            let cited: BTreeSet<String> =
                rows.iter().filter_map(|st| st.source.evidence_sha256.clone()).collect();
            let cited: Vec<String> = cited.into_iter().collect();
            let items = gather::read_items(self.conn, self.case_id, Some(&cited)).await?;
            let named: BTreeSet<String> =
                targets.roots.values().filter(|id| targets.root(id).is_some()).cloned().collect();
            match locate(self.store, &root, &rows, &items, &named) {
                Ok(location) => entity.location = Some(location),
                Err(GatherError::Evidence(msg)) => {
                    return Ok(Err(vec![FieldError { loc: loc.to_vec(), msg }]));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(Ok(entity))
    }

    /// Asks one question of the graph. It has a savepoint of its own, so that one that takes too long
    /// doesn't take the rest of the dossier with it.
    async fn ask(
        &mut self,
        set: &Set,
        view: &View,
        limit: usize,
        loc: &[LocPart],
    ) -> Result<Tried<(Vec<String>, i64)>> {
        let mut inside = self.conn.begin().await?;
        let scope = Some(vec![self.case_id.to_owned()]);
        let in_set: Vec<LocPart> = loc.iter().cloned().chain(["set".into()]).collect();
        let answer = async {
            check_view(view, &loc.to_vec()).map_err(ExploreError::Invalid)?;
            explore::tune(&mut inside).await?;
            let asked = Asked::new(&mut inside, set, &in_set, scope).await?;
            // The values are read as every other block's are.
            let order = View { columns: Vec::new(), sort: view.sort.clone() };
            explore::page(&mut inside, &asked, &order, limit, None).await
        }
        .await;
        // It wrote nothing, and the limits it was asked under end with it.
        inside.rollback().await?;
        match answer {
            Ok(page) => Ok(Ok((page.items.into_iter().map(|item| item.id).collect(), page.total))),
            Err(e) => Ok(Err(cant(e, &in_set)?)),
        }
    }

    async fn set(&mut self, x: &Table, loc: &[LocPart]) -> Result<Tried<SetNow>> {
        let view = View { columns: x.columns.clone(), sort: x.sort.clone() };
        let (ids, total) = match self.ask(&x.set, &view, x.limit, loc).await? {
            Ok(found) => found,
            Err(errors) => return Ok(Err(errors)),
        };
        let held = hold(self.conn, self.case_id, ids.iter().cloned()).await?;
        let targets =
            targets(self.conn, self.case_id, &held, |prop| x.columns.iter().any(|c| c == prop)).await?;
        let rows: Vec<EntityNow> =
            ids.iter().filter_map(|id| describe(&held, &targets, id, Some(&x.columns))).collect();
        let label = |name: &String| {
            let shown = rows.iter().find_map(|row| model().get(&row.is.schema)?.get(name));
            let any = || model().schemata().find_map(|schema| schema.get(name));
            shown.or_else(any).map_or_else(|| name.clone(), |property| property.label.clone())
        };
        let columns =
            x.columns.iter().map(|name| Column { name: name.clone(), label: label(name) }).collect();
        Ok(Ok(SetNow { heading: x.heading.clone(), columns, rows, total }))
    }

    async fn chain(&mut self, x: &Linked, loc: &[LocPart]) -> Result<Tried<ChainNow>> {
        let at: Vec<LocPart> = loc.iter().cloned().chain(["chains".into()]).collect();
        // A match with another case would say what that case holds, and finding it takes the longest.
        let query = Chains { across: false, ..x.chains.clone() };
        let scope = Some(vec![self.case_id.to_owned()]);
        let mut inside = self.conn.begin().await?;
        let answer = async {
            explore::tune(&mut inside).await?;
            chains::chains(&mut inside, &query, &at, scope).await
        }
        .await;
        inside.rollback().await?;
        let found = match answer {
            Ok(found) => found,
            Err(e) => return Ok(Err(cant(e, &at)?)),
        };
        let things = found.chains.iter().flat_map(|chain| &chain.things).map(|thing| thing.id.clone());
        let links = found.chains.iter().flat_map(|chain| chain.links.iter().flatten());
        let ids: BTreeSet<String> = things.chain(links.filter_map(|link| link.relation.clone())).collect();
        let held = hold(self.conn, self.case_id, ids).await?;
        Ok(Ok(linked(x.heading.clone(), found, &held)))
    }

    async fn map(&mut self, x: &MapView, loc: &[LocPart]) -> Result<Tried<MapNow>> {
        let has = |prop: &str| {
            Test::Value(Box::new(ValueTest { props: vec![prop.to_owned()], ..ValueTest::default() }))
        };
        // Asked for on its own first, so that an error stands where the operator's set does.
        let placed = Set::Find(Find {
            tests: vec![Test::In(x.set.clone()), has("latitude"), has("longitude")],
            ..Find::default()
        });
        let (ids, total) = match self.ask(&placed, &View::default(), MAX_PLACES, loc).await? {
            Ok(found) => found,
            Err(mut errors) => {
                // `set`, then the way into the question above: find, where, 0, in.
                for error in &mut errors {
                    let own = loc.len() + 1;
                    if error.loc.len() >= own + 4 {
                        error.loc.drain(own..own + 4);
                    }
                }
                return Ok(Err(errors));
            }
        };
        let held = hold(self.conn, self.case_id, ids.iter().cloned()).await?;
        let mut places: Vec<Place> = ids.iter().filter_map(|id| place(&held, id)).collect();
        let unread = i64::try_from(ids.len() - places.len()).unwrap_or(0);
        if let Some(view) = x.view {
            places.retain(|p| within(view, p.latitude, p.longitude));
        }
        Ok(Ok(MapNow { heading: x.heading.clone(), places, total: total - unread, view: x.view }))
    }

    async fn item(&mut self, x: &OneItem, loc: &[LocPart]) -> Result<Tried<ItemNow>> {
        let found =
            gather::read_items(self.conn, self.case_id, Some(std::slice::from_ref(&x.sha256))).await?;
        let msg = match found.into_values().next() {
            None => "this file is not evidence of the case",
            Some(item) if item.deleted_at.is_some() => "this file was deleted from the case",
            Some(item) if item.adapter.as_deref() == Some(ADAPTER) => "this is a file of an earlier export",
            Some(item) => return Ok(Ok(ItemNow { item, caption: x.caption.clone() })),
        };
        let loc = loc.iter().cloned().chain(["sha256".into()]).collect();
        Ok(Err(vec![FieldError { loc, msg: msg.to_owned() }]))
    }

    async fn media(&mut self, x: &Timeline, loc: &[LocPart]) -> Result<Tried<TimelineNow>> {
        let all = match self.timeline.take() {
            Some(all) => all,
            None => case_timeline(self.conn, self.case_id).await?.unwrap_or_default(),
        };
        let all = self.timeline.insert(all);
        let chosen: Vec<&MediaTimeline> =
            all.iter().filter(|m| x.media.as_ref().is_none_or(|media| media.contains(&m.sha256))).collect();
        let gone: Vec<String> = x
            .media
            .iter()
            .flatten()
            .filter(|sha256| !chosen.iter().any(|m| m.sha256 == **sha256))
            .cloned()
            .collect();
        if chosen.is_empty() && !gone.is_empty() {
            let loc = loc.iter().cloned().chain(["media".into()]).collect();
            let msg = "none of these files is an image or video on the case's timeline".to_owned();
            return Ok(Err(vec![FieldError { loc, msg }]));
        }
        Ok(Ok(TimelineNow {
            heading: x.heading.clone(),
            total: chosen.len(),
            items: chosen.into_iter().take(MAX_LISTED).cloned().collect(),
            gone,
        }))
    }
}

/// The chains found, with the values and sources of `held`.
fn linked(heading: String, found: Found, held: &Held) -> ChainNow {
    let by_id: HashMap<i64, &StatementRow> =
        held.statements.values().flatten().map(|st| (st.source.statement_id, st)).collect();
    let station = |thing: Thing| Station {
        kind: kind(&thing.schema),
        is: Named { id: thing.id, schema: thing.schema, caption: thing.caption },
    };
    let chain = |chain: chains::Chain| {
        let ends: Vec<[String; 2]> =
            chain.things.windows(2).map(|two| [two[0].id.clone(), two[1].id.clone()]).collect();
        let link = |link: heimdall_explore::links::Link, ends: &[String; 2]| {
            // A relationship can have more ends than these two, and they aren't shown.
            let shown: Vec<&StatementRow> = link
                .statements
                .iter()
                .filter_map(|id| by_id.get(id).copied())
                .filter(|st| st.prop_type != PropertyType::Entity.name() || ends.contains(&st.value))
                .collect();
            let mut values: Vec<String> = Vec::new();
            if link.kind == LinkKind::Value {
                for st in &shown {
                    if !values.contains(&st.value) {
                        values.push(st.value.clone());
                    }
                }
            }
            let own = link.relation.as_deref().and_then(|id| describe(held, &Held::default(), id, None));
            ChainLink {
                kind: link.kind.name(),
                label: link.label,
                forward: link.forward,
                relation: link.relation,
                props: own.map(|own| own.props).unwrap_or_default(),
                values,
                sources: shown.iter().map(|st| st.source.clone()).collect(),
                says: shown
                    .iter()
                    .map(|st| Said {
                        entity: st.root.clone(),
                        prop: st.prop.clone(),
                        value: st.value.clone(),
                    })
                    .collect(),
            }
        };
        let links = chain
            .links
            .into_iter()
            .zip(&ends)
            .map(|(links, ends)| links.into_iter().map(|one| link(one, ends)).collect())
            .collect();
        OneChain { things: chain.things.into_iter().map(station).collect(), links }
    };
    ChainNow {
        heading,
        chains: found.chains.into_iter().map(chain).collect(),
        total: found.total,
        more: found.more,
        from: found.from,
        to: found.to,
        both: found.both,
        in_both: found.in_both.into_iter().map(station).collect(),
        searched: found.searched,
        cut_short: found.stopped.is_some(),
    }
}

/// Where an entity is: its newest coordinates, if they are ones.
fn place(held: &Held, id: &str) -> Option<Place> {
    let is = held.named(id)?;
    let rows = held.statements.get(id)?;
    let newest = |prop: &str, limit: f64| {
        let st = rows.iter().rev().find(|st| st.prop == prop)?;
        let value: f64 = st.value.trim().parse().ok()?;
        (value.is_finite() && value.abs() <= limit).then_some((value, &st.source))
    };
    let (latitude, by) = newest("latitude", 90.0)?;
    let (longitude, also) = newest("longitude", 180.0)?;
    let accuracy_m = newest("accuracyM", 20_000_000.0).map(|(m, _)| m).filter(|m| *m > 0.0);
    let mut sources = vec![by.clone()];
    if also != by {
        sources.push(also.clone());
    }
    Some(Place { kind: kind(&is.schema), is, latitude, longitude, accuracy_m, sources })
}

fn within([west, south, east, north]: [f64; 4], latitude: f64, longitude: f64) -> bool {
    let across = if west <= east {
        (west..=east).contains(&longitude)
    } else {
        longitude >= west || longitude <= east
    };
    across && (south..=north).contains(&latitude)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_can_lie_across_the_antimeridian() {
        let pacific = [170.0, -20.0, -170.0, 20.0];
        assert!(within(pacific, 0.0, 175.0) && within(pacific, 0.0, -175.0));
        assert!(!within(pacific, 0.0, 0.0) && !within(pacific, 30.0, 175.0));
        assert!(within([-10.0, 40.0, 10.0, 60.0], 48.0, 2.0));
    }
}
