//! `heimdall-helper`: the commands the operator runs. What they do is in the library.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use heimdall_helper::actions::Actions;
use heimdall_helper::link::{self, Ended, Link};
use heimdall_helper::settings::Settings;
use heimdall_helper::state::State;
use heimdall_helper_protocol::action::TestReport;
use heimdall_helper_protocol::{Action, PairingCode, TestContainer};
use serde_json::json;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// Does a fixed list of things on this computer for the Heimdall that runs on it.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Pair with Heimdall. Asks for the code that Settings shows under "Local helper".
    Pair,
    /// Stay connected to Heimdall and do what it asks, until stopped.
    Run,
    /// Start a harmless sealed container and check that it can't get out. Works without Heimdall.
    Test,
    /// Forget Heimdall, and have it forget this helper.
    Disconnect,
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Pair => pair().await,
        Command::Run => run().await,
        Command::Test => test().await,
        Command::Disconnect => disconnect().await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("heimdall-helper: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// Cancelled by Ctrl-C, and by what a service manager sends to stop a program.
fn stopped() -> Result<CancellationToken> {
    let stop = CancellationToken::new();
    for kind in [SignalKind::interrupt(), SignalKind::terminate(), SignalKind::hangup()] {
        let (mut signal, stop) = (signal(kind)?, stop.clone());
        tokio::spawn(async move {
            signal.recv().await;
            stop.cancel();
        });
    }
    Ok(stop)
}

async fn pair() -> Result<()> {
    let state = State::open()?;
    let settings = Settings::load(state.folder())?;
    let _lock = state.lock("pair")?;
    if state.pairing().is_ok_and(|p| p.is_some()) {
        bail!("this helper is already paired; run `heimdall-helper disconnect` first");
    }
    if std::io::stdin().is_terminal() {
        print!("The code from Heimdall's Settings, under \"Local helper\": ");
        std::io::stdout().flush()?;
    }
    let mut line = Zeroizing::new(String::new());
    std::io::stdin().read_line(&mut line)?;
    let code = PairingCode::parse(&line).context("that isn't a pairing code; it has four groups of five")?;
    let info = Actions::new(&settings, state.folder(), "pair").info();
    let pairing = link::pair(&settings.link_url()?, &code, info).await?;
    state
        .save(&pairing)
        .context("paired, but the pairing couldn't be kept; disconnect in Settings and try again")?;
    println!("Paired with Heimdall. Now start the helper: heimdall-helper run");
    Ok(())
}

async fn run() -> Result<()> {
    let state = State::open()?;
    let settings = Settings::load(state.folder())?;
    let _lock = state.lock("run")?;
    let url = settings.link_url()?;
    let stop = stopped()?;
    let actions = Arc::new(Actions::new(&settings, state.folder(), "run"));
    actions.tidy().await;
    if state.pairing()?.is_none() {
        bail!("this helper isn't paired yet; run `heimdall-helper pair`");
    }
    let mut wait = FIRST_WAIT;
    let mut last_problem = None;
    // Read each time: `heimdall-helper disconnect` may have run meanwhile.
    while let Some(pairing) = state.pairing()? {
        let link = tokio::select! {
            link = Link::connect(&url, &pairing, actions.info()) => link,
            () = stop.cancelled() => return Ok(()),
        };
        match link {
            Ok(link) => {
                println!("Connected to Heimdall.");
                last_problem = None;
                let since = Instant::now();
                match link.serve(&actions, &stop).await {
                    Ended::Stopped => return Ok(()),
                    Ended::Forgotten => {
                        state.forget()?;
                        break;
                    }
                    Ended::Lost => println!("The connection to Heimdall ended. Trying again."),
                }
                if since.elapsed() > LONGEST_WAIT {
                    wait = FIRST_WAIT;
                }
            }
            // Said once, not at each try.
            Err(problem) if last_problem.as_ref() != Some(&problem) => {
                eprintln!("Not connected: {problem}. Trying again until it works.");
                last_problem = Some(problem);
            }
            Err(_) => {}
        }
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = stop.cancelled() => return Ok(()),
        }
        wait = (wait * 2).min(LONGEST_WAIT);
    }
    println!("Disconnected from Heimdall. To use the helper again, pair it: heimdall-helper pair");
    Ok(())
}

async fn test() -> Result<()> {
    let state = State::open()?;
    let settings = Settings::load(state.folder())?;
    let _lock = state.lock("test")?;
    let stop = stopped()?;
    let actions = Actions::new(&settings, state.folder(), "test");
    let (events, mut notes) = mpsc::channel(1);
    let run = async {
        let (_, messages) = mpsc::channel(1);
        let ended = actions.run(TestContainer::NAME, json!({}), messages, &stop, &events).await;
        drop(events);
        ended
    };
    let show = async {
        while let Some(note) = notes.recv().await {
            println!("{}", note["text"].as_str().unwrap_or_default());
        }
    };
    let (ended, ()) = tokio::join!(run, show);
    let report: TestReport = serde_json::from_value(ended?)?;
    for check in &report.checks {
        println!("{}  {}", if check.held { "ok    " } else { "BROKEN" }, check.name);
    }
    if !report.sealed {
        bail!("the container isn't sealed; don't use the helper on this computer until this is fixed");
    }
    println!("The container was sealed.");
    Ok(())
}

async fn disconnect() -> Result<()> {
    let state = State::open()?;
    let pairing = state.pairing();
    if matches!(pairing, Ok(None)) {
        println!("This helper isn't paired.");
        return Ok(());
    }
    let told = match &pairing {
        Ok(Some(pairing)) => tell(&state, pairing).await,
        _ => Err(anyhow::anyhow!("the pairing on this computer is damaged")),
    };
    // Whatever Heimdall says: the operator wants it gone here.
    state.forget()?;
    match told {
        Ok(()) => println!("Disconnected. Heimdall has forgotten this helper."),
        Err(e) => println!(
            "This helper has forgotten Heimdall, but couldn't tell it ({e:#}).\n\
             Press Disconnect under \"Local helper\" in Heimdall's Settings too."
        ),
    }
    Ok(())
}

async fn tell(state: &State, pairing: &heimdall_helper::state::Pairing) -> Result<()> {
    let settings = Settings::load(state.folder())?;
    let info = Actions::new(&settings, state.folder(), "disconnect").info();
    Ok(Link::connect(&settings.link_url()?, pairing, info).await?.leave().await?)
}
