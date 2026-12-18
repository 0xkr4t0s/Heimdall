//! The geolocation skills registry and its lint (GEO-013, docs/13 §5, ADR-0029), ported from
//! `heimdall/geoint/registry.py`.
//!
//! A skill is a directory `<id>/` with `SKILL.md` (frontmatter `name`, `description`, then the
//! instructions), `skill.toml` (Heimdall's metadata) and `references/` (notes and JSON tables).
//! Heimdall ships no skills: the operator's pack is mounted at `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR`.
//!
//! - [`lint_skill`] checks one package and returns every problem; [`load`] lints every package and
//!   keeps the valid ones, so one broken skill never takes the workbench down.
//! - Progressive disclosure: triage sees only [`SkillRegistry::render_catalogue`];
//!   [`SkillRegistry::select`] picks the skills for a scene, [`SkillRegistry::render_skill`] gives a
//!   picked skill's body, and [`SkillRegistry::read_reference`] one of its declared files.
//! - Each skill directory pins its packages in `skills.lock.json` at its root (version and content
//!   hash), so a change without a version bump fails the lint.
//!
//! Python raises in a few places instead of reporting (a file that isn't UTF-8, a reference table
//! whose country list holds a list, a malformed lock file); [`load`] returns a [`LoadError`] naming
//! the exception there.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use heimdall_adapter_sdk::pystr;
use heimdall_adapter_sdk::pyyaml;
use heimdall_geoint_types::vocab::{
    ANY_SCENE, CLUE_TYPES, STREETVIEW_META, is_iso_alpha2, is_scene_tag, is_tool,
};
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::pyval::{self, PyVal};

pub const LOCK_NAME: &str = "skills.lock.json";
pub const TOML_KEYS: [&str; 7] =
    ["clue_types", "id", "references", "regions", "scene_tags", "tools", "version"];
pub const FRONTMATTER_KEYS: [&str; 2] = ["description", "name"];
pub const BODY_SECTIONS: [&str; 6] = [
    "## Find it",
    "## Read it",
    "## What it implies",
    "## Confusions",
    "## When not to trust it",
    "## Sources",
];
pub const DESCRIPTION_LEN: (usize, usize) = (40, 1024);
pub const MAX_REFERENCE_BYTES: u64 = 512 * 1024;
pub const MAX_SKILL_MD_BYTES: u64 = 64 * 1024;

