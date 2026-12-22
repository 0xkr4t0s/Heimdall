//! The append-only, hash-chained audit log, `core.audit_log` (05 §3, CORE-006).
//!
//! `row_hash = SHA-256(prev_hash || canonical_json(row without row_hash))`, with the first row's
//! `prev_hash` being [`GENESIS`]. The bytes hashed are the ones the Python backend hashed
//! (`heimdall.audit.service`), so a chain it began verifies here and continues here.
//!
//! An append takes a transaction-scoped advisory lock, so concurrent writers can't fork the chain,
//! and it happens inside the transaction of the change it records: both are kept or neither is.
//! The database refuses UPDATE, DELETE and TRUNCATE on the table for every role (a trigger), and
//! the runtime role isn't granted them either.

use heimdall_core::canonical::{canonical_json, sha256_hex};
use heimdall_core::logging::redact;
use heimdall_core::timeutil::{py_isoformat, utcnow};
use serde_json::{Map, Value};
use sqlx::{Connection, PgConnection};
use time::{Duration, OffsetDateTime};

/// `prev_hash` of the first row of the chain.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The advisory lock an append holds until its transaction ends ("HEMD"): one chain, one lock.
/// Code that also locks rows takes those first and this last (docs/03 §4, `jobs`).
pub const LOCK_KEY: i64 = 0x4845_4D44;

/// Rows read per query while the chain is verified.
const VERIFY_BATCH: i64 = 1000;

/// Why [`verify_chain`] stopped at a row: it doesn't name the row before it.
pub const PREV_HASH_MISMATCH: &str = "prev_hash does not match the previous row";
/// Why [`verify_chain`] stopped at a row: its content was changed after it was written.
pub const CONTENT_MISMATCH: &str = "row content does not match row_hash";

#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// The lock that keeps the chain in one line lasts as long as the transaction, and the row
    /// belongs in the transaction of the change it records.
    #[error("an audit row is appended inside a transaction, and this connection has none open")]
    NotInTransaction,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// What happened, before it is written: who did what, to which subject, with which details.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// `operator`, `system` or `adapter:<name>`.
    pub actor: String,
    /// E.g. `case.create`.
    pub action: String,
    pub case_id: Option<String>,
    pub subject_type: Option<String>,
    pub subject_id: Option<String>,
    /// Inputs and outputs by id. An entry whose key looks like a secret is stored as `[redacted]`.
    pub details: Map<String, Value>,
}

impl Entry {
    pub fn new(actor: impl Into<String>, action: impl Into<String>) -> Self {
        Self {
            actor: actor.into(),
            action: action.into(),
            case_id: None,
            subject_type: None,
            subject_id: None,
            details: Map::new(),
        }
    }

    pub fn case(mut self, case_id: impl Into<String>) -> Self {
        self.case_id = Some(case_id.into());
        self
    }

    pub fn subject(mut self, subject_type: impl Into<String>, subject_id: impl Into<String>) -> Self {
        self.subject_type = Some(subject_type.into());
        self.subject_id = Some(subject_id.into());
        self
    }

    /// Adds one detail.
    pub fn detail(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.details.insert(key.into(), value.into());
        self
    }

    /// Replaces the details.
    pub fn details(mut self, details: Map<String, Value>) -> Self {
        self.details = details;
        self
    }
}

/// A row of `core.audit_log`.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditRow {
    pub id: i64,
    pub ts: OffsetDateTime,
    pub actor: String,
    pub action: String,
    pub case_id: Option<String>,
    pub subject_type: Option<String>,
    pub subject_id: Option<String>,
    /// The details, to read. The hash is made from `canonical_details`, not from this.
    pub details: Value,
    pub prev_hash: String,
    pub row_hash: String,
    /// `details` as it is hashed. For a row read from Postgres this is made from the stored text,
    /// which holds numbers `details` can't (see [`canonical_stored`]).
    canonical_details: String,
}

impl AuditRow {
    /// The hash this row's content gives. It equals `row_hash` unless the row was changed.
    pub fn content_hash(&self) -> String {
        row_hash(
            &self.prev_hash,
            self.ts,
            &self.actor,
            &self.action,
            self.case_id.as_deref(),
            self.subject_type.as_deref(),
            self.subject_id.as_deref(),
            &self.canonical_details,
        )
    }

    /// What is hashed after `prev_hash`: the row without `id` and `row_hash`, as canonical JSON. A
    /// copy of the log that carries this text can be checked without the database (05 §7).
    pub fn canonical_row(&self) -> String {
        canonical_row(
            &self.prev_hash,
            self.ts,
            &self.actor,
            &self.action,
            self.case_id.as_deref(),
            self.subject_type.as_deref(),
            self.subject_id.as_deref(),
            &self.canonical_details,
        )
    }
}

