//! `heimdall ai-eval` (08 §6, AI-007; card R23): measure entity extraction on the eval corpus and
//! check the merge gate. Exit codes: 0 the gate passes, 1 it doesn't, 2 the eval couldn't run.

use std::path::{Path, PathBuf};

use heimdall_adapter_sdk::pyjson::PyJson;
use heimdall_ai::policy::Providers;
use heimdall_ai_eval::corpus::{self, CorpusError};
use heimdall_ai_eval::py;
use heimdall_ai_eval::run::{self, BaselineError, EvalError, RunConfig};
use heimdall_ai_eval::score::{self, OVERALL, THRESHOLDS, fixed, gate};

use super::{ai, settings};
use crate::{AiEvalArgs, CliError, Console};

/// Where the providers come from: as the workers see them (the command), or handed in (tests).
pub enum ProviderSource<'a> {
    Configured(&'a [(String, String)]),
    Fixed(Providers),
}

/// Python's `f"{x:+.3f}"`.
fn signed(value: f64) -> String {
    if value.is_nan() {
        "+nan".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "+inf" } else { "-inf" }.to_owned()
    } else {
        format!("{value:+.3}")
    }
}

/// `str()` of a value from the baseline file, as an f-string prints it.
fn shown(value: Option<&Option<PyJson>>) -> String {
    match value {
        Some(Some(v)) => v.py_str(),
        _ => "None".to_owned(),
    }
}

/// A path as Python holds it: its text as `str(Path(...))` prints it, and the path itself.
struct PyPath {
    text: String,
}

impl PyPath {
    fn given(path: &Path) -> Self {
        Self { text: py::path_str(path) }
    }

    fn path(&self) -> PathBuf {
        PathBuf::from(&self.text)
    }
}

/// `heimdall ai-eval` with the providers the workers would use.
pub async fn ai_eval(
    args: AiEvalArgs,
    console: &mut Console<'_>,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    ai_eval_with(args, console, ProviderSource::Configured(environ)).await
}

