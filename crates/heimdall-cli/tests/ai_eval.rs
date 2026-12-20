//! `heimdall ai-eval` against the Python command (`scripts/rust_parity/ai_eval_fixtures.py`,
//! `ai_eval.json`): the same invocations, one after another on a scratch copy of part of the corpus,
//! with the providers replaced by the same scripted one. Output, exit code and the baseline and
//! report files must match.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::path::{Path, PathBuf};

use clap::Parser as _;
use heimdall_ai::testing::fixed_providers;
use heimdall_ai_eval::corpus;
use heimdall_ai_eval::testing::{ScriptedProvider, Step};
use heimdall_cli::commands::eval::{ProviderSource, ai_eval_with};
use heimdall_cli::{Cli, Command, Console};
use pretty_assertions::assert_eq;
use serde_json::Value;

const CLI_DOCS: [&str; 4] = [
    "01_news_port_contract.txt",
    "12_page_company_about.html",
    "16_transcript_podcast.vtt",
    "26_generic_no_entities.txt",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

/// What the fixture writes for the scratch directory, the repository and the times.
fn mask(text: &str, tmp: &str) -> String {
    let text = text.replace(tmp, "{tmp}").replace(&root().to_string_lossy().into_owned(), "{root}");
    regex_lite(&text)
}

/// Replace `YYYY-MM-DDTHH:MM:SS+00:00` with `{ran_at}`.
fn regex_lite(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let shape = "dddd-dd-ddTdd:dd:dd+00:00";
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let fits = i + shape.len() <= chars.len()
            && shape
                .chars()
                .zip(&chars[i..])
                .all(|(s, c)| if s == 'd' { c.is_ascii_digit() } else { s == *c });
        if fits {
            out.push_str("{ran_at}");
            i += shape.len();
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(u32::from(c)).unwrap()).collect()
}

fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(*b)).collect()
}

#[tokio::test(start_paused = true)]
async fn ai_eval_runs_as_the_python_command() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/ai_eval.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().to_string_lossy().into_owned();
    let work = dir.path().join("corpus");
    std::fs::create_dir(&work).unwrap();
    let source = corpus::corpus_dir();
    let lines = std::fs::read_to_string(source.join(corpus::EXPECTED)).unwrap();
    let keep: Vec<&str> = lines
        .lines()
        .filter(|l| {
            let v: Value = serde_json::from_str(l).unwrap_or(Value::Null);
            CLI_DOCS.contains(&v["doc"].as_str().unwrap_or(""))
        })
        .collect();
    std::fs::write(work.join(corpus::EXPECTED), keep.join("\n") + "\n").unwrap();
    for name in CLI_DOCS {
        std::fs::copy(source.join(name), work.join(name)).unwrap();
    }
    std::fs::create_dir(dir.path().join("other")).unwrap();
    let baseline = dir.path().join("baseline.json");

    for case in fixture.as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        // The baseline as it was before the run.
        match case["before"].as_str() {
            Some(before) => std::fs::write(&baseline, latin1(&before.replace("{tmp}", &tmp))).unwrap(),
            None => {
                let _ = std::fs::remove_file(&baseline);
            }
        }
        let argv: Vec<String> = case["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().replace("{tmp}", &tmp))
            .collect();
        let mut args = vec!["heimdall".to_owned()];
        args.extend(argv);
        let Command::AiEval(eval_args) = Cli::try_parse_from(&args).unwrap().command else { panic!() };
        let script: Vec<Step> =
            case["script"].as_array().unwrap().iter().map(|s| Step::from_json(s).unwrap()).collect();
        let provider = std::sync::Arc::new(if case["local"].as_bool().unwrap() {
            ScriptedProvider::new(script).local()
        } else {
            ScriptedProvider::new(script)
        });
        let providers = if case["local"].as_bool().unwrap() {
            fixed_providers(None, Some(provider.clone()))
        } else {
            fixed_providers(Some(provider.clone()), None)
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = Cursor::new(Vec::new());
        let code = {
            let mut console = Console { out: &mut out, err: &mut err, input: &mut input, interactive: false };
            match ai_eval_with(eval_args, &mut console, ProviderSource::Fixed(providers)).await {
                Ok(code) => code,
                Err(e) => {
                    let _ = heimdall_cli::console::write_error(console.err, &e);
                    e.exit_code()
                }
            }
        };
        let output = String::from_utf8(out).unwrap();
        assert_eq!(
            mask(&output, &tmp),
            case["output"].as_str().unwrap(),
            "{name}: {}",
            String::from_utf8_lossy(&err)
        );
        assert_eq!(i64::from(code), case["exit_code"].as_i64().unwrap(), "{name}");
        assert_eq!(provider.prompts().len() as u64, case["prompts"].as_u64().unwrap(), "{name}");
        for (rel, want) in case["files"].as_object().unwrap() {
            let path = dir.path().join(rel);
            let got = std::fs::read(&path).ok().map(|b| mask(&from_latin1(&b), &tmp));
            assert_eq!(got.as_deref(), want.as_str(), "{name}: {rel}");
        }
        for rel in ["report.json", "half.json"] {
            let _ = std::fs::remove_file(dir.path().join(rel));
        }
    }
}