/// `SHA-256(prev_hash || canonical_json(row without row_hash))`.
#[allow(clippy::too_many_arguments)]
fn row_hash(
    prev_hash: &str,
    ts: OffsetDateTime,
    actor: &str,
    action: &str,
    case_id: Option<&str>,
    subject_type: Option<&str>,
    subject_id: Option<&str>,
    canonical_details: &str,
) -> String {
    let row =
        canonical_row(prev_hash, ts, actor, action, case_id, subject_type, subject_id, canonical_details);
    sha256_hex(format!("{prev_hash}{row}"))
}

/// The row's canonical JSON, put together here, keys in order, because the details arrive already
/// canonical.
#[allow(clippy::too_many_arguments)]
fn canonical_row(
    prev_hash: &str,
    ts: OffsetDateTime,
    actor: &str,
    action: &str,
    case_id: Option<&str>,
    subject_type: Option<&str>,
    subject_id: Option<&str>,
    canonical_details: &str,
) -> String {
    let text = |value: &str| canonical_json(&Value::String(value.to_owned()));
    let optional = |value: Option<&str>| value.map_or_else(|| "null".to_owned(), text);
    format!(
        r#"{{"action":{},"actor":{},"case_id":{},"details":{},"prev_hash":{},"subject_id":{},"subject_type":{},"ts":{}}}"#,
        text(action),
        text(actor),
        optional(case_id),
        canonical_details,
        text(prev_hash),
        optional(subject_id),
        optional(subject_type),
        text(&py_isoformat(ts)),
    )
}

/// Starts a string that stands in for a number in [`canonical_stored`]. Postgres refuses U+0000
/// in jsonb text, so no stored string begins with it.
const MARK: &str = "\\u0000";

/// The canonical JSON of details as Postgres holds them, with every number read as Python's `json`
/// module reads it, which is how the Python backend verified its chain:
///
/// - digits alone are an integer of any size, written back digit for digit. `serde_json` turns one
///   beyond 64 bits into a float, which would print differently.
/// - anything with a fraction or an exponent is a float; one too large for a float is `Infinity`.
///
/// jsonb keeps numbers as decimals, so a float `append` hashed as `1e+16` comes back as the
/// integer `10000000000000000` and no longer matches its hash, here as in Python.
///
/// `None` when the text isn't JSON, which a jsonb column never holds.
fn canonical_stored(details: &str) -> Option<String> {
    let (marked, any_marked) = mark_python_numbers(details);
    let value: Value = serde_json::from_str(&marked).ok()?;
    let canonical = canonical_json(&value);
    Some(if any_marked { unmark(&canonical) } else { canonical })
}

/// Replaces each number `serde_json` would read differently from Python by a marked string that
/// holds the text Python writes for it.
fn mark_python_numbers(json: &str) -> (String, bool) {
    let mut out = String::with_capacity(json.len());
    let mut any_marked = false;
    let mut rest = json;
    while let Some(first) = rest.chars().next() {
        if first == '"' {
            let end = string_end(rest);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
        } else if first == '-' || first.is_ascii_digit() {
            let end = rest.find(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c))).unwrap_or(rest.len());
            let token = &rest[..end];
            match python_number(token) {
                Some(written) => {
                    any_marked = true;
                    out.push('"');
                    out.push_str(MARK);
                    out.push_str(&written);
                    out.push('"');
                }
                None => out.push_str(token),
            }
            rest = &rest[end..];
        } else {
            out.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
    (out, any_marked)
}

/// Where the string literal that `json` begins with ends, past its closing quote.
fn string_end(json: &str) -> usize {
    let mut escaped = false;
    for (index, c) in json.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return index + 1,
            _ => {}
        }
    }
    json.len()
}

/// What Python writes for a number token, when that differs from what `serde_json` makes of it.
fn python_number(token: &str) -> Option<String> {
    let is_integer = token.bytes().all(|byte| byte == b'-' || byte.is_ascii_digit());
    if is_integer {
        let fits = token.parse::<i64>().is_ok() || token.parse::<u64>().is_ok();
        return (!fits).then(|| token.to_owned());
    }
    match token.parse::<f64>() {
        Ok(float) if float == f64::INFINITY => Some("Infinity".to_owned()),
        Ok(float) if float == f64::NEG_INFINITY => Some("-Infinity".to_owned()),
        _ => None,
    }
}

