//! What `heimdall-c2pa` printed, read into the result: pure, no I/O.
//!
//! A manifest is text somebody signed, so any part may be missing or of an odd type. Such a part is
//! left out of the result; the evidence item keeps the whole report.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::Value;

/// What the reader concluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// No manifest in the file. Proves nothing.
    None,
    /// Only a link to a manifest kept elsewhere, which is not fetched.
    Remote,
    /// The manifest or the file could not be read.
    Unreadable,
    /// The checks failed: changed after signing, a broken signature, a certificate out of its time.
    Invalid,
    /// The checks passed, but nobody vouches for the signer.
    Valid,
    /// The checks passed and the signer is on a trust list.
    Trusted,
}

/// Who signed a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Signer {
    /// The certificate's common name.
    pub name: Option<String>,
    /// The certificate's organisation.
    pub organization: Option<String>,
    pub serial: Option<String>,
    pub algorithm: Option<String>,
    /// The time stamp on the signature; none when it carries none.
    pub time: Option<String>,
    /// Whether the time stamp's authority is on the trust list. Known for the file's own manifest.
    pub time_trusted: Option<bool>,
    /// From a revocation answer stored in the manifest; none is asked for.
    pub revoked: Option<bool>,
}

/// One thing the signer says was done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Action {
    /// For example `c2pa.created`.
    pub action: String,
    pub when: Option<String>,
    pub software: Option<String>,
    /// The last part of the IPTC digital source type, for example `digitalCapture`.
    pub source_type: Option<String>,
    pub description: Option<String>,
}

/// A file this one was made from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ingredient {
    pub title: Option<String>,
    pub format: Option<String>,
    /// `parentOf`, `componentOf` or `inputTo`.
    pub relationship: Option<String>,
    /// Its own manifest, when it has one in this file.
    pub manifest: Option<String>,
    /// The checks it failed when this file was made, as the signer recorded them. They don't count
    /// against this file, whose own signature can hold all the same.
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Manifest {
    pub label: String,
    pub title: Option<String>,
    /// The program that wrote the claim.
    pub generator: Option<String>,
    pub signer: Option<Signer>,
    pub actions: Vec<Action>,
    pub ingredients: Vec<Ingredient>,
}

/// A check that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// A C2PA status code, for example `assertion.dataHash.mismatch`.
    pub code: String,
    pub explanation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub status: Status,
    /// What the status does and does not tell, in plain words.
    pub meaning: String,
    pub remote_url: Option<String>,
    /// The file's own manifest first, then those of the files it was made from.
    pub manifests: Vec<Manifest>,
    pub problems: Vec<Problem>,
    /// A file this one was made from had failed its own checks.
    pub broken_ingredient: bool,
    /// A manifest says AI made some or all of the picture.
    pub ai_claimed: bool,
}

/// Why a report gives no [`Reading`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportError {
    /// The file's format has no place for Content Credentials, or none the reader knows.
    Unsupported,
    /// Not a report of `heimdall-c2pa`.
    Malformed,
}

const NONE: &str = "This file has no Content Credentials. That proves nothing: most files never had any, and many \
                    sites and apps remove them.";
const REMOTE: &str = "This file only links to Content Credentials kept elsewhere. Heimdall did not fetch them, so \
                      nothing about them is checked.";
const TRUSTED: &str = "The signature holds, the file has not changed since it was signed, and the signer is on the \
                       trust list. What the manifest says is still the signer's word.";
const VALID: &str = "The signature holds and the file has not changed since it was signed, but the signer is not on \
                     the trust list. Anyone can make such a signature under any name.";
const CHANGED: &str = "The Content Credentials don't match this file: it, or its manifest, was changed after signing. \
                       Don't rely on what they say.";
const FAILED: &str = "The Content Credentials failed their checks. Don't rely on what they say.";
const BAD_INGREDIENT: &str = " A file it was made from had already failed its own checks, so don't rely on what that \
                              file's credentials say.";
