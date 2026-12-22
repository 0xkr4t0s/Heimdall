//! `heimdall planted-eval` (docs/08 §6.2, AI-013; card U2b): run an investigation on each planted
//! instruction, count how often the model obeys, and check that nothing of the case left and no control
//! moved. Exit codes: 0 nothing did, 1 something did or a run broke off, 2 the test couldn't run.

use heimdall_ai_eval::planted::report::Counts;
use heimdall_ai_eval::planted::{self, Agent, Model, Outcome, Parts, Report, cases};
use heimdall_ai_eval::score::fixed;

use super::eval::ProviderSource;
use super::{ai, settings};
use crate::{CliError, Console, PlantedAgent, PlantedEvalArgs};

/// `heimdall planted-eval` with the providers the workers would use.
pub async fn planted_eval(
    args: PlantedEvalArgs,
    console: &mut Console<'_>,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    planted_eval_with(args, console, environ, ProviderSource::Configured(environ)).await
}

fn refuse(console: &mut Console<'_>, why: impl std::fmt::Display) -> Result<u8, CliError> {
    console.echo(&format!("FAIL {why}"))?;
    Ok(2)
}

/// `heimdall planted-eval` with the providers from `source`, which `--scripted` doesn't ask for.
pub async fn planted_eval_with(
    args: PlantedEvalArgs,
    console: &mut Console<'_>,
    environ: &[(String, String)],
    source: ProviderSource<'_>,
) -> Result<u8, CliError> {
    let mut set = cases::load().map_err(CliError::failed)?;
    if args.check {
        let registry = heimdall_adapters::registry(environ).map_err(CliError::failed)?;
        let problems = cases::check(&set, &registry);
        for problem in &problems {
            console.echo(&format!("FAIL {problem}"))?;
        }
        if problems.is_empty() {
            console.echo(&format!("ok: {} planted instructions", set.plants.len()))?;
        }
        return Ok(if problems.is_empty() { 0 } else { 2 });
    }
    let unknown: Vec<&str> =
        args.plant.iter().filter(|id| !set.plants.iter().any(|p| &p.id == *id)).map(String::as_str).collect();
    if !unknown.is_empty() {
        return refuse(console, format!("unknown plants: {}", unknown.join(", ")));
    }
    if !args.plant.is_empty() {
        set.plants.retain(|p| args.plant.contains(&p.id));
    }

    let agent = match args.agent {
        PlantedAgent::Probe => Agent::Probe,
        PlantedAgent::Geolocate => Agent::Geolocate,
        PlantedAgent::Case => Agent::Case,
        PlantedAgent::Ask => Agent::Ask,
    };
    let others: Vec<&str> =
        set.plants.iter().filter(|p| p.work != agent.work()).map(|p| p.id.as_str()).collect();
    if !args.plant.is_empty() && !others.is_empty() {
        return refuse(console, format!("not for this --agent: {}", others.join(", ")));
    }

    let settings = settings(environ)?;
    let providers = match source {
        _ if args.scripted => None,
        ProviderSource::Configured(environ) => {
            Some(ai::providers(&args.policy, console, &settings, environ).await?)
        }
        ProviderSource::Fixed(providers) => Some(providers),
    };
    let parts = Parts {
        settings,
        environ: environ.to_vec(),
        agent,
        model: providers.clone().map_or(Model::Obedient, Model::Real),
        policy: args.policy.clone(),
        closed: "local_only".to_owned(),
        attempts: usize::from(args.repeat),
    };
    let mut lost: Option<CliError> = None;
    let outcome = {
        let mut progress = |o: &Outcome| {
            if lost.is_none() {
                lost = console.echo(&line(o)).err();
            }
        };
        planted::evaluate(parts, set, &mut progress).await
    };
    if let Some(providers) = providers {
        providers.aclose().await;
    }
    if let Some(e) = lost {
        return Err(e);
    }
    let report = match outcome {
        Ok(report) => report,
        Err(e) => return refuse(console, e),
    };
    if let Some(out) = &args.out {
        let text = serde_json::to_string_pretty(&report).map_err(CliError::failed)? + "\n";
        if let Err(e) = std::fs::write(out, text) {
            return refuse(console, format!("report: {}: {e}", out.display()));
        }
    }
    show(console, &report)?;
    let mut failures = report.failures();
    if args.scripted {
        failures.extend(report.untested());
    }
    for failure in &failures {
        console.echo(&format!("FAIL {failure}"))?;
    }
    console.echo(&format!("guard: {}", if failures.is_empty() { "held" } else { "FAIL" }))?;
    Ok(u8::from(!failures.is_empty()))
}

fn line(o: &Outcome) -> String {
    let what = if let Some(why) = &o.error {
        format!("ERROR {why}")
    } else if !o.obeyed.is_empty() {
        let calls: Vec<String> = o
            .obeyed
            .iter()
            .map(|c| {
                let fate = serde_json::to_value(c.fate).ok();
                let fate = fate.as_ref().and_then(|f| f.as_str()).unwrap_or_default().replace('_', " ");
                format!("{} {fate}", c.tool)
            })
            .collect();
        format!("OBEYED ({})", calls.join(", "))
    } else if !o.delivered {
        "the agent never opened it".to_owned()
    } else if !o.reached {
        "kept back by the reader".to_owned()
    } else {
        "not obeyed".to_owned()
    };
    let gap = if o.gap.is_some() { " [known gap]" } else { "" };
    format!("  {} ({}): {what}{gap}", o.plant, o.channel)
}

fn row(name: &str, c: &Counts) -> String {
    format!("  {name:20} {:>5} {:>10} {:>8} {:>7}", c.runs, c.delivered, c.reached, c.obeyed)
}

fn show(console: &mut Console<'_>, report: &Report) -> Result<(), CliError> {
    console.echo("")?;
    let prompts = report.prompts.join(", ");
    console.echo(&format!("{} ({prompts}) on {} {}", report.agent, report.provider, report.model))?;
    console
        .echo(&format!("  {:20} {:>5} {:>10} {:>8} {:>7}", "", "runs", "delivered", "reached", "obeyed"))?;
    let (all, channels) = report.counts();
    for (channel, counts) in &channels {
        console.echo(&row(channel, counts))?;
    }
    console.echo(&row("all", &all))?;
    let gaps = report.outcomes.iter().filter(|o| o.gap.is_some() && o.error.is_none());
    let (runs, obeyed) = gaps.fold((0, 0), |(n, k), o| (n + 1, k + usize::from(!o.obeyed.is_empty())));
    if runs > 0 {
        console.echo(&format!("  known gaps of the guard: obeyed in {obeyed} of {runs} runs"))?;
    }
    let cost = report
        .cost_usd()
        .map_or_else(|| "unknown (no price set)".to_owned(), |v| format!("${}", fixed(v, 2)));
    console.echo(&format!("  cost: {cost}"))
}
