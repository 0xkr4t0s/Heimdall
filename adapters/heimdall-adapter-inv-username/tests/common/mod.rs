//! Test kit: stand-ins for Maigret and Sherlock (Python scripts in `tests/fixtures`) started as real
//! processes through small `sh` wrappers, as the reference's tests start them.
#![allow(clippy::unwrap_used, dead_code)]

use std::path::{Path, PathBuf};

use heimdall_adapter_inv_username::{InvUsername, adapter};
use heimdall_adapter_sdk::testing::FakeContext;
use serde_json::{Map, Value, json};

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// `python3` on this process's `PATH`.
pub fn python() -> PathBuf {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .map(|d| Path::new(d).join("python3"))
        .find(|p| p.is_file())
        .expect("python3 on PATH (the fake tools are Python scripts)")
}

/// An executable `dir/name` that runs `script` (a fixture) with `pre` before the tool's arguments.
/// `env` is baked in: the tool kit gives a tool nothing of the worker's environment.
///
/// `dir/name` is a symlink to the committed `tests/fixtures/tool.sh`, which sources `dir/name.conf`.
/// Writing an executable here and starting it could fail with "executable file busy" (ETXTBSY)
/// when a parallel test forks while the file is still open for writing.
pub fn wrapper(dir: &Path, name: &str, script: &str, pre: &[&str], env: &[(&str, String)]) -> String {
    std::fs::create_dir_all(dir).unwrap();
    let bin = dir.join(name);
    let vars: String = env.iter().map(|(k, v)| format!("{k}=\"{v}\" ")).collect();
    let args: String = pre.iter().map(|a| format!("\"{a}\" ")).collect();
    let body = format!(
        "{vars}exec \"{}\" \"{}\" {args}\"$@\"\n",
        python().display(),
        fixtures().join(script).display()
    );
    std::fs::write(dir.join(format!("{name}.conf")), body).unwrap();
    std::os::unix::fs::symlink(fixtures().join("tool.sh"), &bin).unwrap();
    bin.to_string_lossy().into_owned()
}

/// The reference's two stand-ins, `fake_maigret.py` and `fake_sherlock.py`.
pub fn bins(dir: &Path) -> (String, String) {
    (
        wrapper(dir, "maigret", "fake_maigret.py", &[], &[]),
        wrapper(dir, "sherlock", "fake_sherlock.py", &[], &[]),
    )
}

/// The adapter's `[config]` with these binaries and overrides.
pub fn config_with(maigret: &str, sherlock: &str, extra: &[(&str, Value)]) -> Map<String, Value> {
    let mut config = heimdall_adapter_sdk::Adapter::meta(&adapter()).config.clone();
    config.insert("maigret_bin".to_owned(), json!(maigret));
    config.insert("sherlock_bin".to_owned(), json!(sherlock));
    for (k, v) in extra {
        config.insert((*k).to_owned(), v.clone());
    }
    config
}

pub fn make_ctx(adapter: &InvUsername, tmp: &Path, extra: &[(&str, Value)]) -> FakeContext {
    let (m, s) = bins(&tmp.join("bin"));
    FakeContext::new(adapter).with_scratch(tmp.join("scratch")).with_config(config_with(&m, &s, extra))
}

/// What a stand-in recorded, one entry per call: argv, environment, working directory.
pub fn calls(ctx: &FakeContext, tool: &str) -> Vec<Value> {
    let scratch = heimdall_adapter_sdk::RunContext::scratch_dir(ctx).unwrap();
    let path = scratch.join(format!("{tool}-calls.jsonl"));
    match std::fs::read_to_string(path) {
        Ok(text) => text.lines().map(|l| serde_json::from_str(l).unwrap()).collect(),
        Err(_) => Vec::new(),
    }
}
