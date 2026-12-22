//! A checked set as SQL. Everything the caller gave is a bound parameter; the text is put together
//! here from constants only, which is why this module may build a statement at run time (ADR-0056)
//! where the rest of the backend uses `sqlx::query!`.
//!
//! Each set and each nested test is a `SELECT` of entity ids, joined to the rest with `IN` and
//! `NOT EXISTS`. Postgres turns those into semi-joins and anti-joins, which it runs from the
//! smaller side; a test inside an `OR` would be asked row by row, so `any` is a `UNION ALL`.
//!
//! Merges (03 §4): statements stay with the merged entity, so every id read from a statement goes
//! through `merged`, which knows the root of each merged entity.

use sqlx::{Postgres, QueryBuilder};
use time::OffsetDateTime;

use crate::check::{By, Is, Linked, Picks, Range, Same, Value, earliest, latest};
use crate::query::{Direction, Mark, Of};

pub type Sql = QueryBuilder<Postgres>;

/// Not retracted, and not a model's word that nobody accepted (AI-001).
pub const LIVE: &str = "st.retracted_at IS NULL AND (st.ai_status IS NULL OR st.ai_status = 'accepted')";

/// `FROM` for statements with the entity that shows them, `ROOT`.
pub const STATEMENTS: &str = "graph.statement st LEFT JOIN merged m ON m.member = st.entity_id";
pub const ROOT: &str = "coalesce(m.root, st.entity_id)";

/// A number as people write it: `-12.5`, `1,250,000`, `1e6`, `60%`. Other text is no number.
pub const NUMBER: &str = r"CASE WHEN st.value ~ '^[-+]?(\d{1,40}|\d{1,3}(,\d{3}){1,12})(\.\d{1,40})?([eE][-+]?\d{1,2})? ?%?$' THEN translate(st.value, ', %', '')::numeric END";

/// The cases a set can lie in: `None` for all of them.
pub type Scope = Option<Vec<String>>;

fn both(a: &Scope, b: &[String]) -> Scope {
    Some(match a {
        Some(a) => a.iter().filter(|id| b.contains(id)).cloned().collect(),
        None => b.to_vec(),
    })
}

/// `scope`, narrowed by what the set says about cases itself.
pub fn narrowed(picks: &Picks, scope: &Scope) -> Scope {
    match picks {
        Picks::Ids(_) | Picks::List(_) => scope.clone(),
        Picks::Within(case_id, inner) => narrowed(inner, &both(scope, std::slice::from_ref(case_id))),
        Picks::Find { tests, .. } => tests.iter().fold(scope.clone(), |scope, is| match is {
            Is::Case(ids) => both(&scope, ids),
            _ => scope,
        }),
    }
}

/// Starts a statement with the common tables `merged(member, root)` and
/// `picked(id, case_id, schema, caption, updated_at)`: the entities of the set, one row each. The
/// caller goes on with `, name AS (…)` or with its `SELECT`.
pub fn picked(picks: &Picks, scope: &Scope) -> Sql {
    let scope = narrowed(picks, scope);
    let mut sql = Sql::new(
        "WITH RECURSIVE up(member, at) AS (\
         SELECT e.id, e.merged_into FROM graph.entity e WHERE e.merged_into IS NOT NULL",
    );
    in_scope(&mut sql, "e", &scope);
    sql.push(
        " UNION ALL SELECT up.member, e.merged_into FROM up JOIN graph.entity e ON e.id = up.at \
         WHERE e.merged_into IS NOT NULL), \
         merged(member, root) AS MATERIALIZED (\
         SELECT up.member, up.at FROM up JOIN graph.entity e ON e.id = up.at WHERE e.merged_into IS NULL), \
         picked AS MATERIALIZED (SELECT e.id, e.case_id, e.schema, e.caption, e.updated_at FROM graph.entity e",
    );
    members(&mut sql, picks, &scope, 0);
    sql.push(")");
    sql
}

/// ` AND` the row is of one of the cases.
pub fn in_scope(sql: &mut Sql, alias: &str, scope: &Scope) {
    if let Some(cases) = scope {
        sql.push(format_args!(" AND {alias}.case_id = ANY(")).push_bind(cases.clone()).push(")");
    }
}

fn e(level: usize) -> String {
    if level == 0 { "e".to_owned() } else { format!("e{level}") }
}