/// Turns the marked strings of [`mark_python_numbers`] back into bare numbers in canonical JSON.
fn unmark(canonical: &str) -> String {
    let opening = format!("\"{MARK}");
    let mut out = String::with_capacity(canonical.len());
    let mut rest = canonical;
    while let Some(at) = rest.find(&opening) {
        out.push_str(&rest[..at]);
        let number = &rest[at + opening.len()..];
        let end = number.find('"').unwrap_or(number.len());
        out.push_str(&number[..end]);
        rest = number.get(end + 1..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

/// Appends one row to the chain. The caller's transaction decides whether it stays: call this in
/// the transaction of the change the row records.
pub async fn append(conn: &mut PgConnection, entry: Entry) -> Result<AuditRow, AuditError> {
    if !conn.is_in_transaction() {
        return Err(AuditError::NotInTransaction);
    }
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *conn).await?;
    let prev_hash = sqlx::query_scalar!("SELECT row_hash FROM core.audit_log ORDER BY id DESC LIMIT 1")
        .fetch_optional(&mut *conn)
        .await?
        .unwrap_or_else(|| GENESIS.to_owned());
    let details = redact(&Value::Object(entry.details), None);
    // Postgres keeps microseconds, so the time hashed is the time stored.
    let now = utcnow();
    let ts = now - Duration::nanoseconds(i64::from(now.nanosecond() % 1000));
    let canonical_details = canonical_json(&details);
    let row_hash = row_hash(
        &prev_hash,
        ts,
        &entry.actor,
        &entry.action,
        entry.case_id.as_deref(),
        entry.subject_type.as_deref(),
        entry.subject_id.as_deref(),
        &canonical_details,
    );
    let id = sqlx::query_scalar!(
        "INSERT INTO core.audit_log \
         (ts, actor, action, case_id, subject_type, subject_id, details, prev_hash, row_hash) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
        ts,
        entry.actor,
        entry.action,
        entry.case_id,
        entry.subject_type,
        entry.subject_id,
        details,
        prev_hash,
        row_hash,
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(AuditRow {
        id,
        ts,
        actor: entry.actor,
        action: entry.action,
        case_id: entry.case_id,
        subject_type: entry.subject_type,
        subject_id: entry.subject_id,
        details,
        prev_hash,
        row_hash,
        canonical_details,
    })
}

/// What [`verify_chain`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainReport {
    pub ok: bool,
    /// Rows that checked out, counted from the start of the chain.
    pub checked: u64,
    /// The first row that doesn't check out.
    pub broken_at_id: Option<i64>,
    /// [`PREV_HASH_MISMATCH`] or [`CONTENT_MISMATCH`].
    pub reason: Option<&'static str>,
}

/// Walks the whole chain in id order and reports the first break.
pub async fn verify_chain(conn: &mut PgConnection) -> Result<ChainReport, AuditError> {
    verify_chain_in_batches(conn, VERIFY_BATCH).await
}

/// [`verify_chain`], reading `batch` rows per query.
pub async fn verify_chain_in_batches(conn: &mut PgConnection, batch: i64) -> Result<ChainReport, AuditError> {
    let mut expected_prev = GENESIS.to_owned();
    let mut checked = 0;
    let mut last_id = 0;
    loop {
        let rows = read(conn, last_id, batch).await?;
        if rows.is_empty() {
            return Ok(ChainReport { ok: true, checked, broken_at_id: None, reason: None });
        }
        for row in rows {
            let broken =
                |reason| ChainReport { ok: false, checked, broken_at_id: Some(row.id), reason: Some(reason) };
            if row.prev_hash != expected_prev {
                return Ok(broken(PREV_HASH_MISMATCH));
            }
            if row.content_hash() != row.row_hash {
                return Ok(broken(CONTENT_MISMATCH));
            }
            checked += 1;
            last_id = row.id;
            expected_prev = row.row_hash;
        }
    }
}

/// Up to `limit` rows with an id above `after_id`, in id order.
pub async fn read(conn: &mut PgConnection, after_id: i64, limit: i64) -> Result<Vec<AuditRow>, AuditError> {
    let rows = sqlx::query!(
        r#"SELECT id, ts, actor, action, case_id, subject_type, subject_id, details::text AS "details!",
                  prev_hash, row_hash
           FROM core.audit_log WHERE id > $1 ORDER BY id LIMIT $2"#,
        after_id,
        limit.max(1),
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            stored_row(
                row.id,
                row.ts,
                row.actor,
                row.action,
                row.case_id,
                row.subject_type,
                row.subject_id,
                &row.details,
                row.prev_hash,
                row.row_hash,
            )
        })
        .collect())
}

