//! `heimdall geoint-eval` (docs/13 §10, GEO-021; card MG.11a): run the geolocation agent on photos
//! with a known position, measure how close it gets and check the merge gate. Exit codes: 0 the gate
//! passes, 1 it doesn't, 2 the eval couldn't run.

use std::collections::BTreeSet;

use heimdall_ai_eval::geoint_eval::bench::{BenchParts, Part, Record};
use heimdall_ai_eval::geoint_eval::score::{BANDS_KM, SOLVED_KM, Summary, band_metric, gate, incomparable};
use heimdall_ai_eval::geoint_eval::{self, CorpusError, Photo, read_baseline, write_baseline};
use heimdall_ai_eval::score::fixed;
use heimdall_core::Settings;
use heimdall_geoint_types::Budget;
use serde_json::Value;

use super::eval::ProviderSource;
use super::{ai, runtime_db, settings};
use crate::{CliError, Console, GeointEvalArgs};

/// `heimdall geoint-eval` with the providers the workers would use.
pub async fn geoint_eval(
    args: GeointEvalArgs,
    console: &mut Console<'_>,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    geoint_eval_with(args, console, environ, ProviderSource::Configured(environ)).await
}

fn refuse(console: &mut Console<'_>, why: impl std::fmt::Display) -> Result<u8, CliError> {
    console.echo(&format!("FAIL {why}"))?;
    Ok(2)
}

/// `heimdall geoint-eval` with the providers from `source`.
pub async fn geoint_eval_with(
    args: GeointEvalArgs,
    console: &mut Console<'_>,
    environ: &[(String, String)],
    source: ProviderSource<'_>,
) -> Result<u8, CliError> {
    let mut items = match geoint_eval::load(&args.corpus) {
        Ok(items) => items,
        Err(CorpusError(problems)) => {
            for problem in problems {
                console.echo(&format!("FAIL corpus: {problem}"))?;
            }
            return Ok(2);
        }
    };
    if args.check {
        console.echo(&format!("ok: {} photos", items.len()))?;
        return Ok(0);
    }
    let unknown: Vec<&str> =
        args.item.iter().filter(|id| !items.iter().any(|i| &i.id == *id)).map(String::as_str).collect();
    if !unknown.is_empty() {
        return refuse(console, format!("unknown photos: {}", unknown.join(", ")));
    }
    let subset = !args.item.is_empty();
    if subset {
        items.retain(|i| args.item.contains(&i.id));
    }
    let off: BTreeSet<Part> =
        [(args.no_leads, Part::Leads), (args.no_challenge, Part::Challenge), (args.no_match, Part::Matching)]
            .into_iter()
            .filter_map(|(off, part)| off.then_some(part))
            .collect();
    if args.update_baseline && (subset || !off.is_empty()) {
        return refuse(console, "--update-baseline needs the whole corpus and nothing switched off");
    }
    let baseline_path = args.baseline.clone().unwrap_or_else(|| args.corpus.join("baseline.json"));
    // A subset isn't comparable.
    let stored = if subset { None } else { read_baseline(&baseline_path).map_err(CliError::failed)? };

    let settings = settings(environ)?;
    let record = match args.record {
        false => None,
        // The routes the operator chose have to hold here too, so not knowing them stops the run.
        true => match overrides(&settings).await {
            Ok(overrides) => {
                let browsers: geoint_eval::bench::BrowserFactory =
                    Box::new(|settings, redis| heimdall_worker::wiring::browsers(settings, redis, "browser"));
                Some(Record { browsers: Some(browsers), overrides })
            }
            Err(e) => {
                let why = format!("--record needs Heimdall's database, for the routes set in Settings: {e}");
                return refuse(console, why);
            }
        },
    };
    let providers = match source {
        ProviderSource::Configured(environ) => {
            ai::providers(&args.policy, console, &settings, environ).await?
        }
        ProviderSource::Fixed(providers) => providers,
    };
    let records = (!args.no_records).then(|| {
        args.records.clone().unwrap_or_else(|| {
            let started = heimdall_ai_eval::run::now_iso().replace("+00:00", "Z").replace(':', "");
            args.corpus.join("records").join(started)
        })
    });
    let parts = BenchParts {
        corpus: args.corpus.clone(),
        settings,
        environ: environ.to_vec(),
        providers: providers.clone(),
        policy: args.policy.clone(),
        budget: Budget {
            max_rounds: args.max_rounds,
            max_tool_calls: args.max_tool_calls,
            max_input_tokens: args.max_input_tokens,
        },
        outside_tools: args.allow_outside_tools,
        off,
        judge: args.judge,
        record,
        records: records.clone(),
    };
    let mut lost: Option<CliError> = None;
    let outcome = {
        let mut progress = |photo: &Photo| {
            if lost.is_none() {
                lost = console.echo(&photo_line(photo)).err();
            }
        };
        geoint_eval::evaluate(parts, &items, &mut progress).await
    };
    providers.aclose().await;
    if let Some(e) = lost {
        return Err(e);
    }
    let report = match outcome {
        Ok(report) => report,
        Err(e) => return refuse(console, e),
    };
    let now = &report.summary;
    if let Some(dir) = &records {
        console.echo(&format!("records: {}", dir.display()))?;
    }

    if let Some(out) = &args.out {
        let text = serde_json::to_string_pretty(&report).map_err(CliError::failed)? + "\n";
        if let Err(e) = std::fs::write(out, text) {
            return refuse(console, format!("report: {}: {e}", out.display()));
        }
    }
    let differs = stored.as_ref().and_then(|b| incomparable(&now.setup, &b.setup));
    let before = stored.as_ref().filter(|_| differs.is_none());
    show(console, now, before)?;
    match (&stored, differs) {
        (Some(_), Some(why)) => console.echo(&format!("the baseline is for {why}, so it isn't compared"))?,
        (None, _) => console.echo(&format!("no baseline compared ({})", baseline_path.display()))?,
        _ => {}
    }
    let mut failures = gate(now, before);
    let other =
        differs.map(|why| format!("the baseline is for {why}; store a new one with --update-baseline"));
    if args.update_baseline {
        if let Some(why) = not_storable(now, before.is_some() && !failures.is_empty(), args.accept_regression)
        {
            console.echo(&format!("not stored as the baseline: {why}"))?;
            failures.extend(other);
        } else {
            write_baseline(&baseline_path, now).map_err(CliError::failed)?;
            console.echo(&format!("stored as the baseline: {}", baseline_path.display()))?;
        }
    } else {
        failures.extend(other);
    }
    for failure in &failures {
        console.echo(&format!("FAIL {failure}"))?;
    }
    console.echo(&format!("gate: {}", if failures.is_empty() { "pass" } else { "FAIL" }))?;
    Ok(u8::from(!failures.is_empty()))
}

