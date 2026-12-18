//! The workspace's crates, as `cargo metadata` and their manifests describe them.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::layers::Package;

pub fn load() -> Result<Vec<Package>, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    // The one process xtask starts: cargo itself, to describe the workspace.
    #[allow(clippy::disallowed_methods)]
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .output()
        .map_err(|err| format!("can't run cargo metadata: {err}"))?;
    if !output.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let metadata: Value =
        serde_json::from_slice(&output.stdout).map_err(|err| format!("can't read cargo metadata: {err}"))?;
    let root = metadata["workspace_root"].as_str().ok_or("cargo metadata names no workspace root")?;
    let packages = metadata["packages"].as_array().ok_or("cargo metadata lists no packages")?;
    packages.iter().map(|package| read(Path::new(root), package)).collect()
}

fn read(root: &Path, package: &Value) -> Result<Package, String> {
    let name = package["name"].as_str().ok_or("a package has no name")?.to_owned();
    let manifest = package["manifest_path"].as_str().ok_or_else(|| format!("{name} has no manifest path"))?;
    let manifest = Path::new(manifest);
    let dir = manifest
        .parent()
        .and_then(|dir| dir.strip_prefix(root).ok())
        .map(|dir| dir.to_string_lossy().replace('\\', "/"))
        .ok_or_else(|| format!("{name} is outside the workspace"))?;
    let dependencies = package["dependencies"]
        .as_array()
        .map(|deps| deps.iter().filter_map(|dep| dep["name"].as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let text = std::fs::read_to_string(manifest)
        .map_err(|err| format!("can't read {}: {err}", manifest.display()))?;
    let table: toml::Table =
        toml::from_str(&text).map_err(|err| format!("can't parse {}: {err}", manifest.display()))?;
    let workspace_lints =
        table.get("lints").and_then(|lints| lints.get("workspace")).and_then(toml::Value::as_bool)
            == Some(true);
    // `publish = false` shows as an empty list of registries.
    let never_published = package["publish"].as_array().is_some_and(Vec::is_empty);
    Ok(Package { name, dir, dependencies, workspace_lints, never_published })
}