/// ` WHERE …`: `e` is an entity of the set.
fn members(sql: &mut Sql, picks: &Picks, scope: &Scope, level: usize) {
    let e = e(level);
    let scope = narrowed(picks, scope);
    sql.push(format_args!(" WHERE {e}.merged_into IS NULL"));
    in_scope(sql, &e, &scope);
    if !proves_live(picks) {
        // Something known only from a model's proposals isn't in the graph yet, and something
        // whose every value was retracted is no longer. Nearly every entity has a live statement
        // among its first, so asking for one each time beats reading them all; `OFFSET 0` keeps
        // Postgres from turning it into a join.
        sql.push(format_args!(
            " AND (EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = {e}.id AND {LIVE} OFFSET 0) \
             OR {e}.id IN (SELECT m.root FROM merged m JOIN graph.statement st ON st.entity_id = m.member \
             WHERE {LIVE}))"
        ));
    }
    sql.push(" AND ");
    belongs(sql, picks, &scope, level);
}

/// Whether being in the set already takes a live statement.
fn proves_live(picks: &Picks) -> bool {
    match picks {
        Picks::Ids(_) | Picks::List(_) => false,
        Picks::Within(_, inner) => proves_live(inner),
        Picks::Find { tests, .. } => tests.iter().any(|is| matches!(is, Is::Value(_))),
    }
}

/// A condition: `e` is in the set, apart from being alive and in scope.
fn belongs(sql: &mut Sql, picks: &Picks, scope: &Scope, level: usize) {
    let e = e(level);
    match picks {
        Picks::Ids(ids) => {
            sql.push(format_args!("{e}.id IN (SELECT coalesce(m.root, x.id) FROM unnest("));
            sql.push_bind(ids.clone());
            sql.push("::varchar[]) x(id) LEFT JOIN merged m ON m.member = x.id)");
        }
        Picks::List(set_id) => {
            sql.push(format_args!(
                "{e}.id IN (SELECT coalesce(m.root, x.entity_id) FROM graph.entity_set_member x \
                 LEFT JOIN merged m ON m.member = x.entity_id WHERE x.set_id = "
            ));
            sql.push_bind(set_id.clone()).push(")");
        }
        Picks::Within(case_id, inner) => {
            sql.push(format_args!("({e}.case_id = ")).push_bind(case_id.clone()).push(" AND ");
            belongs(sql, inner, scope, level);
            sql.push(")");
        }
        Picks::Find { of, tests } => {
            let not = if *of == Of::Things { "NOT " } else { "" };
            sql.push(format_args!("{not}{e}.schema = ANY("));
            sql.push_bind(heimdall_graph::edges::edge_schemata()).push("::varchar[])");
            for is in tests {
                sql.push(" AND ");
                condition(sql, is, scope, level);
            }
        }
    }
}

/// `is`, as a condition on `e`.
fn condition(sql: &mut Sql, is: &Is, scope: &Scope, level: usize) {
    let e = e(level);
    match is {
        Is::Schema(names) => {
            sql.push(format_args!("{e}.schema = ANY(")).push_bind(names.clone()).push("::varchar[])");
        }
        Is::Case(ids) => {
            sql.push(format_args!("{e}.case_id = ANY(")).push_bind(ids.clone()).push("::varchar[])");
        }
        Is::All(all) => {
            sql.push("(true");
            for is in all {
                sql.push(" AND ");
                condition(sql, is, scope, level);
            }
            sql.push(")");
        }
        Is::Not(inner) => match &**inner {
            Is::Schema(_) | Is::Case(_) => {
                sql.push("NOT ");
                condition(sql, inner, scope, level);
            }
            // Two in a row take each other away; Postgres wouldn't see it.
            Is::Not(is) => condition(sql, is, scope, level),
            _ => {
                sql.push("NOT EXISTS (SELECT 1 FROM (");
                ids(sql, inner, scope, level);
                sql.push(format_args!(") x(id) WHERE x.id = {e}.id)"));
            }
        },
        _ => {
            sql.push(format_args!("{e}.id IN ("));
            ids(sql, is, scope, level);
            sql.push(")");
        }
    }
}

/// `SELECT` of the ids for which `is` holds; it can give one more than once.
fn ids(sql: &mut Sql, is: &Is, scope: &Scope, level: usize) {
    match is {
        Is::Value(value) => values(sql, value, scope),
        Is::Linked(linked) => links(sql, linked, scope, level),
        Is::Mark(marks) => {
            for (n, mark) in marks.iter().enumerate() {
                if n > 0 {
                    sql.push(" UNION ALL ");
                }
                marked(sql, *mark, scope);
            }
        }
        Is::Any(any) if !any.is_empty() => {
            for (n, is) in any.iter().enumerate() {
                if n > 0 {
                    sql.push(" UNION ALL ");
                }
                ids(sql, is, scope, level);
            }
        }
        Is::Any(_) => {
            sql.push("SELECT NULL::varchar WHERE false");
        }
        Is::Schema(_) | Is::Case(_) | Is::All(_) | Is::Not(_) | Is::In(_) => {
            let inner = e(level + 1);
            sql.push(format_args!(
                "SELECT {inner}.id FROM graph.entity {inner} WHERE {inner}.merged_into IS NULL"
            ));
            in_scope(sql, &inner, scope);
            sql.push(" AND ");
            match is {
                Is::In(picks) => belongs(sql, picks, &narrowed(picks, scope), level + 1),
                _ => condition(sql, is, scope, level + 1),
            }
        }
    }
}

