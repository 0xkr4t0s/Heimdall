//! The crate layering rule (docs/02 §5, ADR-0043): a platform crate depends only on platform crates
//! in lower layers, an adapter crate only on the few crates the adapter SDK allows, and only the
//! adapter catalogue depends on adapter crates. Dev-dependencies follow the same rule, so a crate's
//! tests build without anything above it.

use std::collections::BTreeMap;

/// The platform crates under `crates/` and their layers. A new crate is added here and to the
/// table in docs/02 §5 in the same change.
pub const PLATFORM: [(&str, u8); 40] = [
    ("heimdall-core", 0),
    ("heimdall-helper-protocol", 0),
    ("heimdall-store", 1),
    ("heimdall-egress", 1),
    ("heimdall-ftm", 1),
    ("heimdall-imaging", 1),
    ("heimdall-http", 1),
    ("heimdall-geoint-types", 1),
    ("heimdall-contract", 1),
    ("heimdall-evidence", 2),
    ("heimdall-graph", 2),
    ("heimdall-ai", 2),
    ("heimdall-auth", 2),
    ("heimdall-solver", 2),
    ("heimdall-adapter-sdk", 2),
    ("heimdall-geoint", 3),
    ("heimdall-cases", 3),
    ("heimdall-fusion", 3),
    ("heimdall-explore", 3),
    ("heimdall-tables", 3),
    ("heimdall-maps", 3),
    ("heimdall-browser", 3),
    ("heimdall-sanctions", 3),
    ("heimdall-helper-link", 3),
    ("heimdall-collector", 3),
    ("heimdall-jobs", 4),
    ("heimdall-adapters", 4),
    ("heimdall-timeline", 4),
    ("heimdall-agent", 5),
    ("heimdall-report", 5),
    ("heimdall-inbox", 5),
    ("heimdall-monitors", 5),
    ("heimdall-nearby", 5),
    ("heimdall-recipes", 5),
    ("heimdall-ask", 6),
    ("heimdall-mcp", 6),
    ("heimdall-worker", 7),
    ("heimdall-api", 7),
    ("heimdall-ai-eval", 7),
    ("heimdall-cli", 8),
];

/// The only platform crates an adapter crate may depend on.
pub const ADAPTER_MAY_USE: [&str; 5] =
    ["heimdall-adapter-sdk", "heimdall-core", "heimdall-imaging", "heimdall-ftm", "heimdall-geoint-types"];

/// The only crate that depends on adapter crates: the catalogue, which holds the list of compiled-in
/// adapters and re-exports each one. The worker, the API and the eval take adapters from it.
pub const ADAPTER_HOST: &str = "heimdall-adapters";

const ADAPTER_PREFIX: &str = "heimdall-adapter-";

/// One workspace member.
#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    /// Its directory, relative to the workspace root, e.g. `crates/heimdall-core`.
    pub dir: String,
    /// Names of every package it depends on, of any kind (normal, build, dev).
    pub dependencies: Vec<String>,
    /// Its manifest has `[lints] workspace = true`.
    pub workspace_lints: bool,
    /// Its manifest has `publish = false` (inherited or not).
    pub never_published: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Platform(u8),
    Adapter,
    Tool,
}

fn kind_of(package: &Package) -> Result<Kind, String> {
    let name = package.name.as_str();
    if package.dir == "xtask" && name == "xtask" {
        return Ok(Kind::Tool);
    }
    if package.dir == format!("crates/{name}") {
        return match PLATFORM.iter().find(|(platform, _)| *platform == name) {
            Some((_, layer)) => Ok(Kind::Platform(*layer)),
            None => Err(format!("{name} is not in the layer table")),
        };
    }
    if package.dir == format!("adapters/{name}") {
        let is_adapter =
            name.starts_with(ADAPTER_PREFIX) && !PLATFORM.iter().any(|(platform, _)| *platform == name);
        return if is_adapter {
            Ok(Kind::Adapter)
        } else {
            Err(format!("{name}: a crate under adapters/ is named {ADAPTER_PREFIX}<area>-<source>"))
        };
    }
    Err(format!(
        "{name} is in {}: crates live in crates/<name> or adapters/<name>, named as their directory",
        package.dir
    ))
}

