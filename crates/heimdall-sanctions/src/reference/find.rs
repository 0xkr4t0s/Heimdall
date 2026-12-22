//! The people and organisations of a case against the shelf. Candidates and scores are those of the
//! sanctions screening ([`crate::screen`], [`crate::score`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use heimdall_ftm::{PropertyType, Props, model};
use heimdall_graph::imports::id_under_source;
use heimdall_graph::service::roots_of;
use serde::Serialize;
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::{Properties, first, page, read_properties};
use crate::Result;
use crate::load::{NAME_PROPS, WEAK_NAME_PROPS};
use crate::names::Name;
use crate::score::{Adjustment, NameFit, Profile, fit};
use crate::screen::{
    MAX_CANDIDATES, MAX_CASE_ENTITIES, MAX_CASE_MATCHES, MAX_MATCHES, Subject, case_entities, comparable,
    lookup, profiles, subject,
};

/// Links shown with a match.
const MAX_LINKS: i64 = 10;

/// A loaded dataset.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dataset {
    #[serde(skip)]
    pub id: i16,
    pub name: String,
    pub title: String,
    pub publisher: Option<String>,
    pub version: String,
    /// The day this edition was published.
    pub published_on: Option<String>,
    #[serde(skip)]
    pub file_url: String,
    pub records: i64,
    pub links: i64,
    #[serde(serialize_with = "heimdall_graph::routes::output::time")]
    pub loaded_at: OffsetDateTime,
    /// When the publisher was last found to have nothing newer.
    #[serde(serialize_with = "heimdall_graph::routes::output::time")]
    pub checked_at: OffsetDateTime,
    /// Why the last refresh failed; the older edition stays in use.
    pub last_error: Option<String>,
}

/// The record at the other end of a link.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Other {
    pub id: String,
    pub schema: String,
    pub caption: String,
    pub source_url: Option<String>,
}

/// What the dataset says between the match and other records.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Link {
    pub schema: String,
    /// The dataset's words for it, or else FollowTheMoney's name of the relationship.
    pub label: String,
    /// The match is what the relationship starts from: the owner, the director.
    pub outgoing: bool,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub others: Vec<Other>,
}