/// What a statement `st` has to be to give its entity the mark (docs/12 §6); `None` when the mark
/// doesn't come from a statement.
pub fn says(mark: Mark) -> Option<&'static str> {
    match mark {
        Mark::NeedsYou => None,
        Mark::NotChecked => Some("st.retracted_at IS NULL AND st.ai_status = 'proposed'"),
        Mark::Checked => {
            // An import states its values as the operator's, but nobody looked at each of them.
            Some(
                "st.retracted_at IS NULL \
                 AND ((st.origin = 'operator' AND NOT st.import_only) OR st.ai_status = 'accepted')",
            )
        }
        Mark::RuledOut => Some("st.retracted_at IS NULL AND st.ai_status = 'rejected'"),
    }
}

/// `SELECT` of the entities that have the mark.
pub fn marked(sql: &mut Sql, mark: Mark, scope: &Scope) {
    match says(mark) {
        Some(says) => {
            sql.push(format_args!("SELECT {ROOT} FROM {STATEMENTS} WHERE {says}"));
            in_scope(sql, "st", scope);
        }
        None => {
            sql.push(
                "SELECT coalesce(m.root, x.id) FROM graph.merge_suggestion s \
                 CROSS JOIN LATERAL (VALUES (s.entity_a), (s.entity_b)) x(id) \
                 LEFT JOIN merged m ON m.member = x.id WHERE s.status = 'open'",
            );
            in_scope(sql, "s", scope);
        }
    }
}

/// `SELECT` of the entities with a live statement like `value`.
fn values(sql: &mut Sql, value: &Value, scope: &Scope) {
    let entity = matches!(value.is, Some(Same::Entity(_)));
    sql.push(format_args!("SELECT {ROOT} FROM {STATEMENTS}"));
    if entity {
        sql.push(" LEFT JOIN merged mv ON mv.member = st.value");
    }
    sql.push(format_args!(" WHERE {LIVE}"));
    in_scope(sql, "st", scope);
    any_of(sql, "st.prop", &value.props);
    let kinds: Vec<String> = value.kinds.iter().map(|kind| (*kind).to_owned()).collect();
    any_of(sql, "st.prop_type", &kinds);
    match &value.is {
        None => {}
        Some(Same::Entity(ids)) => {
            sql.push(
                " AND st.prop_type = 'entity' AND coalesce(mv.root, st.value) IN (\
                 SELECT coalesce(m2.root, x.id) FROM unnest(",
            );
            sql.push_bind(ids.clone());
            sql.push("::varchar[]) x(id) LEFT JOIN merged m2 ON m2.member = x.id)");
        }
        Some(Same::Value { forms, exact }) => {
            sql.push(" AND (st.value_norm = ANY(").push_bind(forms.clone());
            sql.push("::text[]) OR (st.value_norm IS NULL AND st.value = ANY(").push_bind(exact.clone());
            sql.push("::text[])))");
        }
    }
    for (part, before) in [(&value.contains, "%"), (&value.starts_with, "")] {
        let Some((folded, given)) = part else { continue };
        let like = |text: &str| {
            let text = text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
            format!("{before}{text}%")
        };
        sql.push(" AND (st.value_norm LIKE ").push_bind(like(folded));
        sql.push(" OR (st.value_norm IS NULL AND st.prop_type <> 'entity' AND st.value ILIKE ");
        sql.push_bind(like(given)).push("))");
    }
    match &value.range {
        None => {}
        Some(Range::Number { from, to }) => {
            // FollowTheMoney keeps some numbers as plain text (`percentage`, `sharesCount`): a
            // property that is named may be one of those.
            let kinds: &[&str] = if value.props.is_empty() { &["number"] } else { &["number", "string"] };
            any_of(sql, "st.prop_type", &kinds.iter().map(|kind| (*kind).to_owned()).collect::<Vec<_>>());
            for (end, op) in [(from, ">="), (to, "<=")] {
                if let Some(end) = end {
                    sql.push(format_args!(" AND {NUMBER} {op} ")).push_bind(end.clone()).push("::numeric");
                }
            }
        }
        Some(Range::Date { from, to, maybe }) => {
            sql.push(" AND st.prop_type = 'date'");
            // Text that is as long as its date is exact, filled up to its first and last moment.
            let first = "(st.value || substr('0000-01-01T00:00:00', length(st.value) + 1)) COLLATE \"C\"";
            let last = "(st.value || substr('9999-12-31T23:59:59', length(st.value) + 1)) COLLATE \"C\"";
            let (low, high) = if *maybe { (last, first) } else { (first, last) };
            if let Some(from) = from {
                sql.push(format_args!(" AND {low} >= ")).push_bind(earliest(from));
            }
            if let Some(to) = to {
                sql.push(format_args!(" AND {high} <= ")).push_bind(latest(to));
            }
        }
    }
    if !value.sources.is_empty() {
        sql.push(" AND (st.adapter = ANY(").push_bind(value.sources.clone());
        sql.push("::varchar[]) OR st.origin = ANY(").push_bind(value.sources.clone()).push("::varchar[]))");
    }
    any_of(sql, "st.evidence_sha256", &value.evidence);
    any_of(sql, "st.run_id", &value.runs);
    span(sql, "st.first_seen", value.first_seen);
    span(sql, "st.last_seen", value.last_seen);
    if let Some(min) = value.min_confidence {
        // Kept as `real`: 0.8 has to pass for 0.8.
        sql.push(" AND st.confidence >= ").push_bind(min).push("::real");
    }
}

