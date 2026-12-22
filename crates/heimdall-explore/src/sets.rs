//! Saved sets (`graph.entity_set`, migration 0028). A set is a query, which is run again each time
//! it is used, or a fixed list of entities. One that belongs to a case never reaches outside it.

use std::collections::BTreeSet;

use heimdall_core::ids::new_id;
use heimdall_core::timeutil::utcnow;
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;
use heimdall_store::audit::{self, Entry};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::check::{MAX_IDS, check_view, starts_from};
use crate::error::{ExploreError, Result};
use crate::query::{Set, View};
use crate::run::{Asked, load_saved, members};

#[derive(Debug, Clone, PartialEq)]
pub struct EntitySet {
    pub id: String,
    pub case_id: Option<String>,
    pub name: String,
    pub note: String,
    /// What it finds; `None` for a fixed list.
    pub query: Option<Set>,
    pub view: View,
    /// How many entities a fixed list was given.
    pub size: Option<i64>,
    /// The types its open start can be, empty for any; `None` when it has no open start.
    pub starts_from: Option<Vec<String>>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewSet {
    pub case_id: Option<String>,
    pub name: String,
    pub note: String,
    pub set: Set,
    /// Keep the entities `set` has now, not the query.
    pub fixed: bool,
    pub view: View,
}

/// What to change; `None` leaves it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SetPatch {
    pub name: Option<String>,
    pub note: Option<String>,
    /// A new query, for a set that is one.
    pub set: Option<Set>,
    pub view: Option<View>,
    /// Entities to put into a fixed list, and to take out of it.
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

fn body(part: &str) -> Vec<LocPart> {
    vec!["body".into(), part.into()]
}

fn invalid(part: &str, message: impl Into<String>) -> ExploreError {
    ExploreError::Invalid(vec![FieldError { loc: body(part), msg: message.into() }])
}

struct Found {
    id: String,
    case_id: Option<String>,
    name: String,
    note: String,
    query: Option<serde_json::Value>,
    view: serde_json::Value,
    size: Option<i64>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
}

impl TryFrom<Found> for EntitySet {
    type Error = ExploreError;