/// Why a run can't become the baseline.
fn not_storable(now: &Summary, regressed: bool, accept: bool) -> Option<&'static str> {
    if now.errors > 0 {
        Some("some photos could not be scored")
    } else if now.not_recorded > 0 {
        Some("some tool calls had no recording; run it with --record")
    } else if regressed && !accept {
        Some("it fails the gate (--accept-regression to store anyway)")
    } else {
        None
    }
}

/// The adapter overrides saved in the deployment's Settings.
async fn overrides(settings: &Settings) -> Result<Vec<(String, Value)>, String> {
    let db = runtime_db(settings).map_err(|e| e.to_string())?;
    let rows = async {
        let mut conn = db.acquire().await?;
        sqlx::query!("SELECT key, value FROM core.setting WHERE key LIKE 'adapter:%' ORDER BY key")
            .fetch_all(&mut *conn)
            .await
    }
    .await;
    db.close().await;
    let rows = rows.map_err(|e| e.to_string())?;
    Ok(rows.into_iter().map(|r| (r.key.trim_start_matches("adapter:").to_owned(), r.value)).collect())
}

fn dollars(value: Option<f64>) -> String {
    value.map_or_else(|| "unknown (no price set)".to_owned(), |v| format!("${}", fixed(v, 2)))
}

fn photo_line(photo: &Photo) -> String {
    let mut line = match (&photo.error, &photo.answer) {
        (Some(why), _) => format!("  {}: ERROR {why}", photo.id),
        (None, None) => format!("  {}: no answer", photo.id),
        (None, Some(a)) => {
            let country = if photo.right_country() { "right country" } else { "wrong country" };
            format!("  {}: {} km off, {country}", photo.id, fixed(a.distance_km, 1))
        }
    };
    line += &format!(", {} rounds, {} tool calls", photo.rounds, photo.tool_calls);
    if !photo.not_recorded.is_empty() {
        line += &format!(", {} not recorded", photo.not_recorded.len());
    }
    line
}

/// The figures, the overall ones first.
fn show(console: &mut Console<'_>, now: &Summary, before: Option<&Summary>) -> Result<(), CliError> {
    console.echo("")?;
    console.echo(&format!(
        "{} on {} {}, {} photos, up to {} rounds",
        now.prompts.join(", "),
        now.provider,
        now.model,
        now.photos,
        now.setup.max_rounds
    ))?;
    if !now.setup.off.is_empty() {
        console.echo(&format!("switched off: {}", now.setup.off.join(", ")))?;
    }
    if let Some(b) = before {
        console.echo(&format!(
            "baseline: {} on {} {} ({})",
            b.prompts.join(", "),
            b.provider,
            b.model,
            b.ran_at
        ))?;
    }
    let overall: Vec<String> = BANDS_KM
        .iter()
        .map(|km| band_metric(*km))
        .chain(["country".to_owned(), "reasoning".to_owned()])
        .collect();
    let tagged = now.metrics.keys().filter(|name| !overall.contains(name));
    for name in overall.iter().chain(tagged) {
        let Some(value) = now.metrics.get(name) else { continue };
        let n = now.support.get(name).copied().unwrap_or(0);
        let mut line = format!("  {name:34} {:>6}  n={n:<4}", fixed(*value, 3));
        if let Some(b) = before.and_then(|b| b.metrics.get(name)) {
            line += &format!(" baseline {} ({:+.3})", fixed(*b, 3), value - b);
        }
        console.echo(line.trim_end())?;
    }
    console.echo(&format!(
        "  per photo: {} rounds, {} tool calls; {} tokens in, {} out in all",
        fixed(now.mean_rounds, 1),
        fixed(now.mean_tool_calls, 1),
        now.input_tokens,
        now.output_tokens
    ))?;
    let solved = match (now.cost_usd, now.cost_per_solved_usd) {
        (Some(_), None) => "none solved".to_owned(),
        (_, cost) => dollars(cost),
    };
    console.echo(&format!(
        "  cost: {}; per photo solved (within {SOLVED_KM} km): {solved}",
        dollars(now.cost_usd)
    ))?;
    if now.not_recorded > 0 {
        console.echo(&format!(
            "  {} tool calls had no recording, so the agent went without them; --record runs and records them",
            now.not_recorded
        ))?;
    }
    Ok(())
}
