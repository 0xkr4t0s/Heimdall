//! Global search over entities, notes, evidence text and job results (CORE-007, M2.9, M2.13),
//! ported from `heimdall/search/service.py`.
//!
//! One ranked list across the generated tsvector columns (`core.fts` in the reference). Snippets
//! come from `ts_headline`, computed for the returned page only. An entity is found by its live
//! statements (not retracted, not an AI proposal waiting or turned down) and ranked by the best of
//! them; entities merged into another are left out. Matching is per statement: every word of the
//! query has to be in one value, and `-word` only rules out the values that hold it (ADR-0019).
//! Tombstoned evidence is never returned.
//!
//! The reference builds its SQL from the kinds asked for and the case filter. Here it is one checked
//! query: each kind's part of the `UNION ALL` is switched on by a parameter and the case filter is
//! `$n IS NULL OR ...`, which selects the same rows in the same order.

use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::pystr;

/// The kinds of hit, in the order the reference lists them.
pub const KINDS: [&str; 4] = ["entity", "note", "evidence", "result"];
/// The most hits one page holds.
pub const MAX_LIMIT: i64 = 100;
/// Where `ts_headline` marks the start and the end of a matched word (private-use characters).
pub const START: char = '\u{e000}';
pub const STOP: char = '\u{e001}';

/// A run of snippet text, matched or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub matched: bool,
}

/// What a hit adds for its kind.
#[derive(Debug, Clone, PartialEq)]
pub enum Detail {
    Entity {
        entity_schema: Option<String>,
    },
    Note,
    Evidence {
        mime: Option<String>,
        adapter: Option<String>,
        derived_from_sha256: Option<String>,
        op: Option<String>,
    },
    Result {
        result_kind: Option<String>,
        adapter: Option<String>,
        run_id: Option<String>,
        job_id: Option<String>,
    },
}

/// One search hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub kind: String,
    /// Entity id, note id, evidence sha256 or result id.
    pub id: String,
    pub case_id: String,
    pub case_title: String,
    pub title: String,
    pub snippet: Vec<Segment>,
    /// `ts_rank_cd` with normalisation 32, a `real`.
    pub rank: f32,
    pub ts: OffsetDateTime,
    pub detail: Detail,
}

/// One page of hits; `next_offset` when there are more.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub items: Vec<Hit>,
    pub next_offset: Option<i64>,
}

/// The best matches for `query` (web-search syntax), best first. `limit` is held to 1..=100;
/// `kinds` empty or `None` means every kind.
pub async fn search(
    conn: &mut PgConnection,
    query: &str,
    case_id: Option<&str>,
    kinds: Option<&[String]>,
    limit: i64,
    offset: i64,
) -> Result<Page, sqlx::Error> {
    let limit = limit.clamp(1, MAX_LIMIT);
    let wanted = |k: &str| kinds.is_none_or(|ks| ks.is_empty() || ks.iter().any(|x| x == k));
    let usable = sqlx::query_scalar!(
        r#"SELECT numnode(websearch_to_tsquery('english'::regconfig, $1) || websearch_to_tsquery('simple'::regconfig, $1)) > 0 AS "usable!""#,
        query
    )
    .fetch_one(&mut *conn)
    .await?;
    if !usable || !KINDS.iter().any(|k| wanted(k)) {
        return Ok(Page { items: Vec::new(), next_offset: None });
    }
    let rows = sqlx::query_file!(
        "queries/search_page.sql",
        query,
        limit + 1,
        offset,
        case_id,
        wanted("entity"),
        wanted("note"),
        wanted("evidence"),
        wanted("result"),
    )
    .fetch_all(&mut *conn)
    .await?;
    let more = rows.len() as i64 > limit;
    let items = rows
        .into_iter()
        .take(usize::try_from(limit).unwrap_or(0))
        .map(|row| {
            let kind = row.kind;
            let (title, detail) = match kind.as_str() {
                "entity" => (
                    row.caption.filter(|c| !c.is_empty()).unwrap_or_else(|| row.id.clone()),
                    Detail::Entity { entity_schema: row.entity_schema },
                ),
                "note" => (note_title(row.note_body.as_deref().unwrap_or("")), Detail::Note),
                "evidence" => (
                    row.original_name.filter(|n| !n.is_empty()).unwrap_or_else(|| {
                        let prefix: String = row.id.chars().take(12).collect();
                        format!("{prefix}…")
                    }),
                    Detail::Evidence {
                        mime: row.mime,
                        adapter: row.evidence_adapter,
                        derived_from_sha256: row.derived_from_sha256,
                        op: row.op,
                    },
                ),
                _ => (
                    row.result_kind.clone().unwrap_or_default(),
                    Detail::Result {
                        result_kind: row.result_kind,
                        adapter: row.result_adapter,
                        run_id: row.run_id,
                        job_id: row.job_id,
                    },
                ),
            };
            Hit {
                kind,
                id: row.id,
                case_id: row.case_id,
                case_title: row.case_title,
                title,
                snippet: segments(row.headline.as_deref().unwrap_or("")),
                rank: row.rank,
                ts: row.ts,
                detail,
            }
        })
        .collect();
    Ok(Page { items, next_offset: more.then(|| offset.saturating_add(limit)) })
}

/// `_note_title`: the first line with text, without leading `#`, `>`, `*`, `-` and spaces, cut at
/// 120 characters with an ellipsis.
pub fn note_title(body: &str) -> String {
    let first = pystr::splitlines(body).into_iter().map(pystr::strip).find(|l| !l.is_empty()).unwrap_or("");
    let first = pystr::strip(first.trim_start_matches(['#', '>', '*', '-', ' ']));
    let count = first.chars().count();
    let mut title: String = first.chars().take(120).collect();
    if count > 120 {
        title.push('…');
    }
    title
}

/// `segments`: `ts_headline` output as plain and matched runs, so no markup ever reaches the UI.
/// Whitespace runs become one space; stray markers are dropped.
pub fn segments(headline: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    for (i, part) in headline.split(START).enumerate() {
        let (matched, plain) = if i == 0 {
            ("", part)
        } else {
            match part.split_once(STOP) {
                Some((m, rest)) => (m, rest),
                None => (part, ""),
            }
        };
        if !matched.is_empty() {
            out.push(Segment { text: pystr::collapse_spaces(matched), matched: true });
        }
        let plain = pystr::collapse_spaces(&plain.replace(STOP, ""));
        if !plain.is_empty() {
            out.push(Segment { text: plain, matched: false });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core007_snippets_have_no_markup() {
        let parts = segments("Tug \u{e000}Volna\u{e001}, berth");
        assert_eq!(
            parts,
            vec![
                Segment { text: "Tug ".into(), matched: false },
                Segment { text: "Volna".into(), matched: true },
                Segment { text: ", berth".into(), matched: false },
            ]
        );
    }

    #[test]
    fn note_titles() {
        assert_eq!(note_title("# Berth 7\n\nCrane"), "Berth 7");
        assert_eq!(note_title(""), "");
        assert_eq!(note_title(&"y".repeat(121)), format!("{}…", "y".repeat(120)));
    }
}
