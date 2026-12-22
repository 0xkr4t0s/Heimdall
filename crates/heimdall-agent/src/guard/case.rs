//! What a case has on record that a call of one of its investigations must not send on by itself.

use heimdall_geoint_types::{PrivateKind, PrivateValue};
use serde_json::{Map, Value};
use sqlx::PgConnection;

use crate::guard::private::{Fact, Private};

/// The private values of the case for the calls of this investigation.
///
/// What the investigation's own tools found isn't private in it: it came from outside, and the agent goes
/// on from it. What the operator wrote to this investigation, or marked in its picture, is what the agent
/// was asked to look into.
pub async fn load(
    conn: &mut PgConnection,
    case_id: &str,
    investigation_id: &str,
) -> Result<Private, sqlx::Error> {
    let facts = sqlx::query!(
        r#"SELECT DISTINCT s.value, s.prop_type, s.prop,
                  (s.prop_type = 'name' AND e.base_schema = 'Person') AS "person!"
           FROM graph.statement s JOIN graph.entity e ON e.id = s.entity_id AND e.case_id = s.case_id
           WHERE s.case_id = $1 AND s.retracted_at IS NULL
             AND (s.prop_type IN ('name', 'address', 'phone', 'email', 'identifier', 'url', 'ip')
                  OR s.prop IN ('lastName', 'fatherName', 'motherName', 'username', 'password', 'street'))
             AND NOT EXISTS (
                 SELECT 1 FROM jobs.adapter_run r JOIN jobs.job j ON j.id = r.job_id
                 WHERE r.id = s.run_id AND j.investigation_id = $2)
           ORDER BY s.value"#,
        case_id,
        investigation_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let facts = facts.into_iter().map(|f| {
        let kind = match (f.prop_type.as_str(), f.prop.as_str()) {
            ("address", _) | (_, "street") => PrivateKind::Address,
            ("phone" | "email" | "url" | "ip", _) | (_, "username" | "password") => PrivateKind::Contact,
            ("identifier", _) => PrivateKind::Number,
            _ => PrivateKind::Name,
        };
        Fact { kind, value: f.value, person: f.person }
    });
    let texts = sqlx::query_scalar!(
        r#"SELECT title AS "text!" FROM core."case" WHERE id = $1
           UNION ALL SELECT description FROM core."case" WHERE id = $1 AND description IS NOT NULL
           UNION ALL SELECT body_md FROM core.note WHERE case_id = $1
           UNION ALL SELECT value FROM graph.statement
               WHERE case_id = $1 AND retracted_at IS NULL AND origin = 'operator' AND prop_type = 'text'
           UNION ALL SELECT s.payload->>'text'
               FROM geoint.step s JOIN geoint.investigation i ON i.id = s.investigation_id
               WHERE i.case_id = $1 AND i.id <> $2 AND s.kind = 'operator' AND s.payload->>'text' IS NOT NULL
           UNION ALL SELECT goal FROM geoint.investigation
               WHERE case_id = $1 AND id <> $2 AND goal IS NOT NULL"#,
        case_id,
        investigation_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let asked = sqlx::query_scalar!(
        r#"SELECT goal AS "text!" FROM geoint.investigation WHERE id = $1 AND goal IS NOT NULL
           UNION ALL SELECT payload->>'text' FROM geoint.step
               WHERE investigation_id = $1 AND kind = 'operator'
                 AND payload->>'action' IN ('feedback', 'plan.approve', 'plan.send_back')
                 AND payload->>'text' IS NOT NULL
           UNION ALL SELECT summary || ' ' || value::text FROM geoint.clue
               WHERE investigation_id = $1 AND origin = 'operator'"#,
        investigation_id
    )
    .fetch_all(conn)
    .await?;
    Ok(Private::new(facts, &texts, &asked))
}

/// The files of the case a call names that have nothing to do with the investigation. Its subject, what
/// its own tools captured, and what was made from either, are its own.
pub async fn other_evidence(
    conn: &mut PgConnection,
    case_id: &str,
    investigation_id: &str,
    input: &Map<String, Value>,
) -> Result<Vec<PrivateValue>, sqlx::Error> {
    let mut named = Vec::new();
    for (name, value) in input {
        hashes(name, value, &mut named);
    }
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let sha256s: Vec<String> = named.iter().map(|(_, sha256)| sha256.clone()).collect();
    let others = sqlx::query_scalar!(
        r#"WITH RECURSIVE line AS (
               SELECT sha256 AS named, sha256, derived_from_sha256, run_id FROM evidence.item
               WHERE case_id = $1 AND sha256 = ANY($3)
               UNION
               SELECT l.named, i.sha256, i.derived_from_sha256, i.run_id
               FROM line l JOIN evidence.item i ON i.case_id = $1 AND i.sha256 = l.derived_from_sha256)
           SELECT named AS "named!" FROM line GROUP BY named
           HAVING NOT bool_or(
               sha256 IS NOT DISTINCT FROM (SELECT subject_sha256 FROM geoint.investigation WHERE id = $2)
               OR (derived_from_sha256 IS NULL AND EXISTS (
                   SELECT 1 FROM jobs.adapter_run r JOIN jobs.job j ON j.id = r.job_id
                   WHERE r.id = line.run_id AND j.investigation_id = $2)))"#,
        case_id,
        investigation_id,
        &sha256s
    )
    .fetch_all(conn)
    .await?;
    let other = |(_, sha256): &(String, String)| others.contains(sha256);
    let value = |(field, value): (String, String)| PrivateValue { kind: PrivateKind::Evidence, value, field };
    Ok(named.into_iter().filter(other).map(value).collect())
}

/// The SHA-256 values in an input with the field each is in.
fn hashes(at: &str, value: &Value, out: &mut Vec<(String, String)>) {
    match value {
        Value::String(text) if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) => {
            out.push((at.to_owned(), text.to_ascii_lowercase()));
        }
        Value::Array(items) => items.iter().for_each(|v| hashes(at, v, out)),
        Value::Object(fields) => fields.iter().for_each(|(k, v)| hashes(&format!("{at}.{k}"), v, out)),
        _ => {}
    }
}