/// Every row of one case, in id order. Rows of other cases lie between them in the chain, so their
/// `prev_hash` need not be the `row_hash` of the row before.
pub async fn read_case(conn: &mut PgConnection, case_id: &str) -> Result<Vec<AuditRow>, AuditError> {
    let rows = sqlx::query!(
        r#"SELECT id, ts, actor, action, case_id, subject_type, subject_id, details::text AS "details!",
                  prev_hash, row_hash
           FROM core.audit_log WHERE case_id = $1 ORDER BY id"#,
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            stored_row(
                row.id,
                row.ts,
                row.actor,
                row.action,
                row.case_id,
                row.subject_type,
                row.subject_id,
                &row.details,
                row.prev_hash,
                row.row_hash,
            )
        })
        .collect())
}

/// A row as Postgres holds it, `details` being its jsonb text.
#[allow(clippy::too_many_arguments)]
fn stored_row(
    id: i64,
    ts: OffsetDateTime,
    actor: String,
    action: String,
    case_id: Option<String>,
    subject_type: Option<String>,
    subject_id: Option<String>,
    details: &str,
    prev_hash: String,
    row_hash: String,
) -> AuditRow {
    AuditRow {
        id,
        ts,
        actor,
        action,
        case_id,
        subject_type,
        subject_id,
        // A number beyond what a float holds can't be parsed: the row is shown without details and
        // still hashed exactly, from `canonical_details`.
        details: serde_json::from_str(details).unwrap_or(Value::Null),
        prev_hash,
        row_hash,
        // Text that isn't JSON hashes as nothing does, so the row is reported as changed.
        canonical_details: canonical_stored(details).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use time::macros::datetime;

    use super::*;

    #[test]
    fn genesis_is_64_zeros() {
        assert_eq!(GENESIS.len(), 64);
        assert!(GENESIS.bytes().all(|byte| byte == b'0'));
        assert_eq!(LOCK_KEY, i64::from(u32::from_be_bytes(*b"HEMD")));
    }

    #[test]
    fn an_entry_is_built_step_by_step() {
        let entry = Entry::new("operator", "case.create")
            .case("c1")
            .subject("case", "c1")
            .detail("title", "A")
            .detail("n", 2);
        assert_eq!(entry.case_id.as_deref(), Some("c1"));
        assert_eq!(entry.subject_type.as_deref(), Some("case"));
        assert_eq!(entry.subject_id.as_deref(), Some("c1"));
        assert_eq!(Value::Object(entry.details), json!({"title": "A", "n": 2}));
    }

    fn row() -> AuditRow {
        stored_row(
            1,
            datetime!(2026-10-03 12:00:00 UTC),
            "operator".to_owned(),
            "case.create".to_owned(),
            Some("c1".to_owned()),
            None,
            None,
            r#"{"title": "A"}"#,
            GENESIS.to_owned(),
            String::new(),
        )
    }

    #[test]
    fn the_hash_covers_the_previous_hash_and_the_canonical_row() {
        let canonical = concat!(
            r#"{"action":"case.create","actor":"operator","case_id":"c1","details":{"title":"A"},"#,
            r#""prev_hash":"0000000000000000000000000000000000000000000000000000000000000000","#,
            r#""subject_id":null,"subject_type":null,"ts":"2026-10-03T12:00:00+00:00"}"#,
        );
        assert_eq!(row().canonical_row(), canonical);
        assert_eq!(row().content_hash(), sha256_hex(format!("{GENESIS}{canonical}")));
    }

    #[test]
    fn the_row_is_hashed_as_canonical_json_of_the_whole_row() {
        // The payload is assembled by hand; it must be what canonical JSON of the row gives, also
        // for text that needs escaping.
        let mut row = row();
        row.actor = "adapter:\"x\"\n".to_owned();
        row.action = "Zürich → 東京 😀".to_owned();
        row.subject_type = Some("a\\b".to_owned());
        row.subject_id = Some("\u{1}".to_owned());
        let payload = json!({
            "ts": py_isoformat(row.ts),
            "actor": row.actor,
            "action": row.action,
            "case_id": row.case_id,
            "subject_type": row.subject_type,
            "subject_id": row.subject_id,
            "details": row.details,
            "prev_hash": row.prev_hash,
        });
        assert_eq!(row.content_hash(), sha256_hex(format!("{GENESIS}{}", canonical_json(&payload))));
    }

    #[test]
    fn every_field_changes_the_hash() {
        let base = row().content_hash();
        let changes: [fn(&mut AuditRow); 8] = [
            |row| row.ts += Duration::microseconds(1),
            |row| row.actor.push('x'),
            |row| row.action.push('x'),
            |row| row.case_id = None,
            |row| row.subject_type = Some("case".to_owned()),
            |row| row.subject_id = Some("c1".to_owned()),
            |row| row.canonical_details = r#"{"title":"B"}"#.to_owned(),
            |row| row.prev_hash = "1".repeat(64),
        ];
        for change in changes {
            let mut changed = row();
            change(&mut changed);
            assert_ne!(changed.content_hash(), base);
        }
        // The id and the stored hash are not part of what is hashed.
        let mut same = row();
        same.id = 99;
        same.row_hash = "f".repeat(64);
        assert_eq!(same.content_hash(), base);
    }

    #[test]
    fn stored_numbers_are_read_as_python_reads_them() {
        let cases = [
            // What serde_json reads the same way is left alone.
            (
                r#"{"b": 1, "a": [1.0, -2.5, 0.0000001, 18446744073709551615, -9223372036854775808]}"#,
                r#"{"a":[1.0,-2.5,1e-07,18446744073709551615,-9223372036854775808],"b":1}"#,
            ),
            // A float that came back from jsonb as digits is an integer, written digit for digit.
            (r#"{"n": 10000000000000000}"#, r#"{"n":10000000000000000}"#),
            // Integers beyond 64 bits keep every digit.
            (
                r#"[18446744073709551616, -9223372036854775809, 62445661456285610000000000000000000000]"#,
                r#"[18446744073709551616,-9223372036854775809,62445661456285610000000000000000000000]"#,
            ),
            // The same digits with a fraction are a float.
            (
                r#"[18446744073709551616.0, 62445661456285610000000000000000000000.5]"#,
                r#"[1.8446744073709552e+19,6.244566145628561e+37]"#,
            ),
            // Digits inside strings and keys are text.
            (
                r#"{"18446744073709551616": "99999999999999999999 \" 88888888888888888888"}"#,
                r#"{"18446744073709551616":"99999999999999999999 \" 88888888888888888888"}"#,
            ),
            (r#"{"a\\": 99999999999999999999, "b": "\\"}"#, r#"{"a\\":99999999999999999999,"b":"\\"}"#),
            (r#"{}"#, r#"{}"#),
        ];
        for (stored, canonical) in cases {
            assert_eq!(canonical_stored(stored).as_deref(), Some(canonical), "{stored}");
        }
        // Too large for a float: Python reads infinity and writes it so.
        let huge = format!("[{}.5, -{}.5]", "9".repeat(400), "9".repeat(400));
        assert_eq!(canonical_stored(&huge).as_deref(), Some("[Infinity,-Infinity]"));
        assert_eq!(canonical_stored("not json"), None);
    }

    #[test]
    fn a_row_keeps_its_exact_details_for_hashing() {
        let mut big = row();
        big.canonical_details = canonical_stored(r#"{"n": 99999999999999999999}"#).unwrap();
        let mut float = row();
        float.canonical_details = canonical_stored(r#"{"n": 99999999999999999999.0}"#).unwrap();
        assert_ne!(big.content_hash(), float.content_hash());
    }

    /// The rows the Python backend wrote (`scripts/rust_parity/store_fixtures.py`) hash here to
    /// what it stored, and the rows it reports as changed are changed here too, without a
    /// database. `tests/parity.rs` does the same through Postgres.
    #[test]
    fn rows_python_wrote_hash_the_same_here() {
        let fixture: Value = serde_json::from_str(include_str!("../tests/fixtures/audit.json")).unwrap();
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let rows: Vec<&Value> =
            ["rows", "quirk_rows"].iter().flat_map(|key| fixture[key].as_array().unwrap()).collect();
        assert_eq!(rows.len(), 13);
        let mut previous = GENESIS.to_owned();
        let mut verified = 0;
        for row in rows {
            let verifies = row["verifies"].as_bool().unwrap();
            let row = stored_row(
                row["id"].as_i64().unwrap(),
                heimdall_core::timeutil::parse_py_isoformat(row["ts"].as_str().unwrap()).unwrap(),
                text(&row["actor"]).unwrap(),
                text(&row["action"]).unwrap(),
                text(&row["case_id"]),
                text(&row["subject_type"]),
                text(&row["subject_id"]),
                row["details"].as_str().unwrap(),
                text(&row["prev_hash"]).unwrap(),
                text(&row["row_hash"]).unwrap(),
            );
            assert_eq!(row.prev_hash, previous, "row {}", row.id);
            assert_eq!(row.content_hash() == row.row_hash, verifies, "row {}", row.id);
            verified += u32::from(verifies);
            previous = row.row_hash;
        }
        // Ten intact rows and the empty one after the two that Python reports as changed.
        assert_eq!(verified, 11);
    }
}
