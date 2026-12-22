//! Asking: a page of a set, its counts, its members. [`Asked`] is a set held to the model and
//! ready to run; [`begin`] opens the snapshot it runs in.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_ftm::model;
use heimdall_graph::service::{clusters_of, roots_of};
use heimdall_http::FieldError;
use heimdall_http::pagination::{decode_cursor, encode_cursor};
use heimdall_http::problem::LocPart;
use heimdall_store::Database;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Postgres, Row, Transaction};
use time::OffsetDateTime;

use crate::check::{
    self, Checked, Order, OrderBy, Picks, SavedSet, Started, Tally, check, check_counts, check_view,
};
use crate::error::{ExploreError, Result};
use crate::query::{
    Bound, Count, CountField, Mark, Per, Set, SortField, Span, Test, TypeTest, ValueTest, View,
};
use crate::sql::{self, LIVE, ROOT, STATEMENTS, Scope, Sql, picked};

/// What one statement of a search may take.
pub const TIME_LIMIT: &str = "20s";
/// Values shown of one property of one entity.
pub const MAX_SHOWN: usize = 20;
/// Characters shown of one value.
pub const MAX_CHARS: i32 = 1000;

/// A snapshot to ask in: all answers read from it fit together.
pub async fn begin(db: &Database) -> Result<Transaction<'static, Postgres>> {
    let mut tx = db.begin().await?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    tune(&mut tx).await?;
    Ok(tx)
}

/// Settings for a transaction that asks: a limit on the time, and room to hash a large case.
/// Compiling a query (`jit`) costs more than these gain from it.
pub async fn tune(conn: &mut PgConnection) -> Result<()> {
    sqlx::query!(
        r#"SELECT set_config('statement_timeout', $1, true) AS "a", set_config('work_mem', '64MB', true) AS "b",
                  set_config('jit', 'off', true) AS "c""#,
        TIME_LIMIT,
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(())
}

/// A set that can be run.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub picks: Picks,
    /// The only cases it may read, whatever the query says; `None` for all.
    pub scope: Scope,
}

impl Asked {
    /// Holds `set` to the model and the database: the saved sets and cases it names exist. `loc` is
    /// where the request has it, for the errors. `scope` limits which cases it may read: a
    /// question to a hosted model leaves the `local_only` ones out here.
    pub async fn new(conn: &mut PgConnection, set: &Set, loc: &[LocPart], scope: Scope) -> Result<Self> {
        Self::inside(conn, set, loc, scope, None, false).await
    }