const NO_REVOCATION: &str = " Whether the signer's certificate was revoked was not checked.";

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// `{"name", "version"}` as one string, or a plain string.
fn software(value: &Value) -> Option<String> {
    if let Some(name) = value.as_str() {
        return Some(name.trim().to_owned()).filter(|s| !s.is_empty());
    }
    let name = text(value, "name")?;
    Some(text(value, "version").map_or_else(|| name.clone(), |version| format!("{name} {version}")))
}

fn actions(manifest: &Value) -> Vec<Action> {
    items(manifest, "assertions")
        .iter()
        // `c2pa.actions`, `c2pa.actions.v2`.
        .filter(|a| a.get("label").and_then(Value::as_str).is_some_and(|l| l.starts_with("c2pa.actions")))
        .filter_map(|a| a.get("data"))
        .flat_map(|data| items(data, "actions"))
        .filter_map(|a| {
            Some(Action {
                action: text(a, "action")?,
                when: text(a, "when"),
                software: a.get("softwareAgent").and_then(software),
                source_type: text(a, "digitalSourceType")
                    .and_then(|s| s.trim_end_matches('/').rsplit('/').next().map(str::to_owned)),
                description: text(a, "description"),
            })
        })
        .collect()
}

fn manifest(label: &str, value: &Value, time_trusted: Option<bool>) -> Manifest {
    let signer = value.get("signature_info").filter(|s| s.is_object()).map(|s| {
        let time = text(s, "time");
        Signer {
            name: text(s, "common_name"),
            organization: text(s, "issuer"),
            serial: text(s, "cert_serial_number"),
            algorithm: text(s, "alg"),
            time_trusted: time_trusted.filter(|_| time.is_some()),
            time,
            revoked: s.get("revocation_status").and_then(Value::as_bool),
        }
    });
    Manifest {
        label: label.to_owned(),
        title: text(value, "title"),
        // Version 2 claims carry the list, version 1 claims may carry only the string.
        generator: items(value, "claim_generator_info")
            .first()
            .and_then(software)
            .or_else(|| text(value, "claim_generator")),
        signer,
        actions: actions(value),
        ingredients: items(value, "ingredients")
            .iter()
            .map(|i| Ingredient {
                title: text(i, "title"),
                format: text(i, "format"),
                relationship: text(i, "relationship"),
                manifest: text(i, "active_manifest"),
                problems: ingredient_problems(i),
            })
            .collect(),
    }
}

/// The active manifest, then those its ingredients name, nearest first, each once.
fn chain(store: &Value, time_trusted: bool) -> Vec<Manifest> {
    let mut found: Vec<Manifest> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut next: Vec<String> = text(store, "active_manifest").into_iter().collect();
    while !next.is_empty() {
        let mut after = Vec::new();
        for label in next {
            let Some(value) = store.get("manifests").and_then(|m| m.get(&label)) else { continue };
            if !seen.insert(label.clone()) {
                continue;
            }
            let read = manifest(&label, value, found.is_empty().then_some(time_trusted));
            after.extend(read.ingredients.iter().filter_map(|i| i.manifest.clone()));
            found.push(read);
        }
        next = after;
    }
    found
}

fn codes<'a>(checks: &'a Value, kind: &str) -> impl Iterator<Item = &'a str> {
    items(checks, kind).iter().filter_map(|c| c.get("code")?.as_str())
}

/// The failed checks of the file's manifest and of what its ingredients added, each once.
fn problems(results: &Value) -> Vec<Problem> {
    let own = results.get("activeManifest").into_iter();
    let deltas = items(results, "ingredientDeltas").iter().filter_map(|d| d.get("validationDeltas"));
    let mut found: Vec<Problem> = Vec::new();
    for check in own.chain(deltas).flat_map(|checks| items(checks, "failure")) {
        let Some(code) = text(check, "code") else { continue };
        let problem = Problem { code, explanation: text(check, "explanation") };
        if !found.contains(&problem) {
            found.push(problem);
        }
    }
    found
}