/// `heimdall ai-eval` with the providers from `source`.
pub async fn ai_eval_with(
    args: AiEvalArgs,
    console: &mut Console<'_>,
    source: ProviderSource<'_>,
) -> Result<u8, CliError> {
    let directory = match &args.corpus {
        Some(path) => PyPath::given(path),
        None => PyPath { text: py::path_str(&corpus::corpus_dir()) },
    };
    let baseline_path = match &args.baseline {
        Some(path) => PyPath::given(path),
        None => PyPath { text: py::join(&py::parent(&directory.text), "baseline.json") },
    };
    let mut docs = match corpus::load(&directory.path()) {
        Ok(docs) => docs,
        Err(CorpusError::Invalid(e)) => {
            console.echo(&format!("FAIL corpus: {e}"))?;
            return Ok(2);
        }
        Err(e @ CorpusError::Unreadable(_)) => return Err(CliError::failed(e)),
    };
    let subset = !args.doc.is_empty();
    if subset {
        let mut unknown: Vec<&String> =
            args.doc.iter().filter(|name| !docs.iter().any(|d| d.name() == name.as_str())).collect();
        unknown.sort();
        unknown.dedup();
        if !unknown.is_empty() {
            let names: Vec<&str> = unknown.iter().map(|s| s.as_str()).collect();
            console.echo(&format!("FAIL unknown documents: {}", names.join(", ")))?;
            return Ok(2);
        }
        docs.retain(|d| args.doc.iter().any(|name| name == d.name()));
    }
    if args.update_baseline && subset {
        console.echo("FAIL --update-baseline needs the whole corpus")?;
        return Ok(2);
    }

    let fingerprint = corpus::fingerprint(&directory.path()).map_err(CliError::failed)?;
    // A subset isn't comparable.
    let stored = if subset {
        None
    } else {
        match run::read_baseline(&baseline_path.path()) {
            Ok(stored) => stored,
            Err(e @ (BaselineError::Value(_) | BaselineError::Os(_))) => {
                console.echo(&format!("FAIL baseline: {e}"))?;
                return Ok(2);
            }
            Err(e @ BaselineError::Type(_)) => return Err(CliError::failed(format!("TypeError: {e}"))),
        }
    };
    let same_corpus = stored.as_ref().is_some_and(
        |(_, about)| matches!(about.get("corpus"), Some(Some(PyJson::Str(c))) if c.as_str() == fingerprint),
    );
    let before = stored.as_ref().filter(|_| same_corpus).map(|(totals, _)| totals);

    let providers = match source {
        ProviderSource::Configured(environ) => {
            let settings = settings(environ)?;
            ai::providers(&args.policy, console, &settings, environ).await?
        }
        ProviderSource::Fixed(providers) => providers,
    };
    let mut config = RunConfig { prompt_version: args.prompt_version, ..RunConfig::default() };
    if let Some(interval) = args.interval {
        config.interval_s = interval;
    }
    let outcome = match providers.for_policy(&args.policy) {
        Err(e) => Err(e),
        Ok(provider) => {
            let mut lines: Vec<String> = Vec::new();
            let mut failed: Option<CliError> = None;
            let result = {
                let mut progress = |line: &str| {
                    if failed.is_none()
                        && let Err(e) = console.echo(line)
                    {
                        failed = Some(e);
                    }
                    lines.push(line.to_owned());
                };
                run::evaluate(provider.as_ref(), &docs, &config, Some(&mut progress)).await
            };
            if let Some(e) = failed {
                providers.aclose().await;
                return Err(e);
            }
            match result {
                Ok(report) => Ok(report),
                Err(EvalError::Prompt(e)) => {
                    providers.aclose().await;
                    return Err(CliError::failed(format!("PromptError: {e}")));
                }
            }
        }
    };
    providers.aclose().await;
    let mut report = match outcome {
        Ok(report) => report,
        Err(e) => {
            console.echo(&format!("FAIL {}: {}", e.error_class(), e.message))?;
            return Ok(2);
        }
    };
    report.corpus = Some(fingerprint);

    console.echo("")?;
    console.echo(&format!(
        "{} on {} {}, {} documents",
        report.prompt,
        report.provider.as_deref().unwrap_or("None"),
        report.model.as_deref().unwrap_or("None"),
        report.documents
    ))?;
    match (&stored, before) {
        (Some((_, about)), Some(_)) => console.echo(&format!(
            "baseline: {} on {} {} ({})",
            shown(about.get("prompt")),
            shown(about.get("provider")),
            shown(about.get("model")),
            shown(about.get("ran_at"))
        ))?,
        (Some(_), None) => {
            console.echo("the baseline is for a different corpus: checking thresholds only")?
        }
        (None, _) => console
            .echo(&format!("no baseline compared ({}): checking thresholds only", baseline_path.text))?,
    }
    let mut names: Vec<&String> = report.metrics.iter().map(|(k, _)| k).collect();
    names.sort_by_key(|k| (!OVERALL.contains(&k.as_str()), k.as_str()));
    for name in names {
        let value = score::get(&report.metrics, name).copied().unwrap_or_default();
        let n = score::get(&report.support, name).copied().unwrap_or_default();
        let mut line = format!("  {name:34} {:>6}  n={n:<4}", fixed(value, 3));
        if let Some(b) = before.and_then(|b| score::get(&b.metrics, name)) {
            line.push_str(&format!(" baseline {} ({})", fixed(*b, 3), signed(value - b)));
        }
        if let Some((_, minimum)) = THRESHOLDS.iter().find(|(t, _)| t == name) {
            line.push_str(&format!("  min {minimum:.2}"));
        }
        console.echo(&line)?;
    }
    if let Some(out) = &args.out {
        let out = PyPath::given(out);
        if let Err(e) = std::fs::write(out.path(), report.to_json()) {
            console.echo(&format!("FAIL report: {}", py::os_error(&e, &out.path())))?;
            return Ok(2);
        }
        console.echo(&format!("report: {}", out.text))?;
    }
    let mut failures = gate(&report.totals(), before, report.errors());
    let other_corpus = "the baseline is for a different corpus; store a new one with --update-baseline";
    if stored.is_some() && before.is_none() {
        failures.push(other_corpus.to_owned());
    }
    if args.update_baseline {
        // A run that fails against a baseline on the same corpus would lower the bar: only on purpose.
        let regressed = before.is_some() && !failures.is_empty();
        if report.errors() != 0 {
            console.echo("not stored as the baseline: some documents could not be scored")?;
        } else if regressed && !args.accept_regression {
            console.echo(
                "not stored as the baseline: it fails the gate (--accept-regression to store anyway)",
            )?;
        } else {
            if let Err(e) = run::write_baseline(&report, &baseline_path.path()) {
                console.echo(&format!("FAIL baseline: {e}"))?;
                return Ok(2);
            }
            console.echo(&format!("stored as the baseline: {}", baseline_path.text))?;
            failures.retain(|f| f != other_corpus);
        }
    }
    for failure in &failures {
        console.echo(&format!("FAIL {failure}"))?;
    }
    console.echo(&format!("gate: {}", if failures.is_empty() { "pass" } else { "FAIL" }))?;
    Ok(if failures.is_empty() { 0 } else { 1 })
}