/// Every way the workspace breaks the rule; empty when it holds.
pub fn check(packages: &[Package]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut kinds: BTreeMap<&str, Kind> = BTreeMap::new();
    for package in packages {
        match kind_of(package) {
            Ok(kind) => {
                kinds.insert(package.name.as_str(), kind);
            }
            Err(problem) => problems.push(problem),
        }
        if !package.workspace_lints {
            problems.push(format!("{}: add `[lints] workspace = true` to its Cargo.toml", package.name));
        }
        if !package.never_published {
            problems.push(format!("{}: add `publish.workspace = true` to its Cargo.toml", package.name));
        }
    }
    for package in packages {
        let name = package.name.as_str();
        let Some(kind) = kinds.get(name).copied() else { continue };
        for dependency in &package.dependencies {
            // Only dependencies inside the workspace are layered.
            let Some(on) = kinds.get(dependency.as_str()).copied() else { continue };
            let problem = match (kind, on) {
                (_, Kind::Tool) => Some(format!("{name} depends on {dependency}, which is a build tool")),
                (Kind::Tool, _) => None,
                (Kind::Platform(layer), Kind::Platform(below)) if below >= layer => Some(format!(
                    "{name} (layer {layer}) depends on {dependency} (layer {below}): a crate depends only on lower layers"
                )),
                (Kind::Platform(_), Kind::Platform(_)) => None,
                (Kind::Platform(_), Kind::Adapter) if name != ADAPTER_HOST => {
                    Some(format!("{name} depends on the adapter {dependency}: only {ADAPTER_HOST} may"))
                }
                (Kind::Platform(_), Kind::Adapter) => None,
                (Kind::Adapter, Kind::Adapter) => {
                    Some(format!("{name} depends on another adapter, {dependency}: adapters are independent"))
                }
                (Kind::Adapter, Kind::Platform(_)) if !ADAPTER_MAY_USE.contains(&dependency.as_str()) => {
                    Some(format!(
                        "{name} depends on {dependency}: an adapter may use only {}",
                        ADAPTER_MAY_USE.join(", ")
                    ))
                }
                (Kind::Adapter, Kind::Platform(_)) => None,
            };
            problems.extend(problem);
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(dir: &str, dependencies: &[&str]) -> Package {
        let name = dir.rsplit('/').next().unwrap().to_owned();
        Package {
            name,
            dir: dir.to_owned(),
            dependencies: dependencies.iter().map(|dep| (*dep).to_owned()).collect(),
            workspace_lints: true,
            never_published: true,
        }
    }

    fn problems(packages: &[Package]) -> Vec<String> {
        check(packages)
    }

    #[test]
    fn the_table_holds_each_crate_once_and_the_adapter_allowance_is_in_it() {
        let mut names: Vec<&str> = PLATFORM.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PLATFORM.len());
        for allowed in ADAPTER_MAY_USE {
            assert!(names.contains(&allowed));
        }
        assert!(names.contains(&ADAPTER_HOST));
    }

    #[test]
    fn dependencies_that_point_downward_pass() {
        let workspace = [
            package("crates/heimdall-core", &["serde"]),
            package("crates/heimdall-store", &["heimdall-core", "sqlx"]),
            package("crates/heimdall-adapter-sdk", &["heimdall-core", "heimdall-ftm"]),
            package("crates/heimdall-ftm", &["heimdall-core"]),
            package("crates/heimdall-jobs", &["heimdall-store", "heimdall-adapter-sdk"]),
            package("crates/heimdall-adapters", &["heimdall-adapter-sdk", "heimdall-adapter-geo-suncalc"]),
            package("crates/heimdall-agent", &["heimdall-jobs"]),
            package("crates/heimdall-worker", &["heimdall-jobs", "heimdall-agent", "heimdall-adapters"]),
            package("crates/heimdall-api", &["heimdall-agent", "heimdall-adapters"]),
            package("crates/heimdall-ai-eval", &["heimdall-agent", "heimdall-adapters"]),
            package("crates/heimdall-cli", &["heimdall-worker", "heimdall-api", "heimdall-ai-eval"]),
            package("adapters/heimdall-adapter-geo-suncalc", &["heimdall-adapter-sdk", "heimdall-core"]),
            package("xtask", &["serde_json"]),
        ];
        assert_eq!(problems(&workspace), Vec::<String>::new());
    }

    #[test]
    fn a_crate_must_not_depend_upward_or_sideways() {
        let upward =
            [package("crates/heimdall-core", &["heimdall-store"]), package("crates/heimdall-store", &[])];
        assert_eq!(problems(&upward).len(), 1);
        assert!(problems(&upward)[0].contains("heimdall-core (layer 0) depends on heimdall-store (layer 1)"));

        let sideways = [
            package("crates/heimdall-graph", &["heimdall-evidence"]),
            package("crates/heimdall-evidence", &[]),
        ];
        assert_eq!(problems(&sideways).len(), 1);
    }

    #[test]
    fn adapters_are_independent_and_use_only_the_sdk_set() {
        let workspace = [
            package(
                "adapters/heimdall-adapter-geo-overpass",
                &["heimdall-adapter-geo-nominatim", "heimdall-store"],
            ),
            package("adapters/heimdall-adapter-geo-nominatim", &["heimdall-adapter-sdk"]),
            package("crates/heimdall-store", &[]),
            package("crates/heimdall-adapter-sdk", &[]),
        ];
        let found = problems(&workspace);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("another adapter"));
        assert!(found[1].contains("an adapter may use only"));
    }

    #[test]
    fn only_the_catalogue_depends_on_adapters() {
        let workspace = [
            package("crates/heimdall-api", &["heimdall-adapter-geo-overpass"]),
            package("crates/heimdall-worker", &["heimdall-adapter-geo-overpass"]),
            package("crates/heimdall-ai-eval", &["heimdall-adapter-geo-overpass"]),
            package("crates/heimdall-adapters", &["heimdall-adapter-geo-overpass"]),
            package("adapters/heimdall-adapter-geo-overpass", &[]),
        ];
        let found = problems(&workspace);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found[0].starts_with("heimdall-api depends on the adapter"));
        assert!(found[1].starts_with("heimdall-worker depends on the adapter"));
        assert!(found[2].starts_with("heimdall-ai-eval depends on the adapter"));
    }

    #[test]
    fn the_processes_sit_above_the_agent_and_beside_each_other() {
        // The API mounts the agent's routes and the worker registers its hook; neither uses the other.
        let sideways =
            [package("crates/heimdall-api", &["heimdall-worker"]), package("crates/heimdall-worker", &[])];
        assert_eq!(problems(&sideways).len(), 1);
        // The agent is handed its registry; it doesn't reach for the catalogue's processes.
        let upward =
            [package("crates/heimdall-agent", &["heimdall-api"]), package("crates/heimdall-api", &[])];
        assert_eq!(problems(&upward).len(), 1);
    }

    #[test]
    fn every_crate_is_known_named_as_its_directory_and_follows_the_workspace_lints() {
        let unknown = [package("crates/heimdall-extras", &[])];
        assert!(problems(&unknown)[0].contains("not in the layer table"));

        let misplaced = [package("tools/heimdall-core", &[])];
        assert!(problems(&misplaced)[0].contains("crates live in"));

        let misnamed = [package("adapters/geo-overpass", &[])];
        assert!(problems(&misnamed)[0].contains("heimdall-adapter-<area>-<source>"));

        let sdk_in_adapters = [package("adapters/heimdall-adapter-sdk", &[])];
        assert_eq!(problems(&sdk_in_adapters).len(), 1);

        let mut loose = package("crates/heimdall-core", &[]);
        loose.workspace_lints = false;
        loose.never_published = false;
        assert_eq!(problems(&[loose]).len(), 2);

        let on_tool = [package("crates/heimdall-core", &["xtask"]), package("xtask", &[])];
        assert!(problems(&on_tool)[0].contains("build tool"));
    }
}