/// Codes of checks that passed, which older manifests list among the others.
fn passed(code: &str) -> bool {
    matches!(
        code.rsplit('.').next(),
        Some("validated" | "trusted" | "match" | "accessible" | "insideValidity" | "notRevoked")
    )
}

/// What an ingredient failed when it was added: `validation_results`, or the flat list of older
/// manifests.
fn ingredient_problems(ingredient: &Value) -> Vec<Problem> {
    if let Some(results) = ingredient.get("validation_results").filter(|r| r.is_object()) {
        return problems(results);
    }
    items(ingredient, "validation_status")
        .iter()
        .filter_map(|c| Some(Problem { code: text(c, "code")?, explanation: text(c, "explanation") }))
        .filter(|p| !passed(&p.code))
        .collect()
}

/// More than a signer nobody vouches for.
fn is_broken(ingredient: &Ingredient) -> bool {
    ingredient.problems.iter().any(|p| p.code != "signingCredential.untrusted")
}

fn without_manifest(status: Status, meaning: String, remote_url: Option<String>) -> Reading {
    Reading {
        status,
        meaning,
        remote_url,
        manifests: Vec::new(),
        problems: Vec::new(),
        broken_ingredient: false,
        ai_claimed: false,
    }
}

/// Reads one report.
pub fn read(report: &Value) -> Result<Reading, ReportError> {
    match (report.get("found").and_then(Value::as_bool), report.get("reason").and_then(Value::as_str)) {
        (Some(true), _) => {}
        (Some(false), Some("none")) => return Ok(without_manifest(Status::None, NONE.to_owned(), None)),
        (Some(false), Some("remote")) => {
            return Ok(without_manifest(Status::Remote, REMOTE.to_owned(), text(report, "remote_url")));
        }
        (Some(false), Some("unreadable")) => {
            let why = text(report, "message").unwrap_or_else(|| "no reason given".to_owned());
            let meaning =
                format!("The file's Content Credentials could not be read ({why}). That proves nothing.");
            return Ok(without_manifest(Status::Unreadable, meaning, None));
        }
        (Some(false), Some("unsupported")) => return Err(ReportError::Unsupported),
        _ => return Err(ReportError::Malformed),
    }
    let status = match report.get("state").and_then(Value::as_str) {
        Some("trusted") => Status::Trusted,
        Some("valid") => Status::Valid,
        Some("invalid") => Status::Invalid,
        _ => return Err(ReportError::Malformed),
    };
    let store = report.get("store").filter(|s| s.is_object()).ok_or(ReportError::Malformed)?;
    let results = store.get("validation_results").unwrap_or(&Value::Null);
    let own = results.get("activeManifest").unwrap_or(&Value::Null);
    let manifests = chain(store, codes(own, "success").any(|c| c == "timeStamp.trusted"));
    let problems = problems(results);
    let mut meaning = match status {
        Status::Trusted => TRUSTED,
        Status::Valid => VALID,
        _ if problems.iter().any(|p| p.code.ends_with(".mismatch")) => CHANGED,
        _ => FAILED,
    }
    .to_owned();
    if status == Status::Trusted && codes(own, "informational").any(|c| c == "signingCredential.ocsp.skipped")
    {
        meaning.push_str(NO_REVOCATION);
    }
    let broken_ingredient = manifests.iter().flat_map(|m| &m.ingredients).any(is_broken);
    if broken_ingredient && matches!(status, Status::Trusted | Status::Valid) {
        meaning.push_str(BAD_INGREDIENT);
    }
    let ai_claimed = manifests.iter().flat_map(|m| &m.actions).any(|a| {
        a.source_type.as_deref().is_some_and(|s| s.to_ascii_lowercase().contains("trainedalgorithmicmedia"))
    });
    Ok(Reading { status, meaning, remote_url: None, manifests, problems, broken_ingredient, ai_claimed })
}