    /// The same for a query that is saved: the set `inside` can't use itself, and with `open` its
    /// start can stay open. Such a set is only checked; it can't be run.
    pub(crate) async fn inside(
        conn: &mut PgConnection,
        set: &Set,
        loc: &[LocPart],
        scope: Scope,
        inside: Option<&str>,
        open: bool,
    ) -> Result<Self> {
        let saved = load_saved(conn, &[set]).await?;
        let Checked { picks, starts } =
            check(set, loc.to_vec(), &saved, inside, open).map_err(ExploreError::Invalid)?;
        let named: Vec<String> = check::cases_in(&picks).into_iter().collect();
        if !named.is_empty() {
            let known: Vec<String> =
                sqlx::query_scalar!(r#"SELECT id FROM core."case" WHERE id = ANY($1::varchar[])"#, &named)
                    .fetch_all(&mut *conn)
                    .await?;
            if let Some(unknown) = named.iter().find(|id| !known.contains(id)) {
                let msg = format!("there is no case {unknown}");
                return Err(ExploreError::Invalid(vec![FieldError { loc: loc.to_vec(), msg }]));
            }
        }
        for Started { from, is, schemata, loc } in starts {
            let mut sql = picked(&from, &scope);
            sql.push(" SELECT caption, schema FROM picked WHERE NOT schema = ANY(").push_bind(schemata);
            sql.push("::varchar[]) ORDER BY id LIMIT 1");
            if let Some(row) = fetch(conn, sql).await?.first() {
                let (caption, schema): (String, String) = (row.try_get("caption")?, row.try_get("schema")?);
                let msg = format!("this search starts from {}; {caption} is {schema}", is.join(" or "));
                return Err(ExploreError::Invalid(vec![FieldError { loc, msg }]));
            }
        }
        Ok(Self { picks, scope })
    }

    /// A statement that starts with the common tables of [`sql::picked`], to build another
    /// question on: `picked(id, case_id, schema, caption, updated_at)` is the set.
    pub fn sql(&self) -> Sql {
        picked(&self.picks, &self.scope)
    }

    /// The cases its entities can be in; `None` for all.
    pub fn cases(&self) -> Scope {
        sql::narrowed(&self.picks, &self.scope)
    }
}

/// Every saved set that `sets` use, directly or through another.
pub(crate) async fn load_saved(conn: &mut PgConnection, sets: &[&Set]) -> Result<BTreeMap<String, SavedSet>> {
    let mut out: BTreeMap<String, SavedSet> = BTreeMap::new();
    let named: BTreeSet<String> = sets.iter().flat_map(|set| check::saved_in(set)).collect();
    let mut wanted: Vec<String> = named.into_iter().collect();
    while !wanted.is_empty() {
        let rows = sqlx::query!(
            "SELECT id, name, case_id, query FROM graph.entity_set WHERE id = ANY($1::varchar[])",
            &wanted,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut next = BTreeSet::new();
        for row in rows {
            let query = row.query.map(serde_json::from_value::<Set>).transpose().map_err(|error| {
                ExploreError::refused(409, format!("the saved set \"{}\" can't be read: {error}", row.name))
            })?;
            if let Some(query) = &query {
                next.extend(check::saved_in(query));
            }
            out.insert(row.id, SavedSet { name: row.name, case_id: row.case_id, query });
        }
        wanted = next.into_iter().filter(|id| !out.contains_key(id)).collect();
    }
    Ok(out)
}

pub(crate) async fn fetch(conn: &mut PgConnection, mut sql: Sql) -> Result<Vec<PgRow>> {
    // Each query is its own text; keeping its plan would only fill the connection's cache.
    Ok(sql.build().persistent(false).fetch_all(&mut *conn).await?)
}

// --- members --------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub case_id: String,
    pub schema: String,
}

/// The entities of the set in the order of their ids, at most `limit`, and how many there are.
pub async fn members(conn: &mut PgConnection, asked: &Asked, limit: usize) -> Result<(Vec<Member>, i64)> {
    let mut sql = asked.sql();
    sql.push(" SELECT id, case_id, schema, count(*) OVER () AS total FROM picked ORDER BY id LIMIT ");
    sql.push_bind(i64::try_from(limit).unwrap_or(i64::MAX));
    let rows = fetch(conn, sql).await?;
    let total = rows.first().map_or(Ok(0), |row| row.try_get("total"))?;
    let members = rows
        .iter()
        .map(|row| {
            Ok(Member {
                id: row.try_get("id")?,
                case_id: row.try_get("case_id")?,
                schema: row.try_get("schema")?,
            })
        })
        .collect::<Result<_>>()?;
    Ok((members, total))
}

// --- a page ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub items: Vec<Item>,
    /// Where the next page starts; `None` on the last.
    pub next_cursor: Option<String>,
    /// All entities of the set.
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub case_id: String,
    pub case_title: String,
    pub schema: String,
    pub caption: String,
    pub marks: Vec<Mark>,
    pub sources: Vec<String>,
    pub first_seen: OffsetDateTime,
    pub last_seen: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    /// The columns asked for that it has values of.
    pub values: BTreeMap<String, Cell>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cell {
    /// How many different values it has; at most [`MAX_SHOWN`] are listed.
    pub total: usize,
    pub values: Vec<Shown>,
}

/// One value, and who says it.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    /// The value, or its first [`MAX_CHARS`] characters.
    pub value: String,
    pub cut: bool,
    /// What it names, when it is another entity.
    pub entity: Option<Named>,
    pub sources: Vec<String>,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub id: String,
    pub schema: String,
    pub caption: String,
}

/// Where a page ended: its last entity's keys, as text, and id.
#[derive(Debug, Serialize, Deserialize)]
struct Cursor {
    /// The order it belongs to.
    o: String,
    k: Vec<Option<String>>,
    id: String,
}

/// The type a sort key has in SQL.
fn cast(by: &OrderBy) -> &'static str {
    match by {
        OrderBy::Number(_) => "::numeric",
        OrderBy::Field(SortField::FirstSeen | SortField::LastSeen | SortField::Updated) => "::timestamptz",
        _ => "::text",
    }
}

