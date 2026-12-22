//! The people and companies of a case against the loaded collections.
//!
//! Postgres finds the candidates: rows that share an identifier, the whole name, or the keys of two
//! of its words ([`crate::names`]). [`crate::score`] then compares each in full.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_ftm::{PropertyType, model};
use heimdall_graph::GraphError;
use heimdall_graph::service::{clusters_of, root_of};
use serde::Serialize;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::Result;
use crate::load::{NAME_PROPS, WEAK_NAME_PROPS, kind_of};
use crate::names::{Kind, Name, word_keys};
use crate::score::{Adjustment, NameFit, Profile, fit, identifier};

/// Matches given for one entity asked about by itself, and for each entity of a case.
pub const MAX_MATCHES: usize = 25;
pub(crate) const MAX_CASE_MATCHES: usize = 3;
/// People and companies of a case one screening looks at, the last changed first.
pub const MAX_CASE_ENTITIES: usize = 300;
/// Rows compared for one entity; a name of very common words has more that share two of them.
pub(crate) const MAX_CANDIDATES: i64 = 5000;
/// Designations given with a match.
const MAX_LISTINGS: usize = 20;
/// Names of an entity, and words of a name, that candidates are looked up by.
const MAX_NAMES: usize = 20;
const MAX_WORDS: usize = 6;

/// A loaded collection.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dataset {
    pub name: String,
    pub title: String,
    pub version: String,
    pub entities: i64,
    #[serde(serialize_with = "heimdall_graph::routes::output::time")]
    pub loaded_at: OffsetDateTime,
    /// When OpenSanctions was last found to have nothing newer.
    #[serde(serialize_with = "heimdall_graph::routes::output::time")]
    pub checked_at: OffsetDateTime,
    /// Why the last refresh failed; the older data stays in use.
    pub last_error: Option<String>,
}

/// One designation of a listed entity.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Listing {
    pub authority: Option<String>,
    pub program: Option<String>,
    pub reason: Option<String>,
    pub status: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub source_url: Option<String>,
}

/// A listed person or organisation that may be the one in the case.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Match {
    /// OpenSanctions' id.
    pub id: String,
    pub schema: String,
    pub caption: String,
    /// 0 to 1.
    pub score: f64,
    pub name: Option<NameFit>,
    /// Identifiers both have.
    pub identifiers: Vec<String>,
    pub adjustments: Vec<Adjustment>,
    /// Why it is listed: FollowTheMoney risk topics such as `sanction` and `role.pep`.
    pub topics: Vec<String>,
    pub countries: Vec<String>,
    pub birth_dates: Vec<String>,
    pub positions: Vec<String>,
    /// The loaded collections it is in, and the source lists behind them.
    pub datasets: Vec<String>,
    pub sources: Vec<String>,
    pub listings: Vec<Listing>,
}

/// What was found for one entity.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Screening {
    /// Best first, at most as many as were asked for.
    pub matches: Vec<Match>,
    /// All that reach the score.
    pub total: usize,
    /// More listed names were similar than are compared.
    pub cut_short: bool,
}

