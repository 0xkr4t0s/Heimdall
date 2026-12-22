//! Which parts of Heimdall's source deserve a closer look in a review, by path. A mark says nothing about
//! the change itself, and a file without one can still do harm.

use heimdall_helper_protocol::change::Area;

/// Folders end in `/`; anything else is one file.
const PLACES: &[(Area, &[&str])] = &[
    (
        Area::Egress,
        &[
            "crates/heimdall-egress/",
            "crates/heimdall-browser/",
            "crates/heimdall-adapter-sdk/",
            "crates/heimdall-collector/",
        ],
    ),
    (
        Area::SignIn,
        &[
            "crates/heimdall-auth/",
            "crates/heimdall-http/",
            "crates/heimdall-mcp/",
            "crates/heimdall-core/src/secret.rs",
            "crates/heimdall-core/src/vault.rs",
            "crates/heimdall-ai/src/guard.rs",
            "crates/heimdall-ai/src/keys.rs",
            "crates/heimdall-ai/src/plans/",
            "crates/heimdall-helper-link/src/plans.rs",
            "frontend/src/features/auth/",
            "tools/helper/images/ask/",
            "tools/helper/src/ask.rs",
        ],
    ),
    (Area::Evidence, &["crates/heimdall-evidence/", "crates/heimdall-core/src/evidence.rs"]),
    (Area::Migrations, &["migrations/"]),
    (Area::Build, &[".cargo/", ".github/", "deploy/", "scripts/", "xtask/"]),
    (Area::AgentInstructions, &[".claude/"]),
    (Area::Helper, &["tools/helper/", "crates/heimdall-helper-link/", "crates/heimdall-helper-protocol/"]),
];

/// Files that matter wherever they are, by name.
const NAMES: &[(Area, &[&str])] = &[
    (
        Area::Dependencies,
        &[
            "cargo.toml",
            "cargo.lock",
            "deny.toml",
            "package.json",
            "package-lock.json",
            "pyproject.toml",
            "requirements.in",
            "requirements.txt",
            "uv.lock",
        ],
    ),
    (
        Area::Build,
        &[
            ".gitattributes",
            ".npmrc",
            "build.rs",
            "clippy.toml",
            "dockerfile",
            "eslint.config.js",
            "index.html",
            "openapi-ts.config.ts",
            "playwright.config.ts",
            "rust-toolchain",
            "rust-toolchain.toml",
            "vite.config.ts",
        ],
    ),
    (Area::AgentInstructions, &["agents.md", "claude.md", "claude.local.md", "skill.md", ".mcp.json"]),
];

/// The areas `path` is in. Without regard to case, because a Mac has none: `claude.md` is read as
/// `CLAUDE.md` there.
pub fn of(path: &str) -> Vec<Area> {
    let path = path.to_lowercase();
    let name = path.rsplit('/').next().unwrap_or_default();
    let mut areas = Vec::new();
    let mut add = |area| {
        if !areas.contains(&area) {
            areas.push(area);
        }
    };
    for (area, places) in PLACES {
        let inside =
            |place: &&str| if place.ends_with('/') { path.starts_with(*place) } else { path == **place };
        if places.iter().any(inside) {
            add(*area);
        }
    }
    for (area, names) in NAMES {
        if names.contains(&name) {
            add(*area);
        }
    }
    if name.ends_with(".dockerfile") {
        add(Area::Build);
    }
    if path.split('/').any(|part| part == ".claude") {
        add(Area::AgentInstructions);
    }
    areas
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn a_path_has_the_marks_of_its_place_and_its_name() {
        for (path, areas) in [
            ("crates/heimdall-egress/src/lib.rs", vec![Area::Egress]),
            ("crates/heimdall-egress/Cargo.toml", vec![Area::Egress, Area::Dependencies]),
            ("crates/heimdall-auth/src/totp.rs", vec![Area::SignIn]),
            ("crates/heimdall-evidence/src/lib.rs", vec![Area::Evidence]),
            ("migrations/0040_more.sql", vec![Area::Migrations]),
            ("frontend/package-lock.json", vec![Area::Dependencies]),
            (".github/workflows/rust.yml", vec![Area::Build]),
            ("deploy/images/tor.Dockerfile", vec![Area::Build]),
            ("crates/heimdall-new/build.rs", vec![Area::Build]),
            ("Claude.md", vec![Area::AgentInstructions]),
            ("frontend/.claude/settings.json", vec![Area::AgentInstructions]),
            ("tools/helper/src/areas.rs", vec![Area::Helper]),
            ("tools/helper/src/ask.rs", vec![Area::SignIn, Area::Helper]),
            ("adapters/heimdall-adapter-ti-rdap/src/lib.rs", vec![]),
            ("docs/migrations/notes.md", vec![]),
        ] {
            assert_eq!(of(path), areas, "{path}");
        }
    }

    /// A folder that was renamed would lose its mark without anyone noticing.
    #[test]
    fn every_place_is_there() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for place in PLACES.iter().flat_map(|(_, places)| *places) {
            assert!(root.join(place).exists(), "{place}");
        }
    }
}