/// One page of the set, in the order of `view`, with the values of its columns.
pub async fn page(
    conn: &mut PgConnection,
    asked: &Asked,
    view: &View,
    limit: usize,
    cursor: Option<&str>,
) -> Result<Page> {
    let order = check_view(view, &vec!["body".into()]).map_err(ExploreError::Invalid)?;
    let signature = format!("{order:?}");
    let cursor = match cursor {
        None => None,
        Some(text) => {
            let cursor = decode_cursor(text).and_then(|value| serde_json::from_value::<Cursor>(value).ok());
            let cursor = cursor.filter(|c| c.o == signature && c.k.len() == order.len());
            let wrong = || FieldError::new(["body", "cursor"], "this cursor is from another search");
            Some(cursor.ok_or_else(|| ExploreError::Invalid(vec![wrong()]))?)
        }
    };

    let mut sql = asked.sql();
    keyed(&mut sql, &order, &asked.cases());
    sql.push(" SELECT t.total, x.*");
    for (n, _) in order.iter().enumerate() {
        sql.push(format_args!(", x.k{n}::text AS c{n}"));
    }
    sql.push(" FROM (SELECT count(*) AS total FROM picked) t LEFT JOIN (SELECT * FROM keyed");
    if let Some(cursor) = &cursor {
        after(&mut sql, &order, cursor);
    }
    let by = |alias: &str| {
        let keys = order
            .iter()
            .enumerate()
            .map(|(n, key)| format!("{alias}k{n} {} NULLS LAST, ", if key.desc { "DESC" } else { "ASC" }));
        format!(" ORDER BY {}{alias}id", keys.collect::<String>())
    };
    sql.push(by(""));
    sql.push(" LIMIT ").push_bind(i64::try_from(limit).unwrap_or(i64::MAX).saturating_add(1));
    sql.push(") x ON true").push(by("x."));

    let mut rows = fetch(conn, sql).await?;
    let total = rows.first().map_or(Ok(0), |row| row.try_get("total"))?;
    rows.retain(|row| row.try_get::<Option<String>, _>("id").is_ok_and(|id| id.is_some()));
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = match rows.last().filter(|_| more) {
        None => None,
        Some(last) => {
            let keys = (0..order.len()).map(|n| last.try_get(format!("c{n}").as_str()));
            let k = keys.collect::<Result<_, sqlx::Error>>()?;
            Some(encode_cursor(&Cursor { o: signature, k, id: last.try_get("id")? }))
        }
    };
    Ok(Page { items: items(conn, &rows, &view.columns).await?, next_cursor, total })
}

/// `, keyed AS (…)`: the set with its sort keys as `k0`, `k1`…
fn keyed(sql: &mut Sql, order: &[Order], scope: &Scope) {
    sql.push(", keyed AS (SELECT p.*, c.title");
    for (n, key) in order.iter().enumerate() {
        let k = match &key.by {
            OrderBy::Field(SortField::Caption) => "nullif(lower(p.caption), '')".to_owned(),
            OrderBy::Field(SortField::Type) => "p.schema::text".to_owned(),
            OrderBy::Field(SortField::Case) => "lower(c.title)".to_owned(),
            OrderBy::Field(SortField::Updated) => "p.updated_at".to_owned(),
            _ => format!("j{n}.k"),
        };
        sql.push(format_args!(", {k} AS k{n}"));
    }
    sql.push(" FROM picked p JOIN core.\"case\" c ON c.id = p.case_id");
    for (n, key) in order.iter().enumerate() {
        let end = if key.desc { "max" } else { "min" };
        let (k, prop) = match &key.by {
            OrderBy::Field(SortField::FirstSeen) => ("min(st.first_seen)".to_owned(), None),
            OrderBy::Field(SortField::LastSeen) => ("max(st.last_seen)".to_owned(), None),
            OrderBy::Field(_) => continue,
            OrderBy::Number(prop) => (format!("{end}({})", sql::NUMBER), Some(prop)),
            OrderBy::Date(prop) => (format!("{end}(st.value COLLATE \"C\")"), Some(prop)),
            OrderBy::Text(prop) => {
                (format!("{end}(coalesce(left(st.value_norm, 200), lower(left(st.value, 200))))"), Some(prop))
            }
        };
        sql.push(format_args!(" LEFT JOIN (SELECT {ROOT} AS id, {k} AS k FROM {STATEMENTS} WHERE {LIVE}"));
        sql::in_scope(sql, "st", scope);
        if let Some(prop) = prop {
            sql.push(" AND st.prop = ").push_bind(prop.clone());
        }
        sql.push(format_args!(" AND {ROOT} IN (SELECT id FROM picked) GROUP BY 1) j{n} ON j{n}.id = p.id"));
    }
    sql.push(")");
}

