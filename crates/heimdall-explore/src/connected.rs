//! The most connected things of a set (GRAPH-012): which of its entities have links to the most
//! different things, and by what.

use std::collections::HashMap;

use heimdall_ftm::model;
use heimdall_http::problem::LocPart;
use sqlx::{PgConnection, Row};

use crate::check::{Picks, check_by};
use crate::error::{ExploreError, Result};
use crate::query::{Connected, Direction, Of};
use crate::run::{Asked, fetch};
use crate::sql::{self, Scope};

#[derive(Debug, Clone, PartialEq)]
pub struct Ranked {
    /// Entities in the set.
    pub total: i64,
    /// Those with a link that counts.
    pub linked: i64,
    /// The most connected first.
    pub items: Vec<Degree>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Degree {
    pub id: String,
    pub case_id: String,
    pub case_title: String,
    pub schema: String,
    pub caption: String,
    /// Different things it is linked to.
    pub things: i64,
    /// Links to them: a thing can be linked in several ways.
    pub links: i64,
    /// The links by what they are, the commonest first.
    pub by: Vec<Way>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way {
    /// As a search names it: a relationship (`Ownership`) or a property (`owner`).
    pub name: String,
    pub label: String,
    pub links: i64,
}

/// The `limit` most connected entities of `query`'s set. Only links to things that are in the graph
/// count, and those stay in a case.
pub async fn connected(
    conn: &mut PgConnection,
    query: &Connected,
    limit: usize,
    loc: &[LocPart],
    scope: Scope,
) -> Result<Ranked> {
    let part = |name: &str| [loc, &[name.into()]].concat();
    let asked = Asked::new(conn, &query.set, &part("set"), scope.clone()).await?;
    let by = check_by(&query.by, &part("by")).map_err(ExploreError::Invalid)?;
    let to = match &query.to {
        Some(to) => Some(Asked::new(conn, to, &part("to"), scope).await?.picks),
        None => None,
    };
    // Whatever `to` holds, a link's other end is a thing: a relationship is the link.
    let things = Picks::Find { of: Of::Things, tests: to.map(crate::check::Is::In).into_iter().collect() };
    let cases = asked.cases();

    let mut sql = asked.sql();
    sql.push(", far AS MATERIALIZED (");
    sql::all_of(&mut sql, &things, &cases);
    sql.push("), l AS MATERIALIZED (SELECT x.near, x.far, x.name, x.label FROM (");
    let ways = [("source_id", "target_id", Direction::Out), ("target_id", "source_id", Direction::In)];
    for (n, (near, far, way)) in ways.into_iter().enumerate() {
        sql.push(if n > 0 { " UNION ALL " } else { "" });
        sql.push(format_args!(
            "SELECT ed.{near} AS near, ed.{far} AS far, coalesce(ed.prop, ed.schema) AS name, \
             ed.schema AS label FROM graph.edge ed WHERE ed.source_id <> ed.target_id"
        ));
        if query.direction != Direction::Either && query.direction != way {
            sql.push(" AND NOT ed.directed");
        }
        sql::in_scope(&mut sql, "ed", &cases);
        sql::named(&mut sql, &by);
    }
    sql.push(
        ") x JOIN picked ON picked.id = x.near JOIN far ON far.id = x.far), \
         n AS MATERIALIZED (SELECT near, count(DISTINCT far) AS things, count(*) AS links FROM l GROUP BY near), \
         best AS MATERIALIZED (SELECT * FROM n ORDER BY things DESC, links DESC, near LIMIT ",
    );
    sql.push_bind(i64::try_from(limit).unwrap_or(i64::MAX));
    sql.push(
        ") SELECT (SELECT count(*) FROM picked) AS total, (SELECT count(*) FROM n) AS linked, x.* \
         FROM (SELECT 1) one LEFT JOIN (SELECT b.*, p.case_id, c.title, p.schema, p.caption, w.name, w.label, w.n \
         FROM best b JOIN picked p ON p.id = b.near JOIN core.\"case\" c ON c.id = p.case_id \
         JOIN (SELECT near, name, min(label) AS label, count(*) AS n FROM l \
         WHERE near IN (SELECT near FROM best) GROUP BY near, name) w ON w.near = b.near) x ON true \
         ORDER BY x.things DESC, x.links DESC, x.near, x.n DESC, x.name",
    );
    let mut out = Ranked { total: 0, linked: 0, items: Vec::new() };
    let mut at: HashMap<String, usize> = HashMap::new();
    for row in fetch(conn, sql).await? {
        (out.total, out.linked) = (row.try_get("total")?, row.try_get("linked")?);
        let Some(id) = row.try_get::<Option<String>, _>("near")? else { continue };
        let at = match at.get(&id) {
            Some(at) => *at,
            None => {
                out.items.push(Degree {
                    id: id.clone(),
                    case_id: row.try_get("case_id")?,
                    case_title: row.try_get("title")?,
                    schema: row.try_get("schema")?,
                    caption: row.try_get("caption")?,
                    things: row.try_get("things")?,
                    links: row.try_get("links")?,
                    by: Vec::new(),
                });
                at.insert(id, out.items.len() - 1);
                out.items.len() - 1
            }
        };
        let (name, schema): (String, String) = (row.try_get("name")?, row.try_get("label")?);
        let label = model().get(&schema).map_or_else(String::new, |s| match s.get(&name) {
            Some(prop) => prop.label.clone(),
            None => s.label.clone(),
        });
        out.items[at].by.push(Way { name, label, links: row.try_get("n")? });
    }
    Ok(out)
}