    fn try_from(row: Found) -> Result<Self> {
        let unreadable = |error: serde_json::Error| {
            ExploreError::refused(409, format!("the saved set \"{}\" can't be read: {error}", row.name))
        };
        Ok(Self {
            query: row.query.map(serde_json::from_value).transpose().map_err(unreadable)?,
            view: serde_json::from_value(row.view).map_err(unreadable)?,
            size: row.size,
            starts_from: None,
            id: row.id,
            case_id: row.case_id,
            name: row.name,
            note: row.note,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}

/// The saved sets, last changed first. With a case, those a search in it can use: its own, and
/// those of no case.
pub async fn list(conn: &mut PgConnection, case_id: Option<&str>) -> Result<Vec<EntitySet>> {
    let rows = sqlx::query_as!(
        Found,
        r#"SELECT s.id, s.case_id, s.name, s.note, s.query, s.view, s.created_at, s.updated_at,
                  CASE WHEN s.query IS NULL THEN
                    (SELECT count(*) FROM graph.entity_set_member m WHERE m.set_id = s.id) END AS size
           FROM graph.entity_set s
           WHERE $1::varchar IS NULL OR s.case_id IS NULL OR s.case_id = $1
           ORDER BY s.updated_at DESC, s.id DESC"#,
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut found: Vec<EntitySet> = rows.into_iter().map(EntitySet::try_from).collect::<Result<_>>()?;
    starts(conn, &mut found).await?;
    Ok(found)
}

/// Fills in what each set can be run from, which the sets it uses decide too.
async fn starts(conn: &mut PgConnection, sets: &mut [EntitySet]) -> Result<()> {
    let queries: Vec<&Set> = sets.iter().filter_map(|set| set.query.as_ref()).collect();
    let saved = load_saved(conn, &queries).await?;
    for set in sets {
        let types = set.query.as_ref().and_then(|query| starts_from(query, &saved));
        set.starts_from = types.map(|types| types.into_iter().collect());
    }
    Ok(())
}

pub async fn get(conn: &mut PgConnection, id: &str) -> Result<EntitySet> {
    let row = sqlx::query_as!(
        Found,
        r#"SELECT s.id, s.case_id, s.name, s.note, s.query, s.view, s.created_at, s.updated_at,
                  CASE WHEN s.query IS NULL THEN
                    (SELECT count(*) FROM graph.entity_set_member m WHERE m.set_id = s.id) END AS size
           FROM graph.entity_set s WHERE s.id = $1"#,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let mut set = [row.ok_or_else(|| ExploreError::refused(404, "saved set not found"))?.try_into()?];
    starts(conn, &mut set).await?;
    let [set] = set;
    Ok(set)
}

/// Saves a set. Naming entities one by one, or `fixed`, makes a fixed list. Runs in the caller's
/// transaction, which it audits in.
pub async fn create(conn: &mut PgConnection, new: &NewSet) -> Result<EntitySet> {
    if let Some(case_id) = &new.case_id {
        let known = sqlx::query_scalar!(r#"SELECT 1 AS "n!" FROM core."case" WHERE id = $1"#, case_id)
            .fetch_optional(&mut *conn)
            .await?;
        if known.is_none() {
            return Err(invalid("case_id", "there is no such case"));
        }
    }
    check_view(&new.view, &vec!["body".into()]).map_err(ExploreError::Invalid)?;
    let scope = new.case_id.as_ref().map(|id| vec![id.clone()]);
    let asked = Asked::inside(conn, &new.set, &body("set"), scope, None, !new.fixed).await?;
    let entities = match &new.set {
        Set::Ids(ids) => {
            belong(conn, ids, new.case_id.as_deref(), &["body", "set", "ids"]).await?;
            Some(ids.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>())
        }
        _ if new.fixed => {
            let (found, total) = members(conn, &asked, MAX_IDS).await?;
            if found.len() < usize::try_from(total).unwrap_or(usize::MAX) {
                return Err(invalid(
                    "fixed",
                    format!(
                        "a fixed list holds at most {MAX_IDS} entities and this has {total}; save the query"
                    ),
                ));
            }
            Some(found.into_iter().map(|member| member.id).collect())
        }
        _ => None,
    };

    let id = new_id();
    let query = entities.is_none().then(|| to_json(&new.set));
    let now = utcnow();
    sqlx::query!(
        "INSERT INTO graph.entity_set (id, case_id, name, note, query, view, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
        id,
        new.case_id,
        new.name,
        new.note,
        query,
        to_json(&new.view),
        now,
    )
    .execute(&mut *conn)
    .await?;
    if let Some(entities) = &entities {
        put(conn, &id, entities).await?;
    }
    let mut entry = entry("entity_set.create", &id, new.case_id.as_deref()).detail("name", new.name.clone());
    if let Some(entities) = &entities {
        entry = entry.detail("entities", entities.len());
    }
    audit::append(conn, entry).await?;
    get(conn, &id).await
}

/// Changes a saved set, in the caller's transaction.
pub async fn update(conn: &mut PgConnection, id: &str, patch: &SetPatch) -> Result<EntitySet> {
    // Two changes at once would each check itself against the other's old query.
    sqlx::query!("SELECT id FROM graph.entity_set WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *conn)
        .await?;
    let mut set = get(conn, id).await?;
    let mut changed: Vec<&str> = Vec::new();
    if let Some(name) = &patch.name {
        changed.push("name");
        set.name.clone_from(name);
    }
    if let Some(note) = &patch.note {
        changed.push("note");
        set.note.clone_from(note);
    }
    if let Some(view) = &patch.view {
        check_view(view, &vec!["body".into()]).map_err(ExploreError::Invalid)?;
        changed.push("view");
        set.view = view.clone();
    }
    if let Some(query) = &patch.set {
        if set.query.is_none() || matches!(query, Set::Ids(_)) {
            return Err(invalid(
                "set",
                "a fixed list is changed with add and remove, a query with another query",
            ));
        }
        let scope = set.case_id.as_ref().map(|id| vec![id.clone()]);
        Asked::inside(conn, query, &body("set"), scope, Some(id), true).await?;
        changed.push("set");
        set.query = Some(query.clone());
    }
    let (mut added, mut removed) = (0, 0);
    if !patch.add.is_empty() || !patch.remove.is_empty() {
        if set.query.is_some() {
            return Err(invalid("add", "this set is a query, and has no list to add to or remove from"));
        }
        belong(conn, &patch.add, set.case_id.as_deref(), &["body", "add"]).await?;
        removed = take(conn, id, &patch.remove).await?;
        added = put(conn, id, &patch.add).await?;
        let size = get(conn, id).await?.size.unwrap_or(0);
        if usize::try_from(size).unwrap_or(usize::MAX) > MAX_IDS {
            return Err(invalid("add", format!("a fixed list holds at most {MAX_IDS} entities")));
        }
    }
    if changed.is_empty() && added == 0 && removed == 0 {
        return Ok(set);
    }
    sqlx::query!(
        "UPDATE graph.entity_set SET name = $2, note = $3, query = $4, view = $5, updated_at = $6 WHERE id = $1",
        id,
        set.name,
        set.note,
        set.query.as_ref().map(to_json),
        to_json(&set.view),
        utcnow(),
    )
    .execute(&mut *conn)
    .await?;
    let entry = entry("entity_set.update", id, set.case_id.as_deref())
        .detail("changed", changed)
        .detail("added", added)
        .detail("removed", removed);
    audit::append(conn, entry).await?;
    get(conn, id).await
}

/// Deletes a saved set; its entities stay. One that another set is made from stays too.
pub async fn delete(conn: &mut PgConnection, id: &str) -> Result<()> {
    let set = get(conn, id).await?;
    let users = sqlx::query_scalar!(
        r#"SELECT name FROM graph.entity_set WHERE id <> $1
             AND jsonb_path_exists(query, '$.** ? (@.saved == $id)', jsonb_build_object('id', $1::varchar))
           ORDER BY name LIMIT 5"#,
        id,
    )
    .fetch_all(&mut *conn)
    .await?;
    if !users.is_empty() {
        let names: Vec<String> = users.iter().map(|name| format!("\"{name}\"")).collect();
        return Err(ExploreError::refused(
            409,
            format!("other saved sets use this one: {}", names.join(", ")),
        ));
    }
    sqlx::query!("DELETE FROM graph.entity_set WHERE id = $1", id).execute(&mut *conn).await?;
    let entry = entry("entity_set.delete", id, set.case_id.as_deref()).detail("name", set.name);
    audit::append(conn, entry).await?;
    Ok(())
}

fn entry(action: &str, id: &str, case_id: Option<&str>) -> Entry {
    let entry = Entry::new("operator", action).subject("entity_set", id);
    match case_id {
        Some(case_id) => entry.case(case_id),
        None => entry,
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    // Maps with text keys, lists, text and numbers: nothing serde_json can't write.
    serde_json::to_value(value).unwrap_or_default()
}

/// Every id is an entity's, and of the set's case when it has one.
async fn belong(conn: &mut PgConnection, ids: &[String], case_id: Option<&str>, loc: &[&str]) -> Result<()> {
    let known = sqlx::query_scalar!(
        "SELECT id FROM graph.entity WHERE id = ANY($1::varchar[]) AND ($2::varchar IS NULL OR case_id = $2)",
        ids,
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let known: BTreeSet<String> = known.into_iter().collect();
    let place = if case_id.is_some() { "in this case" } else { "in any case" };
    let errors: Vec<FieldError> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| !known.contains(*id))
        .take(20)
        .map(|(n, id)| {
            let loc = loc.iter().map(|part| LocPart::from(*part)).chain([n.into()]).collect();
            FieldError { loc, msg: format!("there is no entity {id} {place}") }
        })
        .collect();
    if errors.is_empty() { Ok(()) } else { Err(ExploreError::Invalid(errors)) }
}

async fn put(conn: &mut PgConnection, set_id: &str, ids: &[String]) -> Result<u64> {
    let done = sqlx::query!(
        "INSERT INTO graph.entity_set_member (set_id, entity_id) SELECT $1, unnest($2::varchar[]) \
         ON CONFLICT DO NOTHING",
        set_id,
        ids,
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected())
}

/// Takes the entities out, and with each what it was merged into or from: the list shows them as one.
async fn take(conn: &mut PgConnection, set_id: &str, ids: &[String]) -> Result<u64> {
    let roots = heimdall_graph::service::roots_of(conn, ids.iter().cloned()).await?;
    let clusters = heimdall_graph::service::clusters_of(conn, roots.into_values()).await?;
    let all: Vec<String> = clusters.into_values().flatten().collect();
    let done = sqlx::query!(
        "DELETE FROM graph.entity_set_member WHERE set_id = $1 AND entity_id = ANY($2::varchar[])",
        set_id,
        &all,
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected())
}