/// ` WHERE …`: what comes after the cursor. An entity without a key comes after all that have one.
fn after(sql: &mut Sql, order: &[Order], cursor: &Cursor) {
    sql.push(" WHERE (");
    for n in 0..=order.len() {
        if n > 0 {
            sql.push(" OR ");
        }
        sql.push("(true");
        for (m, key) in order.iter().take(n).enumerate() {
            sql.push(format_args!(" AND k{m} IS NOT DISTINCT FROM ")).push_bind(cursor.k[m].clone());
            sql.push(cast(&key.by));
        }
        match order.get(n) {
            None => {
                sql.push(" AND id > ").push_bind(cursor.id.clone());
            }
            Some(_) if cursor.k[n].is_none() => {
                sql.push(" AND false");
            }
            Some(key) => {
                let op = if key.desc { "<" } else { ">" };
                sql.push(format_args!(" AND (k{n} {op} ")).push_bind(cursor.k[n].clone());
                sql.push(cast(&key.by)).push(format_args!(" OR k{n} IS NULL)"));
            }
        }
        sql.push(")");
    }
    sql.push(")");
}

/// The rows of a page with what their statements say.
async fn items(conn: &mut PgConnection, rows: &[PgRow], columns: &[String]) -> Result<Vec<Item>> {
    let ids: Vec<String> = rows.iter().map(|row| row.try_get("id")).collect::<Result<_, sqlx::Error>>()?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let clusters = clusters_of(conn, ids.iter().cloned()).await?;
    let root_of: HashMap<&str, &str> = clusters
        .iter()
        .flat_map(|(root, members)| members.iter().map(move |member| (member.as_str(), root.as_str())))
        .collect();
    let all: Vec<String> = root_of.keys().map(|id| (*id).to_owned()).collect();

    #[derive(Default)]
    struct About {
        seen: Option<(OffsetDateTime, OffsetDateTime)>,
        sources: BTreeSet<String>,
        marks: BTreeSet<Mark>,
        values: BTreeMap<String, Cell>,
    }
    let mut about: HashMap<&str, About> = HashMap::new();

    let seen = sqlx::query!(
        r#"SELECT entity_id, coalesce(adapter, origin) AS "source!", min(first_seen) AS "first!", max(last_seen) AS "last!"
           FROM graph.statement WHERE entity_id = ANY($1::varchar[]) AND retracted_at IS NULL
             AND (ai_status IS NULL OR ai_status = 'accepted')
           GROUP BY entity_id, coalesce(adapter, origin)"#,
        &all,
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in seen {
        let Some(root) = root_of.get(row.entity_id.as_str()) else { continue };
        let about = about.entry(root).or_default();
        about.seen = Some(match about.seen {
            None => (row.first, row.last),
            Some((first, last)) => (first.min(row.first), last.max(row.last)),
        });
        about.sources.insert(row.source);
    }

    let mut sql = Sql::new("SELECT st.entity_id");
    for mark in Mark::ALL {
        let says = sql::says(mark).unwrap_or("false");
        sql.push(format_args!(", coalesce(bool_or({says}), false) AS {}", mark.name()));
    }
    sql.push(" FROM graph.statement st WHERE st.entity_id = ANY(").push_bind(all.clone());
    sql.push("::varchar[]) GROUP BY st.entity_id");
    for row in fetch(conn, sql).await? {
        let Some(root) = root_of.get(row.try_get::<&str, _>("entity_id")?) else { continue };
        for mark in Mark::ALL {
            if row.try_get(mark.name())? {
                about.entry(root).or_default().marks.insert(mark);
            }
        }
    }
    let suggested = sqlx::query!(
        "SELECT entity_a, entity_b FROM graph.merge_suggestion WHERE status = 'open' \
         AND (entity_a = ANY($1::varchar[]) OR entity_b = ANY($1::varchar[]))",
        &all,
    )
    .fetch_all(&mut *conn)
    .await?;
    for id in suggested.iter().flat_map(|row| [&row.entity_a, &row.entity_b]) {
        if let Some(root) = root_of.get(id.as_str()) {
            about.entry(root).or_default().marks.insert(Mark::NeedsYou);
        }
    }

    if !columns.is_empty() {
        let held = sqlx::query!(
            r#"SELECT entity_id, prop, prop_type = 'entity' AS "names!", left(value, $3) AS "value!",
                      length(value) > $3 AS "cut!", coalesce(adapter, origin) AS "source!", evidence_sha256
               FROM graph.statement WHERE entity_id = ANY($1::varchar[]) AND prop = ANY($2::varchar[])
                 AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')
               ORDER BY id"#,
            &all,
            columns,
            MAX_CHARS,
        )
        .fetch_all(&mut *conn)
        .await?;
        let names = named(conn, held.iter().filter(|st| st.names).map(|st| st.value.clone())).await?;
        for st in held {
            let Some(root) = root_of.get(st.entity_id.as_str()) else { continue };
            let entity = if st.names { names.get(&st.value).cloned() } else { None };
            let value = entity.as_ref().map_or(st.value, |entity| entity.id.clone());
            let cell = about.entry(root).or_default().values.entry(st.prop).or_default();
            let shown = match cell.values.iter().position(|v| v.value == value && v.cut == st.cut) {
                Some(n) => &mut cell.values[n],
                None => {
                    cell.values.push(Shown {
                        value,
                        cut: st.cut,
                        entity,
                        sources: Vec::new(),
                        evidence: Vec::new(),
                    });
                    let last = cell.values.len() - 1;
                    &mut cell.values[last]
                }
            };
            if !shown.sources.contains(&st.source) {
                shown.sources.push(st.source);
            }
            if let Some(sha256) = st.evidence_sha256
                && !shown.evidence.contains(&sha256)
            {
                shown.evidence.push(sha256);
            }
        }
        for cell in about.values_mut().flat_map(|about| about.values.values_mut()) {
            cell.total = cell.values.len();
            cell.values.truncate(MAX_SHOWN);
        }
    }

    rows.iter()
        .zip(&ids)
        .map(|(row, id)| {
            let about = about.remove(id.as_str()).unwrap_or_default();
            let updated_at = row.try_get("updated_at")?;
            let (first_seen, last_seen) = about.seen.unwrap_or((updated_at, updated_at));
            Ok(Item {
                id: id.clone(),
                case_id: row.try_get("case_id")?,
                case_title: row.try_get("title")?,
                schema: row.try_get("schema")?,
                caption: row.try_get("caption")?,
                marks: about.marks.into_iter().collect(),
                sources: about.sources.into_iter().collect(),
                first_seen,
                last_seen,
                updated_at,
                values: about.values,
            })
        })
        .collect()
}

/// The entities behind ids, by the id given: a merged one gives what it was merged into.
async fn named(conn: &mut PgConnection, ids: impl Iterator<Item = String>) -> Result<HashMap<String, Named>> {
    let roots = roots_of(conn, ids).await?;
    let wanted: Vec<String> = roots.values().cloned().collect::<BTreeSet<_>>().into_iter().collect();
    let rows =
        sqlx::query!("SELECT id, schema, caption FROM graph.entity WHERE id = ANY($1::varchar[])", &wanted)
            .fetch_all(&mut *conn)
            .await?;
    let by_id: HashMap<String, Named> = rows
        .into_iter()
        .map(|row| (row.id.clone(), Named { id: row.id, schema: row.schema, caption: row.caption }))
        .collect();
    Ok(roots.into_iter().filter_map(|(id, root)| Some((id, by_id.get(&root)?.clone()))).collect())
}

// --- counts ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Counts {
    /// All entities of the set.
    pub total: i64,
    /// One for each way asked for, in that order.
    pub counts: Vec<Counted>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Counted {
    /// Entities that have any value of it.
    pub with: i64,
    /// Different values.
    pub values: i64,
    /// The commonest values first.
    pub buckets: Vec<Bucket>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bucket {
    pub value: String,
    /// The value in words, where it is an id or a type.
    pub label: Option<String>,
    /// Entities of the set that have it. One with several values counts once for each.
    pub n: i64,
    /// The test that keeps exactly these: added to the set, it finds `n` entities.
    pub test: Test,
}

/// Counts the set by each of `by`, at most `limit` values each.
pub async fn counts(conn: &mut PgConnection, asked: &Asked, by: &[Count], limit: usize) -> Result<Counts> {
    let tallies = check_counts(by, &vec!["body".into(), "by".into()]).map_err(ExploreError::Invalid)?;
    let cases = asked.cases();
    let mut sql = asked.sql();
    for (n, tally) in tallies.iter().enumerate() {
        sql.push(format_args!(", t{n}(id, v, shown) AS MATERIALIZED ("));
        tallied(&mut sql, tally, &cases);
        sql.push(")");
    }
    sql.push(" (SELECT -1 AS k, NULL AS v, NULL AS shown, count(*) AS n, 0::bigint AS values FROM picked)");
    for n in 0..tallies.len() {
        sql.push(format_args!(
            " UNION ALL (SELECT {n}, NULL, NULL, count(DISTINCT id), count(DISTINCT v) FROM t{n}) \
             UNION ALL (SELECT {n}, v, min(shown), count(DISTINCT id), 0 FROM t{n} GROUP BY v \
             ORDER BY 4 DESC, v COLLATE \"C\" LIMIT "
        ));
        sql.push_bind(i64::try_from(limit).unwrap_or(i64::MAX)).push(")");
    }
    let mut out =
        Counts { total: 0, counts: vec![Counted { with: 0, values: 0, buckets: Vec::new() }; tallies.len()] };
    for row in fetch(conn, sql).await? {
        let k: i32 = row.try_get("k")?;
        let n: i64 = row.try_get("n")?;
        let Ok(k) = usize::try_from(k) else {
            out.total = n;
            continue;
        };
        let counted = &mut out.counts[k];
        match row.try_get::<Option<String>, _>("v")? {
            None => (counted.with, counted.values) = (n, row.try_get("values")?),
            Some(v) => {
                let shown = row.try_get::<Option<String>, _>("shown")?.unwrap_or(v);
                let test = keeps(&tallies[k], &shown);
                counted.buckets.push(Bucket { value: shown, label: None, n, test });
            }
        }
    }
    // Rows of a UNION have no order of their own.
    for counted in &mut out.counts {
        counted.buckets.sort_by(|a, b| b.n.cmp(&a.n).then_with(|| a.value.cmp(&b.value)));
    }
    label(conn, &tallies, &mut out).await?;
    Ok(out)
}

const SHOWN: &str = "min(left(st.value, 1000))";

/// `SELECT` of each entity of the set with each value it has, as compared and as shown.
fn tallied(sql: &mut Sql, tally: &Tally, scope: &Scope) {
    let day = |column: &str, per: Per| {
        format!("left(to_char({column} AT TIME ZONE 'UTC', 'YYYY-MM-DD'), {})", per.digits())
    };
    let (v, shown) = match tally {
        Tally::Field(CountField::Type, _) => {
            sql.push("SELECT id, schema::text, NULL::text FROM picked");
            return;
        }
        Tally::Field(CountField::Case, _) => {
            sql.push("SELECT id, case_id::text, NULL::text FROM picked");
            return;
        }
        Tally::Field(CountField::Mark, _) => {
            for (n, mark) in Mark::ALL.into_iter().enumerate() {
                if n > 0 {
                    sql.push(" UNION ALL ");
                }
                sql.push(format_args!(
                    "SELECT DISTINCT p.id, '{}', NULL::text FROM picked p JOIN (",
                    mark.name()
                ));
                sql::marked(sql, mark, scope);
                sql.push(") x(id) ON x.id = p.id");
            }
            return;
        }
        Tally::Field(CountField::Source, _) => {
            ("coalesce(st.adapter, st.origin)::text".to_owned(), "NULL::text")
        }
        Tally::Field(CountField::Prop, _) => ("st.prop::text".to_owned(), "NULL::text"),
        Tally::Field(CountField::FirstSeen, per) => (day("st.first_seen", *per), "NULL::text"),
        Tally::Field(CountField::LastSeen, per) => (day("st.last_seen", *per), "NULL::text"),
        Tally::Prop { entity: true, .. } => ("coalesce(mv.root, st.value)::text".to_owned(), "NULL::text"),
        Tally::Prop { per: Some(per), .. } => (format!("left(st.value, {})", per.digits()), "NULL::text"),
        Tally::Prop { .. } => {
            // Long text counts by how it starts, which is all that is shown of it.
            let long = format!("length(st.value) >= {MAX_CHARS} THEN lower(left(st.value, {MAX_CHARS}))");
            (format!("coalesce(st.value_norm, CASE WHEN {long} ELSE st.value END)"), SHOWN)
        }
    };
    sql.push(format_args!("SELECT p.id, {v}, {shown} FROM {STATEMENTS} JOIN picked p ON p.id = {ROOT}"));
    if matches!(tally, Tally::Prop { entity: true, .. }) {
        sql.push(" LEFT JOIN merged mv ON mv.member = st.value");
    }
    sql.push(format_args!(" WHERE {LIVE}"));
    sql::in_scope(sql, "st", scope);
    if let Tally::Prop { name, .. } = tally {
        sql.push(" AND st.prop = ").push_bind(name.clone());
    }
    sql.push(" GROUP BY 1, 2");
}

/// The test for one counted value.
fn keeps(tally: &Tally, value: &str) -> Test {
    let one = || vec![value.to_owned()];
    let within = || Some(Span { from: Some(first_day(value)), to: Some(last_day(value)) });
    let value_test = match tally {
        Tally::Field(CountField::Type, _) => return Test::Type(TypeTest { is: one(), exact: true }),
        Tally::Field(CountField::Case, _) => return Test::Case(one()),
        Tally::Field(CountField::Mark, _) => {
            return Test::Mark(Mark::ALL.into_iter().filter(|mark| mark.name() == value).collect());
        }
        Tally::Field(CountField::Source, _) => ValueTest { sources: one(), ..ValueTest::default() },
        Tally::Field(CountField::Prop, _) => ValueTest { props: one(), ..ValueTest::default() },
        Tally::Field(CountField::FirstSeen, _) => ValueTest { first_seen: within(), ..ValueTest::default() },
        Tally::Field(CountField::LastSeen, _) => ValueTest { last_seen: within(), ..ValueTest::default() },
        Tally::Prop { name, per, .. } => {
            let mut test = ValueTest { props: vec![name.clone()], ..ValueTest::default() };
            match per {
                // A date known less exactly than that is a value of its own.
                Some(per) if value.len() == per.digits() => {
                    test.from = Some(Bound::Date(value.to_owned()));
                    test.to = Some(Bound::Date(value.to_owned()));
                }
                _ if value.chars().count() >= MAX_CHARS as usize => test.starts_with = Some(value.to_owned()),
                _ => test.is = one(),
            }
            test
        }
    };
    Test::Value(Box::new(value_test))
}

fn first_day(prefix: &str) -> String {
    format!("{prefix}{}", "0000-01-01".get(prefix.len()..).unwrap_or_default())
}

fn last_day(prefix: &str) -> String {
    if prefix.len() != 7 {
        return format!("{prefix}{}", "0000-12-31".get(prefix.len()..).unwrap_or_default());
    }
    let year = prefix.get(..4).and_then(|y| y.parse().ok()).unwrap_or(0);
    let month =
        prefix.get(5..).and_then(|m| m.parse::<u8>().ok()).and_then(|m| time::Month::try_from(m).ok());
    format!("{prefix}-{:02}", month.map_or(31, |month| month.length(year)))
}

async fn label(conn: &mut PgConnection, tallies: &[Tally], out: &mut Counts) -> Result<()> {
    for (tally, counted) in tallies.iter().zip(&mut out.counts) {
        let ids = || counted.buckets.iter().map(|bucket| bucket.value.clone());
        let labels: HashMap<String, String> = match tally {
            Tally::Field(CountField::Type, _) => ids()
                .filter_map(|id| Some((model().get(&id)?.label.clone(), id)))
                .map(|(l, id)| (id, l))
                .collect(),
            Tally::Field(CountField::Case, _) => {
                let ids: Vec<String> = ids().collect();
                sqlx::query!(r#"SELECT id, title FROM core."case" WHERE id = ANY($1::varchar[])"#, &ids)
                    .fetch_all(&mut *conn)
                    .await?
                    .into_iter()
                    .map(|row| (row.id, row.title))
                    .collect()
            }
            Tally::Prop { entity: true, .. } => {
                let ids: Vec<String> = ids().collect();
                named(conn, ids.into_iter())
                    .await?
                    .into_iter()
                    .map(|(id, named)| (id, named.caption))
                    .collect()
            }
            _ => continue,
        };
        for bucket in &mut counted.buckets {
            bucket.label = labels.get(&bucket.value).cloned();
        }
    }
    Ok(())
}