/// A record that may be the person or organisation of the case.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Match {
    pub dataset: String,
    /// The dataset's id of it.
    pub id: String,
    pub schema: String,
    pub caption: String,
    /// 0 to 1.
    pub score: f64,
    pub name: Option<NameFit>,
    /// Identifiers both have.
    pub identifiers: Vec<String>,
    pub adjustments: Vec<Adjustment>,
    pub properties: Properties,
    /// Its page at the publisher.
    pub source_url: Option<String>,
    pub links: Vec<Link>,
    pub links_total: i64,
    /// The entity it is in the case, when it was added.
    pub in_case: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Search {
    /// Best first, at most as many as were asked for.
    pub matches: Vec<Match>,
    /// All that reach the score.
    pub total: usize,
    /// More names were similar than are compared.
    pub cut_short: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Searched {
    pub entity: Subject,
    pub search: Search,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaseSearch {
    /// The entities with a match, the best match first.
    pub items: Vec<Searched>,
    /// People and organisations looked at, of so many in the case.
    pub searched: usize,
    pub total: usize,
}

/// The loaded datasets, by name.
pub async fn datasets(conn: &mut PgConnection) -> Result<Vec<Dataset>> {
    Ok(sqlx::query_as!(
        Dataset,
        "SELECT id, name, title, publisher, version, published_on, file_url, records, links, loaded_at, checked_at, \
         last_error FROM reference.dataset ORDER BY name"
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// One entity (or the one it was merged into) against the shelf, with the links of what fits. `None`
/// when it is neither a person nor an organisation.
pub async fn find_for_entity(
    conn: &mut PgConnection,
    entity_id: &str,
    min_score: f64,
) -> Result<Option<Searched>> {
    let shelf = datasets(conn).await?;
    let (entity, case_id) = subject(conn, entity_id).await?;
    let mut profiles = profiles(conn, std::slice::from_ref(&entity)).await?;
    let Some(profile) = profiles.remove(&entity.id) else { return Ok(None) };
    let mut search = search(conn, &shelf, &entity.schema, &profile, min_score, MAX_MATCHES).await?;
    for found in &mut search.matches {
        if let Some(dataset) = shelf.iter().find(|d| d.name == found.dataset) {
            (found.links, found.links_total) = links(conn, dataset.id, &found.id).await?;
        }
    }
    mark_added(conn, &case_id, &mut search.matches).await?;
    Ok(Some(Searched { entity, search }))
}

/// Every person and organisation of the case against the shelf, without links; `None` when there is no
/// such case. With an empty shelf nobody is looked for. An entity that already holds a record of the shelf
/// is left out: each record added brings its links' other ends, which would all be found again.
pub async fn find_for_case(
    conn: &mut PgConnection,
    case_id: &str,
    min_score: f64,
) -> Result<Option<CaseSearch>> {
    let shelf = datasets(conn).await?;
    let Some(mut entities) = case_entities(conn, case_id).await? else { return Ok(None) };
    let added = holders(conn, case_id).await?;
    entities.retain(|e| !added.contains(&e.id));
    let mut out = CaseSearch { total: entities.len(), ..CaseSearch::default() };
    entities.truncate(if shelf.is_empty() { 0 } else { MAX_CASE_ENTITIES });
    out.searched = entities.len();
    let profiles = profiles(conn, &entities).await?;
    for entity in entities {
        let Some(profile) = profiles.get(&entity.id) else { continue };
        let mut search = search(conn, &shelf, &entity.schema, profile, min_score, MAX_CASE_MATCHES).await?;
        mark_added(conn, case_id, &mut search.matches).await?;
        if !search.matches.is_empty() {
            out.items.push(Searched { entity, search });
        }
    }
    let best = |s: &Searched| s.search.matches.first().map_or(0.0, |m| m.score);
    out.items.sort_by(|a, b| {
        best(b)
            .total_cmp(&best(a))
            .then_with(|| (&a.entity.caption, &a.entity.id).cmp(&(&b.entity.caption, &b.entity.id)))
    });
    Ok(Some(out))
}

/// The entities of the case that hold a record added from the shelf, those it was merged into included.
async fn holders(conn: &mut PgConnection, case_id: &str) -> Result<HashSet<String>> {
    let ids = sqlx::query_scalar!(
        r#"WITH RECURSIVE holder(id) AS (
               SELECT st.entity_id
               FROM graph.import i
               JOIN graph.import_statement l ON l.import_id = i.id
               JOIN graph.statement st ON st.id = l.statement_id
               WHERE i.case_id = $1 AND i.kind = $2 AND i.undone_at IS NULL AND st.retracted_at IS NULL
             UNION
               SELECT e.merged_into FROM graph.entity e JOIN holder ON e.id = holder.id
               WHERE e.merged_into IS NOT NULL
           )
           SELECT id AS "id!" FROM holder"#,
        case_id,
        super::add::KIND,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(ids.into_iter().collect())
}

/// The values of some name properties; without any, the caption.
pub(super) fn names_of(properties: &Properties, caption: &str, props: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = props.iter().filter_map(|p| properties.get(*p)).flatten().cloned().collect();
    if names.is_empty() && !caption.is_empty() {
        names.push(caption.to_owned());
    }
    names
}

async fn search(
    conn: &mut PgConnection,
    shelf: &[Dataset],
    schema: &str,
    mine: &Profile,
    min_score: f64,
    limit: usize,
) -> Result<Search> {
    let keys = lookup(mine);
    let identifiers: Vec<String> = mine.identifiers.iter().cloned().collect();
    if shelf.is_empty() || (keys.any.is_empty() && identifiers.is_empty()) {
        return Ok(Search::default());
    }
    // As in `crate::screen`: the sure hits have a limit of their own.
    let rows = sqlx::query!(
        r#"WITH sure AS (
               SELECT dataset_id, id FROM reference.record
               WHERE (name_keys && $1::text[] OR identifiers && $2::text[]) AND schema = ANY($5::text[])
               LIMIT $6
           ), alike AS (
               SELECT DISTINCT e.dataset_id, e.id
               FROM unnest($3::text[], $4::text[]) AS pair(a, b)
               CROSS JOIN LATERAL (
                   SELECT dataset_id, id FROM reference.record
                   WHERE name_keys && string_to_array(pair.a, ' ') AND name_keys && string_to_array(pair.b, ' ')
                     AND schema = ANY($5::text[])
                   LIMIT $6
               ) e
               LIMIT $6
           ), hit AS (SELECT dataset_id, id FROM sure UNION SELECT dataset_id, id FROM alike)
           SELECT r.dataset_id, r.id, r.schema, r.caption, r.properties, r.identifiers
           FROM hit JOIN reference.record r USING (dataset_id, id)"#,
        &keys.any,
        &identifiers,
        &keys.left,
        &keys.right,
        &comparable(schema, mine.kind),
        MAX_CANDIDATES,
    )
    .fetch_all(&mut *conn)
    .await?;
    let cut_short = i64::try_from(rows.len()).unwrap_or(i64::MAX) >= MAX_CANDIDATES;

    let mut matches: Vec<Match> = Vec::new();
    for row in rows {
        let Some(dataset) = shelf.iter().find(|d| d.id == row.dataset_id) else { continue };
        let properties = read_properties(row.properties)?;
        let names = |caption: &str, props: &[&str]| -> Vec<Name> {
            names_of(&properties, caption, props).iter().map(|n| Name::new(n, mine.kind)).collect()
        };
        let theirs = Profile {
            kind: mine.kind,
            names: names(&row.caption, &NAME_PROPS),
            weak_names: names("", &WEAK_NAME_PROPS),
            identifiers: row.identifiers.into_iter().collect(),
            birth_dates: properties.get("birthDate").cloned().unwrap_or_default(),
            countries: typed(&row.schema, &properties, PropertyType::Country),
            genders: typed(&row.schema, &properties, PropertyType::Gender),
        };
        let Some(found) = fit(mine, &theirs).filter(|f| f.score >= min_score) else { continue };
        matches.push(Match {
            dataset: dataset.name.clone(),
            id: row.id,
            schema: row.schema,
            caption: row.caption,
            score: found.score,
            name: found.name,
            identifiers: found.identifiers,
            adjustments: found.adjustments,
            source_url: page(&properties),
            properties,
            links: Vec::new(),
            links_total: 0,
            in_case: None,
        });
    }
    matches.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| (&a.caption, &a.dataset, &a.id).cmp(&(&b.caption, &b.dataset, &b.id)))
    });
    let total = matches.len();
    matches.truncate(limit);
    Ok(Search { matches, total, cut_short })
}

fn typed(schema: &str, properties: &Properties, kind: PropertyType) -> BTreeSet<String> {
    let Some(schema) = model().get(schema) else { return BTreeSet::new() };
    properties
        .iter()
        .filter(|(name, _)| schema.get(name).is_some_and(|p| p.prop_type == kind))
        .flat_map(|(_, values)| values)
        .map(|v| v.to_lowercase())
        .collect()
}

/// The first links of a record, and how many it has.
async fn links(conn: &mut PgConnection, dataset: i16, record: &str) -> Result<(Vec<Link>, i64)> {
    let rows = sqlx::query!(
        r#"SELECT schema, ends, properties, count(*) OVER () AS "total!" FROM reference.link
           WHERE dataset_id = $1 AND ends @> ARRAY[$2::text] ORDER BY id LIMIT $3"#,
        dataset,
        record,
        MAX_LINKS,
    )
    .fetch_all(&mut *conn)
    .await?;
    let total = rows.first().map_or(0, |r| r.total);
    let ids: Vec<String> = rows.iter().flat_map(|r| &r.ends).filter(|id| *id != record).cloned().collect();
    let others: HashMap<String, Other> = sqlx::query!(
        "SELECT id, schema, caption, properties FROM reference.record \
         WHERE dataset_id = $1 AND id = ANY($2::varchar[])",
        dataset,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| {
        let source_url = page(&read_properties(r.properties)?);
        Ok((r.id.clone(), Other { id: r.id, schema: r.schema, caption: r.caption, source_url }))
    })
    .collect::<Result<_>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let properties = read_properties(row.properties)?;
        let schema = model().get(&row.schema);
        let start = schema.and_then(|s| s.source_prop());
        let label = first(&properties, "role").or_else(|| first(&properties, "relationship"));
        out.push(Link {
            label: label.map_or_else(
                || schema.map_or_else(|| row.schema.clone(), |s| s.label.clone()),
                str::to_owned,
            ),
            outgoing: start
                .and_then(|p| properties.get(&p.name))
                .is_some_and(|ids| ids.iter().any(|id| id == record)),
            start_date: properties.get("startDate").and_then(|d| d.iter().min()).cloned(),
            end_date: properties.get("endDate").and_then(|d| d.iter().max()).cloned(),
            others: row.ends.iter().filter_map(|id| others.get(id)).cloned().collect(),
            schema: row.schema,
        });
    }
    Ok((out, total))
}

/// Says which matches the case has already, under what they were merged into.
async fn mark_added(conn: &mut PgConnection, case_id: &str, matches: &mut [Match]) -> Result<()> {
    let ids: Vec<String> = matches
        .iter()
        .map(|m| {
            let mut props = Props::new();
            for (name, values) in &m.properties {
                props.set(name, values.iter().map(String::as_str));
            }
            id_under_source(case_id, &m.dataset, &m.id, &m.schema, &props)
        })
        .collect();
    let there: BTreeSet<String> = sqlx::query_scalar!(
        "SELECT e.id FROM graph.entity e WHERE e.id = ANY($1::varchar[]) AND e.case_id = $2 AND EXISTS \
         (SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL \
          AND (st.ai_status IS NULL OR st.ai_status = 'accepted'))",
        &ids,
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let roots: BTreeMap<String, String> = roots_of(conn, there.iter().cloned().collect::<Vec<_>>()).await?;
    for (found, id) in matches.iter_mut().zip(&ids) {
        found.in_case = roots.get(id).cloned();
    }
    Ok(())
}