/// An entity of a case, as a screening names it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Subject {
    pub id: String,
    pub schema: String,
    pub caption: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Screened {
    pub entity: Subject,
    pub screening: Screening,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaseScreening {
    /// The entities with a match, the best match first.
    pub items: Vec<Screened>,
    /// People and companies looked at, of so many in the case.
    pub screened: usize,
    pub total: usize,
}

/// The loaded collections, by name.
pub async fn datasets(conn: &mut PgConnection) -> Result<Vec<Dataset>> {
    Ok(sqlx::query_as!(
        Dataset,
        "SELECT name, title, version, entities, loaded_at, checked_at, last_error FROM sanctions.dataset ORDER BY name"
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// The schemata of people and organisations.
pub(crate) fn screened_schemata() -> Vec<String> {
    model().schemata().filter(|s| kind_of(s).is_some()).map(|s| s.name.clone()).collect()
}

/// The entity (or the one it was merged into) and its case.
pub(crate) async fn subject(conn: &mut PgConnection, entity_id: &str) -> Result<(Subject, String)> {
    let root = root_of(conn, entity_id).await?;
    let row = sqlx::query!("SELECT id, schema, caption, case_id FROM graph.entity WHERE id = $1", root)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| GraphError::new(404, "entity not found"))?;
    Ok((Subject { id: row.id, schema: row.schema, caption: row.caption }, row.case_id))
}

/// One entity (or the one it was merged into) against the lists. `None` when it is something
/// that isn't screened, such as a domain.
pub async fn screen_entity(
    conn: &mut PgConnection,
    entity_id: &str,
    min_score: f64,
) -> Result<Option<Screened>> {
    let entity = subject(conn, entity_id).await?.0;
    let mut profiles = profiles(conn, std::slice::from_ref(&entity)).await?;
    let Some(profile) = profiles.remove(&entity.id) else { return Ok(None) };
    let screening = screen(conn, &entity.schema, &profile, min_score, MAX_MATCHES).await?;
    Ok(Some(Screened { entity, screening }))
}

/// Every person and company of the case against the lists; `None` when there is no such case. Without
/// a loaded collection (`loaded`) nobody is screened.
pub async fn screen_case(
    conn: &mut PgConnection,
    case_id: &str,
    min_score: f64,
    loaded: bool,
) -> Result<Option<CaseScreening>> {
    let Some(mut entities) = case_entities(conn, case_id).await? else { return Ok(None) };
    let mut out = CaseScreening { total: entities.len(), ..CaseScreening::default() };
    entities.truncate(if loaded { MAX_CASE_ENTITIES } else { 0 });
    out.screened = entities.len();
    let profiles = profiles(conn, &entities).await?;
    for entity in entities {
        let Some(profile) = profiles.get(&entity.id) else { continue };
        let screening = screen(conn, &entity.schema, profile, min_score, MAX_CASE_MATCHES).await?;
        if !screening.matches.is_empty() {
            out.items.push(Screened { entity, screening });
        }
    }
    let best = |s: &Screened| s.screening.matches.first().map_or(0.0, |m| m.score);
    out.items.sort_by(|a, b| {
        best(b)
            .total_cmp(&best(a))
            .then_with(|| (&a.entity.caption, &a.entity.id).cmp(&(&b.entity.caption, &b.entity.id)))
    });
    Ok(Some(out))
}

/// The people and organisations of a case, the last changed first; `None` when there is no such case.
pub(crate) async fn case_entities(conn: &mut PgConnection, case_id: &str) -> Result<Option<Vec<Subject>>> {
    if sqlx::query_scalar!("SELECT id FROM core.case WHERE id = $1", case_id)
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    // As the entity list has them: without those merged away or known only from AI proposals.
    let entities = sqlx::query_as!(
        Subject,
        "SELECT e.id, e.schema, e.caption FROM graph.entity e \
         WHERE e.case_id = $1 AND e.merged_into IS NULL AND e.schema = ANY($2::varchar[]) \
           AND EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL \
                       AND (st.ai_status IS NULL OR st.ai_status = 'accepted')) \
         ORDER BY e.updated_at DESC, e.id",
        case_id,
        &screened_schemata(),
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(Some(entities))
}

/// What the entities (roots) say about themselves, merged ones included: live values, and of the
/// AI's proposals only the accepted ones. Entities of other kinds are left out.
pub(crate) async fn profiles(
    conn: &mut PgConnection,
    entities: &[Subject],
) -> Result<HashMap<String, Profile>> {
    let mut out: HashMap<String, Profile> = HashMap::new();
    for entity in entities {
        if let Some(kind) = model().get(&entity.schema).and_then(kind_of) {
            out.insert(
                entity.id.clone(),
                Profile {
                    kind,
                    names: Vec::new(),
                    weak_names: Vec::new(),
                    identifiers: BTreeSet::new(),
                    birth_dates: Vec::new(),
                    countries: BTreeSet::new(),
                    genders: BTreeSet::new(),
                },
            );
        }
    }
    let clusters = clusters_of(conn, out.keys().cloned().collect::<Vec<_>>()).await?;
    let root_of: HashMap<&str, &str> = clusters
        .iter()
        .flat_map(|(root, members)| members.iter().map(move |m| (m.as_str(), root.as_str())))
        .collect();
    let members: Vec<String> = root_of.keys().map(|m| (*m).to_owned()).collect();
    let rows = sqlx::query!(
        "SELECT DISTINCT entity_id, prop, prop_type, value FROM graph.statement \
         WHERE entity_id = ANY($1::varchar[]) AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') \
           AND prop_type IN ('name', 'identifier', 'country', 'gender', 'date') \
         ORDER BY entity_id, prop, value",
        &members,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let Some(profile) = root_of.get(row.entity_id.as_str()).and_then(|root| out.get_mut(*root)) else {
            continue;
        };
        let prop = row.prop.as_str();
        match PropertyType::from_name(&row.prop_type) {
            Some(PropertyType::Name) => {
                let into = if NAME_PROPS.contains(&prop) {
                    &mut profile.names
                } else if WEAK_NAME_PROPS.contains(&prop) {
                    &mut profile.weak_names
                } else {
                    continue;
                };
                if into.len() < MAX_NAMES && !into.iter().any(|n| n.original == row.value) {
                    into.push(Name::new(&row.value, profile.kind));
                }
            }
            Some(PropertyType::Identifier) => profile.identifiers.extend(identifier(&row.value)),
            Some(PropertyType::Country) => {
                profile.countries.insert(row.value.to_lowercase());
            }
            Some(PropertyType::Gender) => {
                profile.genders.insert(row.value.to_lowercase());
            }
            Some(PropertyType::Date) if prop == "birthDate" => profile.birth_dates.push(row.value),
            _ => {}
        }
    }
    Ok(out)
}

/// What the candidates of a profile are looked up by.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Lookup {
    /// Any one of these is enough: the whole name, or a name of one word by its sound.
    pub any: Vec<String>,
    /// One key of each side is needed; the keys of a side are joined by a space, which no key has.
    pub left: Vec<String>,
    pub right: Vec<String>,
}

pub(crate) fn lookup(profile: &Profile) -> Lookup {
    let mut any = BTreeSet::new();
    let mut pairs = BTreeSet::new();
    for name in profile.names.iter().chain(&profile.weak_names) {
        if !name.joined.is_empty() {
            any.insert(name.joined_key());
        }
    }
    for name in &profile.names {
        // The telling words first, then the longer ones: a long name is found by a few of its words.
        let mut words: Vec<_> = name.words.iter().collect();
        words.sort_by_key(|w| (w.weight < 1.0, std::cmp::Reverse(w.text.chars().count()), w.text.clone()));
        words.dedup_by(|a, b| a.text == b.text);
        words.truncate(MAX_WORDS);
        if let [only] = words.as_slice()
            && profile.kind == Kind::Organisation
        {
            any.extend(word_keys(only).into_iter().filter(|k| !k.starts_with('^')));
        }
        for (i, a) in words.iter().enumerate() {
            for b in &words[i + 1..] {
                let (a, b) = (word_keys(a).join(" "), word_keys(b).join(" "));
                pairs.insert(if a <= b { (a, b) } else { (b, a) });
            }
        }
    }
    let (left, right) = pairs.into_iter().unzip();
    Lookup { any: any.into_iter().collect(), left, right }
}

/// The schemata an entity is compared with. A person is never a company; an entity that is only known to
/// be one or the other fits both.
pub(crate) fn comparable(schema: &str, mine: Kind) -> Vec<String> {
    let any_kind = schema == "LegalEntity";
    model()
        .schemata()
        .filter(|s| kind_of(s).is_some_and(|kind| any_kind || kind == mine || s.name == "LegalEntity"))
        .map(|s| s.name.clone())
        .collect()
}

/// A listed entity while it is compared: its rows in the collections put together.
struct Listed {
    schema: String,
    caption: String,
    names: Vec<String>,
    weak_names: Vec<String>,
    birth_dates: Vec<String>,
    countries: BTreeSet<String>,
    genders: BTreeSet<String>,
    topics: BTreeSet<String>,
    positions: Vec<String>,
    datasets: BTreeSet<String>,
    sources: BTreeSet<String>,
    identifiers: BTreeSet<String>,
}

fn add(into: &mut Vec<String>, values: Vec<String>) {
    for value in values {
        if !into.contains(&value) {
            into.push(value);
        }
    }
}

async fn screen(
    conn: &mut PgConnection,
    schema: &str,
    mine: &Profile,
    min_score: f64,
    limit: usize,
) -> Result<Screening> {
    let keys = lookup(mine);
    let identifiers: Vec<String> = mine.identifiers.iter().cloned().collect();
    if keys.any.is_empty() && identifiers.is_empty() {
        return Ok(Screening::default());
    }
    let schemata = comparable(schema, mine.kind);
    // The sure hits have a limit of their own, so that common words can't crowd them out.
    let rows = sqlx::query!(
        r#"WITH sure AS (
               SELECT dataset, id FROM sanctions.entity
               WHERE (name_keys && $1::text[] OR identifiers && $2::text[]) AND schema = ANY($5::text[])
               LIMIT $6
           ), alike AS (
               SELECT DISTINCT e.dataset, e.id
               FROM unnest($3::text[], $4::text[]) AS pair(a, b)
               CROSS JOIN LATERAL (
                   SELECT dataset, id FROM sanctions.entity
                   WHERE name_keys && string_to_array(pair.a, ' ') AND name_keys && string_to_array(pair.b, ' ')
                     AND schema = ANY($5::text[])
                   LIMIT $6
               ) e
               LIMIT $6
           ), hit AS (SELECT dataset, id FROM sure UNION SELECT dataset, id FROM alike)
           SELECT e.dataset, e.id, e.schema, e.caption, e.names, e.weak_names, e.birth_dates, e.countries, e.genders,
                  e.topics, e.positions, e.sources, e.identifiers
           FROM hit JOIN sanctions.entity e USING (dataset, id)
           ORDER BY e.dataset DESC, e.id"#,
        &keys.any,
        &identifiers,
        &keys.left,
        &keys.right,
        &schemata,
        MAX_CANDIDATES,
    )
    .fetch_all(&mut *conn)
    .await?;
    let cut_short = i64::try_from(rows.len()).unwrap_or(i64::MAX) >= MAX_CANDIDATES;

    // `sanctions` before `peps`: the caption is the first one's.
    let mut listed: BTreeMap<String, Listed> = BTreeMap::new();
    for row in rows {
        let entry = listed.entry(row.id).or_insert_with(|| Listed {
            schema: row.schema,
            caption: row.caption,
            names: Vec::new(),
            weak_names: Vec::new(),
            birth_dates: Vec::new(),
            countries: BTreeSet::new(),
            genders: BTreeSet::new(),
            topics: BTreeSet::new(),
            positions: Vec::new(),
            datasets: BTreeSet::new(),
            sources: BTreeSet::new(),
            identifiers: BTreeSet::new(),
        });
        add(&mut entry.names, row.names);
        add(&mut entry.weak_names, row.weak_names);
        add(&mut entry.birth_dates, row.birth_dates);
        add(&mut entry.positions, row.positions);
        entry.countries.extend(row.countries);
        entry.genders.extend(row.genders);
        entry.topics.extend(row.topics);
        entry.sources.extend(row.sources);
        entry.identifiers.extend(row.identifiers);
        entry.datasets.insert(row.dataset);
    }

    let mut matches: Vec<Match> = Vec::new();
    for (id, l) in listed {
        let names = |names: &[String]| names.iter().map(|n| Name::new(n, mine.kind)).collect();
        let theirs = Profile {
            kind: mine.kind,
            names: names(&l.names),
            weak_names: names(&l.weak_names),
            identifiers: l.identifiers,
            birth_dates: l.birth_dates,
            countries: l.countries,
            genders: l.genders,
        };
        let Some(found) = fit(mine, &theirs).filter(|f| f.score >= min_score) else { continue };
        matches.push(Match {
            id,
            schema: l.schema,
            caption: l.caption,
            score: found.score,
            name: found.name,
            identifiers: found.identifiers,
            adjustments: found.adjustments,
            topics: l.topics.into_iter().collect(),
            countries: theirs.countries.into_iter().collect(),
            birth_dates: theirs.birth_dates,
            positions: l.positions,
            datasets: l.datasets.into_iter().collect(),
            sources: l.sources.into_iter().collect(),
            listings: Vec::new(),
        });
    }
    matches.sort_by(|a, b| {
        b.score.total_cmp(&a.score).then_with(|| (&a.caption, &a.id).cmp(&(&b.caption, &b.id)))
    });
    let total = matches.len();
    matches.truncate(limit);
    add_listings(conn, &mut matches).await?;
    Ok(Screening { matches, total, cut_short })
}

/// The designations of the matches, the newest first. One in both collections is given once.
async fn add_listings(conn: &mut PgConnection, matches: &mut [Match]) -> Result<()> {
    if matches.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = matches.iter().map(|m| m.id.clone()).collect();
    let rows = sqlx::query!(
        r#"SELECT DISTINCT ON (l.entity_id, l.id) l.entity_id, l.id, l.authority, l.program, l.reason, l.status,
                  l.start_date, l.end_date, l.source_url
           FROM sanctions.listing l JOIN sanctions.dataset d ON d.name = l.dataset
           WHERE l.entity_id = ANY($1::varchar[])
           ORDER BY l.entity_id, l.id, l.dataset DESC"#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        if let Some(found) = matches.iter_mut().find(|m| m.id == row.entity_id) {
            found.listings.push(Listing {
                authority: row.authority,
                program: row.program,
                reason: row.reason,
                status: row.status,
                start_date: row.start_date,
                end_date: row.end_date,
                source_url: row.source_url,
            });
        }
    }
    for found in matches {
        found.listings.sort_by(|a, b| (&b.start_date, &a.authority).cmp(&(&a.start_date, &b.authority)));
        found.listings.truncate(MAX_LISTINGS);
    }
    Ok(())
}