#[allow(clippy::unwrap_used)] // constant patterns
static SEMVER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$").unwrap());
#[allow(clippy::unwrap_used)]
static KEBAB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$").unwrap());
#[allow(clippy::unwrap_used)]
static FRONTMATTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\A---\n(.*?)\n---\n(.*)").unwrap());
#[allow(clippy::unwrap_used)]
static BODY_TOOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`((?:media|geo|web)_[a-z_]+|revimg_\*)`").unwrap());
#[allow(clippy::unwrap_used)]
static BODY_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`(references/[^`\s\x1c-\x1f]+)`").unwrap());
/// Key-shaped strings. The secret guard checks every prompt before it is sent (06 §7); this catches
/// a key pasted into a skill at review time instead.
#[allow(clippy::unwrap_used)]
static SECRET_SHAPES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"sk-ant-[A-Za-z0-9_-]{8,}|sk-[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35}|gh[pousr]_[A-Za-z0-9]{30,}|xox[baprs]-[A-Za-z0-9-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY-----|(?i:(?:api[_-]?key|secret|token|password)[\s\x1c-\x1f]*[:=][\s\x1c-\x1f]*['\x22]?[A-Za-z0-9_\-]{16,})",
    )
    .unwrap()
});

/// Where a skill came from. Built-ins win an id clash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Builtin,
    Extra,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Builtin => "builtin",
            Source::Extra => "extra",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warning => "warning",
        }
    }
}

/// One problem the lint found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintIssue {
    pub skill: String,
    pub message: String,
    pub level: Level,
}

impl fmt::Display for LintIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.level.as_str().to_uppercase(), self.skill, self.message)
    }
}

/// Where Python raises instead of reporting an issue: the exception's name and its text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{python}: {message}")]
pub struct LoadError {
    pub python: &'static str,
    pub message: String,
}

fn raise(python: &'static str, message: impl Into<String>) -> LoadError {
    LoadError { python, message: message.into() }
}

/// A refusal of [`SkillRegistry`]'s lookups (Python's `SkillError`), or a file read that raises.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillError {
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Raised(LoadError),
}

/// A valid skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub id: String,
    pub version: String,
    pub description: String,
    pub body: String,
    pub clue_types: Vec<String>,
    pub scene_tags: Vec<String>,
    pub regions: Vec<String>,
    pub tools: Vec<String>,
    pub references: Vec<String>,
    pub path: PathBuf,
    pub source: Source,
    pub digest: String,
}

impl Skill {
    /// What a clue records as the skill it came from.
    pub fn reference(&self) -> String {
        format!("{}@{}", self.id, self.version)
    }

    pub fn always_offered(&self) -> bool {
        self.scene_tags.is_empty() || self.scene_tags.iter().any(|t| t == ANY_SCENE)
    }

    pub fn streetview_only(&self) -> bool {
        self.scene_tags.iter().any(|t| t == STREETVIEW_META)
    }
}

/// Why a skill was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Requested,
    Always,
    Scene,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Requested => "requested",
            Reason::Always => "always",
            Reason::Scene => "scene",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selected<'a> {
    pub skill: &'a Skill,
    pub reason: Reason,
    /// Tagged `streetview_meta`, and the subject is not a Street View capture.
    pub downweighted: bool,
}

/// The loaded skills (by id) and every issue the lint found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillRegistry {
    pub skills: BTreeMap<String, Skill>,
    pub issues: Vec<LintIssue>,
}

impl SkillRegistry {
    pub fn get(&self, skill_id: &str) -> Result<&Skill, SkillError> {
        self.skills
            .get(skill_id)
            .ok_or_else(|| SkillError::Refused(format!("no skill named {}", pystr::repr(skill_id))))
    }

    /// A clue's `id@version`. Only the current version is loaded; an older one is an error.
    pub fn resolve(&self, reference: &str) -> Result<&Skill, SkillError> {
        let (skill_id, version) = reference.split_once('@').unwrap_or((reference, ""));
        let skill = self.get(skill_id)?;
        if !version.is_empty() && version != skill.version {
            return Err(SkillError::Refused(format!("{skill_id} is at {}, not {version}", skill.version)));
        }
        Ok(skill)
    }

    /// Every skill, by id.
    pub fn catalogue(&self) -> Vec<&Skill> {
        self.skills.values().collect()
    }

    /// The block every triage prompt gets: one line per skill, nothing loaded yet.
    pub fn render_catalogue(&self) -> String {
        self.catalogue()
            .iter()
            .map(|s| format!("- {}: {}", s.reference(), s.description))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Triage selection: the skills asked for, the always-offered ones, and the ones whose scene
    /// tags match. Region-specific skills drop out once `countries` (the current candidate country
    /// set, if known) leaves their regions. Unknown requested ids are ignored.
    pub fn select<'a>(
        &'a self,
        scene_tags: &[&str],
        requested: &[&str],
        countries: Option<&[&str]>,
    ) -> Vec<Selected<'a>> {
        let tags: HashSet<&str> = scene_tags.iter().copied().collect();
        let streetview = tags.contains(STREETVIEW_META);
        let mut wanted: Vec<&str> = Vec::new();
        for r in requested {
            if self.skills.contains_key(*r) && !wanted.contains(r) {
                wanted.push(r);
            }
        }
        let allowed: Option<HashSet<String>> = countries.map(|cs| cs.iter().map(|c| py_upper(c)).collect());
        let order = wanted
            .iter()
            .filter_map(|r| self.skills.get(*r))
            .chain(self.catalogue().into_iter().filter(|s| !wanted.contains(&s.id.as_str())));
        let mut out = Vec::new();
        for skill in order {
            if let Some(allowed) = &allowed
                && !skill.regions.iter().any(|r| r == "*")
                && !skill.regions.iter().any(|r| allowed.contains(r))
            {
                continue;
            }
            let reason = if wanted.contains(&skill.id.as_str()) {
                Reason::Requested
            } else if skill.always_offered() {
                Reason::Always
            } else if skill.scene_tags.iter().any(|t| tags.contains(t.as_str())) {
                Reason::Scene
            } else {
                continue;
            };
            out.push(Selected { skill, reason, downweighted: skill.streetview_only() && !streetview });
        }
        out
    }

    /// A picked skill's instructions, for a round prompt.
    pub fn render_skill(&self, skill_id: &str) -> Result<String, SkillError> {
        let skill = self.get(skill_id)?;
        let quoted = |items: &[String]| {
            if items.is_empty() {
                "none".to_owned()
            } else {
                items.iter().map(|r| format!("`{r}`")).collect::<Vec<_>>().join(", ")
            }
        };
        Ok(format!(
            "## Skill {}\nClue types: {}. Tools: {}. References: {}.\n\n{}\n",
            skill.reference(),
            skill.clue_types.join(", "),
            quoted(&skill.tools),
            quoted(&skill.references),
            pystr::strip(&skill.body)
        ))
    }

    /// One reference file, by the name the skill declares (`references/x.json` or `x.json`).
    pub fn read_reference(&self, skill_id: &str, name: &str) -> Result<String, SkillError> {
        let skill = self.get(skill_id)?;
        let wanted =
            if name.starts_with("references/") { name.to_owned() } else { format!("references/{name}") };
        if !skill.references.contains(&wanted) {
            return Err(SkillError::Refused(format!("{} has no reference {}", skill.id, pystr::repr(name))));
        }
        let Some(path) = inside(&skill.path, &wanted) else {
            return Err(SkillError::Refused(format!("{}: {wanted} is outside the skill", skill.id)));
        };
        read_text(&path).map_err(SkillError::Raised)
    }
}

/// `str.upper()` for the ASCII country codes this compares against (other letters can't match).
fn py_upper(text: &str) -> String {
    text.chars().flat_map(char::to_uppercase).collect()
}

// --- files ------------------------------------------------------------------------------------------

/// `Path.read_text(encoding="utf-8")`: strict UTF-8, and universal newlines (`\r\n` and `\r` read
/// as `\n`).
pub fn read_text(path: &Path) -> Result<String, LoadError> {
    let bytes = std::fs::read(path).map_err(|e| raise(os_error_name(&e), e.to_string()))?;
    let text = String::from_utf8(bytes).map_err(|e| raise("UnicodeDecodeError", e.to_string()))?;
    Ok(universal_newlines(&text))
}

fn universal_newlines(text: &str) -> String {
    if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.to_owned() }
}

fn os_error_name(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        std::io::ErrorKind::IsADirectory => "IsADirectoryError",
        _ => "OSError",
    }
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// `os.path.realpath`: symlinks resolved where the path exists, `..` taken lexically after them.
fn realpath(path: &Path) -> PathBuf {
    fn walk(out: &mut PathBuf, path: &Path, depth: usize) {
        for comp in path.components() {
            match comp {
                Component::Prefix(_) | Component::RootDir => {
                    *out = PathBuf::from(comp.as_os_str());
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                Component::Normal(part) => {
                    out.push(part);
                    if depth < 40
                        && let Ok(meta) = std::fs::symlink_metadata(&*out)
                        && meta.file_type().is_symlink()
                        && let Ok(target) = std::fs::read_link(&*out)
                    {
                        out.pop();
                        walk(out, &target, depth + 1);
                    }
                }
            }
        }
    }
    let start = if path.is_absolute() { PathBuf::new() } else { std::env::current_dir().unwrap_or_default() };
    let mut out = start;
    walk(&mut out, path, 0);
    out
}

/// `directory / rel`, resolved, when it stays inside `directory`.
fn inside(directory: &Path, rel: &str) -> Option<PathBuf> {
    let path = realpath(&directory.join(rel));
    path.starts_with(realpath(directory)).then_some(path)
}

/// Every file under `dir`, recursively, in `sorted(Path)` order (by path parts).
fn files_under(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                walk(&path, out);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out.sort_by_key(|a| parts(a));
    out
}

fn parts(path: &Path) -> Vec<String> {
    path.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect()
}

fn rel_posix(path: &Path, directory: &Path) -> String {
    path.strip_prefix(directory).map(|p| parts(p).join("/")).unwrap_or_default()
}

/// Package directories under `root` (hidden and dunder directories are not packages).
pub fn skill_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            !name.starts_with('.') && !name.starts_with('_')
        })
        .collect();
    out.sort_by_key(|a| parts(a));
    out
}

/// What a skill's version covers: `SKILL.md`, `skill.toml` and `references/` (not `examples/`).
fn content_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = vec![directory.join("SKILL.md"), directory.join("skill.toml")];
    let ref_dir = directory.join("references");
    if ref_dir.is_dir() {
        files.extend(files_under(&ref_dir));
    }
    files.into_iter().filter(|f| f.is_file()).collect()
}

/// SHA-256 over the skill's content files, path and bytes, in path order.
pub fn digest(directory: &Path) -> String {
    let mut h = Sha256::new();
    for path in content_files(directory) {
        let rel = rel_posix(&path, directory);
        let data = std::fs::read(&path).unwrap_or_default();
        h.update((rel.len() as u32).to_be_bytes());
        h.update(rel.as_bytes());
        h.update((data.len() as u64).to_be_bytes());
        h.update(&data);
    }
    hex::encode(h.finalize())
}

// --- loading and lint -------------------------------------------------------------------------------

/// Lint every package and keep the ones without errors. Built-ins win an id clash. With `locks`, each
/// directory that holds skills is checked against the `skills.lock.json` at its root.
pub fn load(builtin: &Path, extra: Option<&Path>, locks: bool) -> Result<SkillRegistry, LoadError> {
    let mut registry = SkillRegistry::default();
    let mut roots: Vec<(&Path, Source)> = vec![(builtin, Source::Builtin)];
    if let Some(extra) = extra {
        roots.push((extra, Source::Extra));
    }
    for (root, source) in &roots {
        for directory in skill_dirs(root) {
            let (skill, issues) = lint_skill(&directory, *source)?;
            let failed = issues.iter().any(|i| i.level == Level::Error);
            registry.issues.extend(issues);
            let Some(skill) = skill else { continue };
            if failed {
                continue;
            }
            if registry.skills.contains_key(&skill.id) {
                registry.issues.push(LintIssue {
                    skill: skill.id.clone(),
                    message: format!("{} duplicates a skill already loaded; skipped", directory.display()),
                    level: Level::Error,
                });
                continue;
            }
            registry.skills.insert(skill.id.clone(), skill);
        }
    }
    if locks {
        for (root, source) in &roots {
            let lock = root.join(LOCK_NAME);
            if !skill_dirs(root).is_empty() || lock.is_file() {
                let locked = read_lock(&lock)?;
                let found = check_lock(&registry, &locked, *source)?;
                registry.issues.extend(found);
            }
        }
    }
    Ok(registry)
}

pub fn lint(builtin: &Path, extra: Option<&Path>, locks: bool) -> Result<Vec<LintIssue>, LoadError> {
    Ok(load(builtin, extra, locks)?.issues)
}

/// One package: the skill when it has no errors, and every issue.
pub fn lint_skill(directory: &Path, source: Source) -> Result<(Option<Skill>, Vec<LintIssue>), LoadError> {
    let name = directory.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut issues: Vec<LintIssue> = Vec::new();
    let mut err = |issues: &mut Vec<LintIssue>, message: String| {
        issues.push(LintIssue { skill: name.clone(), message, level: Level::Error });
    };
    let warn = |issues: &mut Vec<LintIssue>, message: String| {
        issues.push(LintIssue { skill: name.clone(), message, level: Level::Warning });
    };

    if !KEBAB.is_match(&name) {
        err(&mut issues, "directory name is not kebab-case".to_owned());
    }

    // SKILL.md
    let skill_md = directory.join("SKILL.md");
    if !skill_md.is_file() {
        err(&mut issues, "no SKILL.md".to_owned());
        return Ok((None, issues));
    }
    if file_size(&skill_md) > MAX_SKILL_MD_BYTES {
        err(&mut issues, format!("SKILL.md is over {MAX_SKILL_MD_BYTES} bytes"));
    }
    let text = read_text(&skill_md)?;
    let Some(m) = FRONTMATTER.captures(&text) else {
        err(&mut issues, "SKILL.md has no YAML frontmatter".to_owned());
        return Ok((None, issues));
    };
    let (front_text, body) =
        (m.get(1).map_or("", |g| g.as_str()), m.get(2).map_or("", |g| g.as_str()).to_owned());
    let loaded = if yaml_tab_outside_scalars(front_text) {
        Err("while scanning for the next token: found character '\\t' that cannot start any token".to_owned())
    } else {
        pyyaml::safe_load(front_text).map_err(|e| e.to_string())
    };
    let meta = match loaded {
        Ok(v) => pyval::from_yaml(&v),
        Err(e) => {
            err(&mut issues, format!("SKILL.md frontmatter is not YAML: {e}"));
            return Ok((None, issues));
        }
    };
    let PyVal::Dict(items) = meta else {
        err(&mut issues, "SKILL.md frontmatter is not a mapping".to_owned());
        return Ok((None, issues));
    };
    // `{str(k): v}`: a later key with the same text replaces the value, keeping the first place.
    let mut front: Vec<(String, PyVal)> = Vec::new();
    for (k, v) in items {
        let key = k.str();
        match front.iter_mut().find(|(fk, _)| *fk == key) {
            Some(slot) => slot.1 = v,
            None => front.push((key, v)),
        }
    }
    let front_get = |k: &str| front.iter().find(|(fk, _)| fk == k).map(|(_, v)| v);
    let keys: BTreeSet<&str> = front.iter().map(|(k, _)| k.as_str()).collect();
    if keys != FRONTMATTER_KEYS.into_iter().collect() {
        err(
            &mut issues,
            format!(
                "frontmatter keys must be {}, not {}",
                repr_strs(FRONTMATTER_KEYS.iter().copied()),
                repr_strs(keys.iter().copied())
            ),
        );
    }
    if front_get("name").and_then(PyVal::as_str) != Some(name.as_str()) {
        err(
            &mut issues,
            format!(
                "frontmatter name {} is not the directory name",
                front_get("name").map_or_else(|| "None".to_owned(), PyVal::repr)
            ),
        );
    }
    let mut description = match front_get("description") {
        Some(PyVal::Str(d))
            if (DESCRIPTION_LEN.0..=DESCRIPTION_LEN.1).contains(&pystr::len(pystr::strip(d))) =>
        {
            d.clone()
        }
        _ => {
            err(
                &mut issues,
                format!(
                    "description must be text of {} to {} characters",
                    DESCRIPTION_LEN.0, DESCRIPTION_LEN.1
                ),
            );
            String::new()
        }
    };

    // skill.toml
    let toml_path = directory.join("skill.toml");
    if !toml_path.is_file() {
        err(&mut issues, "no skill.toml".to_owned());
        return Ok((None, issues));
    }
    let toml_text = read_text(&toml_path)?;
    let toml: Vec<(String, PyVal)> = match toml_text.parse::<toml::Table>() {
        Ok(t) => t.iter().map(|(k, v)| (k.clone(), pyval::from_toml(v))).collect(),
        Err(e) => {
            err(&mut issues, format!("skill.toml: {}", e.message()));
            return Ok((None, issues));
        }
    };
    let toml_get = |k: &str| toml.iter().find(|(tk, _)| tk == k).map(|(_, v)| v);
    let toml_keys: BTreeSet<&str> = toml.iter().map(|(k, _)| k.as_str()).collect();
    let expected: BTreeSet<&str> = TOML_KEYS.into_iter().collect();
    if toml_keys != expected {
        let missing: Vec<&str> = expected.difference(&toml_keys).copied().collect();
        let unknown: Vec<&str> = toml_keys.difference(&expected).copied().collect();
        let mut parts = Vec::new();
        if !missing.is_empty() {
            parts.push(format!("missing {}", missing.join(", ")));
        }
        if !unknown.is_empty() {
            parts.push(format!("unknown {}", unknown.join(", ")));
        }
        err(&mut issues, format!("skill.toml keys: {}", parts.join("; ")));
    }
    if toml_get("id").and_then(PyVal::as_str) != Some(name.as_str()) {
        err(
            &mut issues,
            format!(
                "skill.toml id {} is not the directory name",
                toml_get("id").map_or_else(|| "None".to_owned(), PyVal::repr)
            ),
        );
    }
    let version = match toml_get("version") {
        Some(PyVal::Str(v)) if SEMVER.is_match(v) => v.clone(),
        other => {
            err(
                &mut issues,
                format!(
                    "version {} is not semver (MAJOR.MINOR.PATCH)",
                    other.map_or_else(|| "None".to_owned(), PyVal::repr)
                ),
            );
            "0.0.0".to_owned()
        }
    };

    let clue_types = str_list(toml_get("clue_types"), "clue_types", &mut issues, &mut err);
    if clue_types.is_empty() {
        err(&mut issues, "clue_types is empty".to_owned());
    }
    for c in &clue_types {
        if !CLUE_TYPES.contains(&c.as_str()) {
            err(&mut issues, format!("unknown clue type {} (docs/13 §5.3)", pystr::repr(c)));
        }
    }
    let scene_tags = str_list(toml_get("scene_tags"), "scene_tags", &mut issues, &mut err);
    for t in &scene_tags {
        if !is_scene_tag(t) {
            err(&mut issues, format!("unknown scene tag {}", pystr::repr(t)));
        }
    }
    let regions = str_list(toml_get("regions"), "regions", &mut issues, &mut err);
    if regions != ["*"] {
        if regions.is_empty() {
            err(&mut issues, r#"regions is empty; use ["*"] for everywhere"#.to_owned());
        }
        for r in &regions {
            if !is_iso_alpha2(r) {
                err(&mut issues, format!("region {} is not an ISO 3166-1 alpha-2 code", pystr::repr(r)));
            }
        }
    }
    let tools = str_list(toml_get("tools"), "tools", &mut issues, &mut err);
    for t in &tools {
        if !is_tool(t) {
            err(&mut issues, format!("unknown tool {} (docs/13 §6)", pystr::repr(t)));
        }
    }
    let references = str_list(toml_get("references"), "references", &mut issues, &mut err);
    if references.is_empty() {
        err(&mut issues, "references is empty".to_owned());
    }

    // body
    if clue_types != ["other"] {
        for section in BODY_SECTIONS {
            if !body.contains(section) {
                err(&mut issues, format!("SKILL.md is missing {}", pystr::repr(section)));
            }
        }
    }
    let named_tools: BTreeSet<String> = BODY_TOOL.captures_iter(&body).map(|c| c[1].to_owned()).collect();
    let undeclared: Vec<&str> =
        named_tools.iter().filter(|t| !tools.contains(t)).map(String::as_str).collect();
    if !undeclared.is_empty() {
        err(
            &mut issues,
            format!("SKILL.md names tools skill.toml does not declare: {}", undeclared.join(", ")),
        );
    }
    let named_refs: BTreeSet<String> = BODY_REF.captures_iter(&body).map(|c| c[1].to_owned()).collect();
    let undeclared: Vec<&str> =
        named_refs.iter().filter(|r| !references.contains(r)).map(String::as_str).collect();
    if !undeclared.is_empty() {
        err(
            &mut issues,
            format!("SKILL.md names references skill.toml does not declare: {}", undeclared.join(", ")),
        );
    }

    // references
    for reference in &references {
        if !reference.starts_with("references/") {
            err(&mut issues, format!("reference {} is not under references/", pystr::repr(reference)));
            continue;
        }
        let Some(path) = inside(directory, reference) else {
            err(&mut issues, format!("reference {} points outside the skill", pystr::repr(reference)));
            continue;
        };
        if !path.is_file() {
            err(&mut issues, format!("reference {reference} is missing"));
            continue;
        }
        if file_size(&path) > MAX_REFERENCE_BYTES {
            err(&mut issues, format!("reference {reference} is over {MAX_REFERENCE_BYTES} bytes"));
            continue;
        }
        if path.file_name().is_some_and(|n| suffix(&n.to_string_lossy()) == ".json") {
            for message in lint_table(&path, &clue_types)? {
                err(&mut issues, format!("{reference}: {message}"));
            }
        }
    }
    let ref_dir = directory.join("references");
    if ref_dir.is_dir() {
        for path in files_under(&ref_dir) {
            let rel = rel_posix(&path, directory);
            if !references.contains(&rel) {
                warn(
                    &mut issues,
                    format!("{rel} is not declared in skill.toml, so the agent can't ask for it"),
                );
            }
        }
    }

    // secrets
    for path in content_files(directory) {
        let rel = rel_posix(&path, directory);
        let Ok(content) = std::fs::read(&path).map(String::from_utf8) else { continue };
        let Ok(content) = content else {
            err(&mut issues, format!("{rel} is not UTF-8 text"));
            continue;
        };
        if SECRET_SHAPES.is_match(&universal_newlines(&content)) {
            err(&mut issues, format!("{rel} contains something shaped like a key or secret"));
        }
    }

    if issues.iter().any(|i| i.level == Level::Error) {
        return Ok((None, issues));
    }
    description = pystr::collapse_space(pystr::strip(&description));
    Ok((
        Some(Skill {
            id: name.clone(),
            version,
            description,
            body,
            clue_types,
            scene_tags,
            regions,
            tools,
            references,
            path: directory.to_path_buf(),
            source,
            digest: digest(directory),
        }),
        issues,
    ))
}

/// Whether PyYAML's scanner stops at a tab: it reads a tab only inside a quoted scalar, a block
/// scalar's text and a comment, and anywhere else ("found character '\t' that cannot start any
/// token"), which the YAML parser `heimdall-adapter-sdk` reads with allows inside plain scalars.
fn yaml_tab_outside_scalars(text: &str) -> bool {
    #[derive(PartialEq)]
    enum Quote {
        None,
        Single,
        Double,
    }
    let mut quote = Quote::None;
    // The indentation of the line that opened a block scalar, while its text continues.
    let mut block: Option<usize> = None;
    for line in text.split('\n') {
        let indent = line.len() - line.trim_start_matches(' ').len();
        if let Some(parent) = block {
            if line.trim().is_empty() || indent > parent {
                if line[..indent].contains('\t') || line[indent..].starts_with('\t') {
                    return true;
                }
                continue;
            }
            block = None;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        let mut prev_token: Option<char> = None; // last non-space character outside quotes
        while i < chars.len() {
            let c = chars[i];
            match quote {
                Quote::Single => {
                    if c == '\'' {
                        if chars.get(i + 1) == Some(&'\'') {
                            i += 1;
                        } else {
                            quote = Quote::None;
                            prev_token = Some('\'');
                        }
                    }
                }
                Quote::Double => {
                    if c == '\\' {
                        i += 1;
                    } else if c == '"' {
                        quote = Quote::None;
                        prev_token = Some('"');
                    }
                }
                Quote::None => {
                    if c == '\t' {
                        return true;
                    }
                    if c == '#' && (i == 0 || chars[i - 1] == ' ') {
                        break;
                    }
                    if (c == '\'' || c == '"')
                        && matches!(prev_token, None | Some(':' | '-' | '[' | '{' | ',' | '?'))
                    {
                        quote = if c == '\'' { Quote::Single } else { Quote::Double };
                    } else if c != ' ' {
                        prev_token = Some(c);
                    }
                }
            }
            i += 1;
        }
        if quote == Quote::None {
            let content = line.split(" #").next().unwrap_or("").trim_end();
            let last = content.rsplit([' ', ':']).next().unwrap_or("");
            let opener = last.starts_with('|') || last.starts_with('>');
            if opener
                && last[1..].chars().all(|c| matches!(c, '+' | '-' | '1'..='9'))
                && content.len() > last.len()
            {
                block = Some(indent);
            }
        }
    }
    false
}

/// `PurePath.suffix` of a file name.
fn suffix(name: &str) -> &str {
    let trimmed = name.trim_start_matches('.');
    match trimmed.rfind('.') {
        Some(i) if i + 1 < trimmed.len() => &trimmed[i..],
        _ => "",
    }
}

fn repr_strs<'a>(items: impl Iterator<Item = &'a str>) -> String {
    format!("[{}]", items.map(pystr::repr).collect::<Vec<_>>().join(", "))
}

fn str_list(
    value: Option<&PyVal>,
    key: &str,
    issues: &mut Vec<LintIssue>,
    err: &mut impl FnMut(&mut Vec<LintIssue>, String),
) -> Vec<String> {
    let items: Vec<String> = match value {
        None => Vec::new(),
        Some(PyVal::List(items)) if items.iter().all(|v| matches!(v, PyVal::Str(_))) => {
            items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
        }
        Some(_) => {
            err(issues, format!("{key} must be a list of strings"));
            return Vec::new();
        }
    };
    let unique: HashSet<&String> = items.iter().collect();
    if unique.len() != items.len() {
        err(issues, format!("{key} has duplicates"));
    }
    items
}

/// A JSON reference table maps clue values to ISO alpha-2 country sets (ADR-0029).
fn lint_table(path: &Path, clue_types: &[String]) -> Result<Vec<String>, LoadError> {
    let text = read_text(path)?;
    let doc = match pyval::json_loads(&text) {
        Ok(doc) => doc,
        Err(e) => return Ok(vec![format!("not JSON: {e}")]),
    };
    if !matches!(doc, PyVal::Dict(_)) {
        return Ok(vec!["not a JSON object".to_owned()]);
    }
    let mut out = Vec::new();
    let clue = doc.get("clue").cloned().unwrap_or(PyVal::None);
    if clue.unhashable() {
        return Err(raise("TypeError", format!("unhashable type: {}", type_name(&clue))));
    }
    match clue.as_str() {
        Some(c) if CLUE_TYPES.contains(&c) => {
            if !clue_types.iter().any(|t| t == c) {
                out.push(format!("clue {} is not in the skill's clue_types", clue.repr()));
            }
        }
        _ => out.push(format!("clue {} is not a clue type", clue.repr())),
    }
    let checked = doc.get("checked").cloned().unwrap_or(PyVal::None);
    if !pyval::is_iso_date(&checked.str()) {
        out.push(format!("checked {} is not an ISO date", checked.repr()));
    }
    if !doc.get("sources").is_some_and(PyVal::truthy) {
        out.push("no sources".to_owned());
    }
    let values = match doc.get("values") {
        Some(PyVal::List(values)) if !values.is_empty() => values,
        _ => {
            out.push("no values".to_owned());
            return Ok(out);
        }
    };
    let mut seen: HashSet<String> = HashSet::new();
    for entry in values {
        let value = match entry.get("value") {
            Some(PyVal::Str(v)) if matches!(entry, PyVal::Dict(_)) => v.clone(),
            _ => {
                out.push("an entry has no text `value`".to_owned());
                continue;
            }
        };
        if seen.contains(&value) {
            out.push(format!("{value}: listed twice"));
        }
        seen.insert(value.clone());
        let sets: Vec<&str> =
            ["country_in", "country_not_in"].into_iter().filter(|k| entry.get(k).is_some()).collect();
        if sets.len() != 1 {
            out.push(format!("{value}: needs exactly one of country_in, country_not_in"));
            continue;
        }
        let countries = match entry.get(sets[0]) {
            Some(PyVal::List(cs)) if !cs.is_empty() => cs,
            _ => {
                out.push(format!("{value}: empty country set"));
                continue;
            }
        };
        let mut bad: BTreeSet<String> = BTreeSet::new();
        for c in countries {
            if c.unhashable() {
                return Err(raise("TypeError", format!("unhashable type: {}", type_name(c))));
            }
            if !c.as_str().is_some_and(is_iso_alpha2) {
                bad.insert(c.str());
            }
        }
        if !bad.is_empty() {
            out.push(format!(
                "{value}: not ISO 3166-1 alpha-2: {}",
                bad.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        let mut nan = 0;
        let unique: HashSet<String> = countries.iter().map(|c| c.set_key(&mut nan)).collect();
        if unique.len() != countries.len() {
            out.push(format!("{value}: duplicate country"));
        }
    }
    Ok(out)
}

fn type_name(v: &PyVal) -> &'static str {
    match v {
        PyVal::List(_) => "'list'",
        PyVal::Dict(_) => "'dict'",
        _ => "'object'",
    }
}

// --- version lock -----------------------------------------------------------------------------------

/// One lock entry: version and content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locked {
    pub version: String,
    pub sha256: String,
}

/// The lock at `path` (empty when there is none), read as Python reads it: `str()` of each value.
pub fn read_lock(path: &Path) -> Result<Vec<(String, Locked)>, LoadError> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = read_text(path)?;
    let doc = pyval::json_loads(&text).map_err(|e| raise("JSONDecodeError", e))?;
    let PyVal::Dict(items) = doc else {
        return Err(raise("AttributeError", "the lock is not a JSON object"));
    };
    let mut out = Vec::new();
    for (k, v) in items {
        let field = |name: &str| -> Result<String, LoadError> {
            match &v {
                PyVal::Dict(_) => {
                    v.get(name).map(PyVal::str).ok_or_else(|| raise("KeyError", pystr::repr(name)))
                }
                PyVal::List(_) => Err(raise("TypeError", "list indices must be integers or slices, not str")),
                PyVal::Str(_) => Err(raise("TypeError", "string indices must be integers, not 'str'")),
                _ => Err(raise("TypeError", "object is not subscriptable")),
            }
        };
        let locked = Locked { version: field("version")?, sha256: field("sha256")? };
        out.push((k.str(), locked));
    }
    Ok(out)
}

/// `json.dumps(doc, indent=2, sort_keys=True) + "\n"` of the skills from `source`.
pub fn render_lock(registry: &SkillRegistry, source: Source) -> String {
    let entries: Vec<&Skill> = registry.catalogue().into_iter().filter(|s| s.source == source).collect();
    if entries.is_empty() {
        return "{}\n".to_owned();
    }
    let mut out = String::from("{\n");
    for (i, s) in entries.iter().enumerate() {
        out.push_str(&format!(
            "  {}: {{\n    \"sha256\": {},\n    \"version\": {}\n  }}{}\n",
            json_str(&s.id),
            json_str(&s.digest),
            json_str(&s.version),
            if i + 1 < entries.len() { "," } else { "" }
        ));
    }
    out.push_str("}\n");
    out
}

/// A JSON string as `json.dumps` writes it (ASCII only).
fn json_str(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// `tuple(int(p) for p in v.split("."))`; `ValueError` where a part isn't an integer.
fn semver_tuple(v: &str) -> Result<Vec<i128>, LoadError> {
    v.split('.')
        .map(|p| {
            pyval::py_int(p).ok_or_else(|| {
                raise("ValueError", format!("invalid literal for int() with base 10: {}", pystr::repr(p)))
            })
        })
        .collect()
}

/// A skill from `source` whose content changed must have a higher version, and that directory's
/// lock must say so.
pub fn check_lock(
    registry: &SkillRegistry,
    locked: &[(String, Locked)],
    source: Source,
) -> Result<Vec<LintIssue>, LoadError> {
    let lookup = |id: &str| locked.iter().rev().find(|(k, _)| k == id).map(|(_, v)| v);
    let mut out = Vec::new();
    let pinned: Vec<&Skill> = registry.catalogue().into_iter().filter(|s| s.source == source).collect();
    let issue =
        |skill: &str, message: String, level: Level| LintIssue { skill: skill.to_owned(), message, level };
    for skill in &pinned {
        match lookup(&skill.id) {
            None => out.push(issue(
                &skill.id,
                "not in skills.lock.json; run `heimdall geoint skills lint --update-lock`".to_owned(),
                Level::Error,
            )),
            Some(entry) if entry.sha256 != skill.digest && entry.version == skill.version => {
                out.push(issue(
                    &skill.id,
                    format!("changed without a version bump (still {})", skill.version),
                    Level::Error,
                ));
            }
            Some(entry) => {
                if semver_tuple(&skill.version)? < semver_tuple(&entry.version)? {
                    out.push(issue(
                        &skill.id,
                        format!("version went down from {} to {}", entry.version, skill.version),
                        Level::Error,
                    ));
                } else if entry.version != skill.version || entry.sha256 != skill.digest {
                    out.push(issue(
                        &skill.id,
                        format!(
                            "bumped to {}; run `heimdall geoint skills lint --update-lock`",
                            skill.version
                        ),
                        Level::Error,
                    ));
                }
            }
        }
    }
    let pinned_ids: HashSet<&str> = pinned.iter().map(|s| s.id.as_str()).collect();
    let stale: BTreeSet<&str> =
        locked.iter().map(|(k, _)| k.as_str()).filter(|k| !pinned_ids.contains(k)).collect();
    for skill_id in stale {
        out.push(issue(
            skill_id,
            "in skills.lock.json but not loaded; update the lock".to_owned(),
            Level::Warning,
        ));
    }
    Ok(out)
}

// --- the process-wide registry ------------------------------------------------------------------------

/// The skill pack at `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR` (plus any skills bundled next to the
/// binary in `builtin`), loaded without the lock check (that is the lint's and CI's job). Problems
/// are logged.
pub fn load_for_settings(builtin: &Path, extra: Option<&Path>) -> Result<SkillRegistry, LoadError> {
    let registry = load(builtin, extra, false)?;
    for issue in &registry.issues {
        if issue.level == Level::Error {
            tracing::warn!(component = "geoint.skills", skill = %issue.skill, level = issue.level.as_str(), problem = %issue.message, "skill_lint");
        } else {
            tracing::info!(component = "geoint.skills", skill = %issue.skill, level = issue.level.as_str(), problem = %issue.message, "skill_lint");
        }
    }
    tracing::info!(component = "geoint.skills", count = registry.skills.len(), "skills_loaded");
    Ok(registry)
}