fn any_of(sql: &mut Sql, column: &str, list: &[String]) {
    if !list.is_empty() {
        sql.push(format_args!(" AND {column} = ANY(")).push_bind(list.to_vec()).push("::varchar[])");
    }
}

fn span(sql: &mut Sql, column: &str, (from, to): (Option<OffsetDateTime>, Option<OffsetDateTime>)) {
    if let Some(from) = from {
        sql.push(format_args!(" AND {column} >= ")).push_bind(from);
    }
    if let Some(to) = to {
        sql.push(format_args!(" AND {column} <= ")).push_bind(to);
    }
}

/// `SELECT` of the entities with a link like `linked`. Edges already name roots (ADR-0020).
fn links(sql: &mut Sql, linked: &Linked, scope: &Scope, level: usize) {
    sql.push("SELECT l.near FROM (");
    let ways =
        [("ed.source_id", "ed.target_id", Direction::Out), ("ed.target_id", "ed.source_id", Direction::In)];
    for (n, (near, far, way)) in ways.into_iter().enumerate() {
        if n > 0 {
            sql.push(" UNION ALL ");
        }
        sql.push(format_args!(
            "SELECT {near} AS near, {far} AS far, ed.rel_entity_id AS rel FROM graph.edge ed \
             WHERE ed.source_id <> ed.target_id"
        ));
        if linked.direction != Direction::Either && linked.direction != way {
            sql.push(" AND NOT ed.directed");
        }
        in_scope(sql, "ed", scope);
        named(sql, &linked.by);
    }
    sql.push(") l WHERE true");
    for (column, picks) in [("l.far", &linked.to), ("l.rel", &linked.link)] {
        let Some(picks) = picks else { continue };
        let inner = e(level + 1);
        sql.push(format_args!(" AND {column} IN (SELECT {inner}.id FROM graph.entity {inner}"));
        members(sql, picks, scope, level + 1);
        sql.push(")");
    }
    if linked.at_least > 1 {
        sql.push(" GROUP BY l.near HAVING count(DISTINCT l.far) >= ").push_bind(i64::from(linked.at_least));
    }
}

/// ` AND` the edge `ed` is one of these; nothing when there are none.
pub fn named(sql: &mut Sql, by: &[By]) {
    if by.is_empty() {
        return;
    }
    sql.push(" AND (false");
    for by in by {
        sql.push(" OR (");
        match by {
            By::Relation(schemata) => {
                sql.push("ed.prop IS NULL AND ed.schema = ANY(").push_bind(schemata.clone());
                sql.push("::varchar[])");
            }
            By::Prop(prop, holders) => {
                sql.push("ed.prop = ").push_bind(prop.clone());
                if let Some(holders) = holders {
                    sql.push(" AND ed.schema = ANY(").push_bind(holders.clone()).push("::varchar[])");
                }
            }
        }
        sql.push(")");
    }
    sql.push(")");
}

/// `SELECT` of every entity of the set, for a statement that has the common tables.
pub fn all_of(sql: &mut Sql, picks: &Picks, scope: &Scope) {
    sql.push("SELECT e.id FROM graph.entity e");
    members(sql, picks, scope, 0);
}
