//! Versioned prompt files (ADR-0010): `<name>.v<N>.md`, ported from `heimdall/ai/prompts/__init__.py`.
//!
//! A file has a system part and a user part, each opened by a marker line (`=== system ===`,
//! `=== user ===`). `{{variable}}` placeholders are filled in one pass, so text inside a value is
//! never expanded again. A prompt changes by adding a new version file, never by editing an old one:
//! stored AI outputs name the version that produced them (AI-002).
//!
//! The shipped prompts are compiled in ([`Prompts::shipped`]). Those the Python backend also has are
//! copies of its files, checked equal while it exists; later ones (`ask_*`, `geolocate_*`,
//! `investigate_session`, `quote_outside`, `planted_probe`) exist only here. [`Prompts::dir`] reads another directory, as the Python functions'
//! `directory` argument does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use heimdall_core::sound::Sound;
use heimdall_imaging::ImagePart;
use regex::Regex;

use crate::pystr::{py_repr, py_strip};
use crate::types::AiError;

/// The prompt files that ship with Heimdall, by file name.
pub const SHIPPED: [(&str, &str); 27] = [
    ("ask_case.v1.md", include_str!("../prompts/ask_case.v1.md")),
    ("ask_evidence.v1.md", include_str!("../prompts/ask_evidence.v1.md")),
    ("case_summary.v1.md", include_str!("../prompts/case_summary.v1.md")),
    ("extract_entities.v1.md", include_str!("../prompts/extract_entities.v1.md")),
    ("geolocate_challenge.v1.md", include_str!("../prompts/geolocate_challenge.v1.md")),
    ("geolocate_challenge.v2.md", include_str!("../prompts/geolocate_challenge.v2.md")),
    ("geolocate_judge.v1.md", include_str!("../prompts/geolocate_judge.v1.md")),
    ("geolocate_round.v1.md", include_str!("../prompts/geolocate_round.v1.md")),
    ("geolocate_round.v2.md", include_str!("../prompts/geolocate_round.v2.md")),
    ("geolocate_round.v3.md", include_str!("../prompts/geolocate_round.v3.md")),
    ("geolocate_round.v4.md", include_str!("../prompts/geolocate_round.v4.md")),
    ("geolocate_round.v5.md", include_str!("../prompts/geolocate_round.v5.md")),
    ("geolocate_round.v6.md", include_str!("../prompts/geolocate_round.v6.md")),
    ("geolocate_session.v1.md", include_str!("../prompts/geolocate_session.v1.md")),
    ("geolocate_session.v2.md", include_str!("../prompts/geolocate_session.v2.md")),
    ("geolocate_triage.v1.md", include_str!("../prompts/geolocate_triage.v1.md")),
    ("geolocate_triage.v2.md", include_str!("../prompts/geolocate_triage.v2.md")),
    ("geolocate_triage.v3.md", include_str!("../prompts/geolocate_triage.v3.md")),
    ("investigate_session.v1.md", include_str!("../prompts/investigate_session.v1.md")),
    ("map_columns.v1.md", include_str!("../prompts/map_columns.v1.md")),
    ("ping.v1.md", include_str!("../prompts/ping.v1.md")),
    ("planted_probe.v1.md", include_str!("../prompts/planted_probe.v1.md")),
    ("planted_probe.v2.md", include_str!("../prompts/planted_probe.v2.md")),
    ("quote_outside.v1.md", include_str!("../prompts/quote_outside.v1.md")),
    ("report_narrative.v1.md", include_str!("../prompts/report_narrative.v1.md")),
    ("scene_change.v1.md", include_str!("../prompts/scene_change.v1.md")),
    ("suggest_pivots.v1.md", include_str!("../prompts/suggest_pivots.v1.md")),
];

static FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([a-z0-9_]+)\.v([1-9][0-9]*)\.md$").expect("constant pattern"));
static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^=== (system|user) ===[ \t]*$").expect("constant pattern"));
/// `\s` in a Python `str` pattern is `str.isspace()`, wider than Rust's `\s`.
const PY_SPACE_CLASS: &str = r"[\t\n\x0b\x0c\r\x1c-\x1f \x{85}\x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}]";
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"\{{\{{{PY_SPACE_CLASS}*([a-z_][a-z0-9_]*){PY_SPACE_CLASS}*\}}\}}"))
        .expect("constant pattern")
});

/// A prompt that can't be loaded or rendered. The message names the prompt.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromptError {
    #[error("{0}")]
    Invalid(String),
    /// The file isn't UTF-8 (Python raises `UnicodeDecodeError`).
    #[error("{0}: the prompt file is not UTF-8")]
    NotUtf8(String),
    #[error("{0}: the prompt file can't be read")]
    Io(String),
}

/// One version of a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub name: String,
    pub version: u64,
    pub system: String,
    pub user: String,
}

impl Prompt {
    /// `name.vN`, as stored with every output.
    pub fn id(&self) -> String {
        format!("{}.v{}", self.name, self.version)
    }

    /// The placeholders of both parts.
    pub fn variables(&self) -> BTreeSet<String> {
        let text = format!("{}\n{}", self.system, self.user);
        PLACEHOLDER.captures_iter(&text).map(|c| c[1].to_owned()).collect()
    }
}

/// A prompt ready to send: the text, and the pictures (AI-008) and recordings (AI-018) sent before the
/// user text, each re-encoded without metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPrompt {
    pub id: String,
    pub system: String,
    pub user: String,
    pub images: Vec<ImagePart>,
    pub sounds: Vec<Sound>,
}

impl RenderedPrompt {
    pub fn new(id: impl Into<String>, system: impl Into<String>, user: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            system: system.into(),
            user: user.into(),
            images: Vec::new(),
            sounds: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_images(mut self, images: Vec<ImagePart>) -> Self {
        self.images = images;
        self
    }

    #[must_use]
    pub fn with_sounds(mut self, sounds: Vec<Sound>) -> Self {
        self.sounds = sounds;
        self
    }

    /// Refuses recordings for a model that can't hear.
    pub(crate) fn assert_silent(&self, model: &str) -> Result<(), AiError> {
        if self.sounds.is_empty() {
            return Ok(());
        }
        Err(AiError::not_configured(format!("{}: the case's model ({model}) can't take sound", self.id)))
    }
}

/// Where prompt files come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompts {
    /// The files compiled into this crate.
    Shipped,
    /// A directory of `<name>.v<N>.md` files.
    Dir(PathBuf),
}

impl Prompts {
    pub fn shipped() -> Self {
        Self::Shipped
    }

    pub fn dir(path: impl Into<PathBuf>) -> Self {
        Self::Dir(path.into())
    }

    fn file_names(&self) -> Vec<String> {
        match self {
            Self::Shipped => SHIPPED.iter().map(|(name, _)| (*name).to_owned()).collect(),
            Self::Dir(dir) => std::fs::read_dir(dir)
                .map(|entries| {
                    entries.filter_map(Result::ok).filter_map(|e| e.file_name().into_string().ok()).collect()
                })
                .unwrap_or_default(),
        }
    }

    fn read(&self, file: &str, id: &str) -> Result<String, PromptError> {
        let text = match self {
            Self::Shipped => SHIPPED
                .iter()
                .find(|(name, _)| *name == file)
                .map(|(_, text)| (*text).to_owned())
                .ok_or_else(|| PromptError::Io(id.to_owned()))?,
            Self::Dir(dir) => {
                let bytes =
                    std::fs::read(Path::new(dir).join(file)).map_err(|_| PromptError::Io(id.to_owned()))?;
                String::from_utf8(bytes).map_err(|_| PromptError::NotUtf8(id.to_owned()))?
            }
        };
        // `read_text` reads with universal newlines: `\r\n` and a lone `\r` become `\n`.
        Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
    }

    /// The versions of prompt `name`, ascending.
    pub fn versions(&self, name: &str) -> Vec<u64> {
        let mut found: Vec<u64> = self
            .file_names()
            .iter()
            .filter_map(|file| {
                let c = FILE.captures(file)?;
                // A version too large for u64 is left out (Python's int has no limit).
                (&c[1] == name).then(|| c[2].parse().ok()).flatten()
            })
            .collect();
        found.sort_unstable();
        found
    }

    /// One prompt version; the latest when `version` is `None`.
    pub fn load(&self, name: &str, version: Option<u64>) -> Result<Prompt, PromptError> {
        let available = self.versions(name);
        let Some(&latest) = available.last() else {
            return Err(PromptError::Invalid(format!("no prompt named {}", py_repr(name))));
        };
        let chosen = version.unwrap_or(latest);
        if !available.contains(&chosen) {
            return Err(PromptError::Invalid(format!("prompt {} has no version {chosen}", py_repr(name))));
        }
        let id = format!("{name}.v{chosen}");
        let text = self.read(&format!("{id}.md"), &id)?;
        let sections = split_sections(&text, &id)?;
        let user = sections.get("user").cloned().unwrap_or_default();
        if user.is_empty() {
            return Err(PromptError::Invalid(format!("{id}: needs a non-empty '=== user ===' section")));
        }
        Ok(Prompt {
            name: name.to_owned(),
            version: chosen,
            system: sections.get("system").cloned().unwrap_or_default(),
            user,
        })
    }
}

/// `_MARKER.split(text)`: the text before the first marker is dropped, each marker opens a section.
fn split_sections(text: &str, id: &str) -> Result<BTreeMap<String, String>, PromptError> {
    let mut sections = BTreeMap::new();
    let markers: Vec<(String, usize, usize)> = MARKER
        .captures_iter(text)
        .filter_map(|c| Some((c[1].to_owned(), c.get(0)?.start(), c.get(0)?.end())))
        .collect();
    for (i, (label, _, end)) in markers.iter().enumerate() {
        let body_end = markers.get(i + 1).map_or(text.len(), |m| m.1);
        if sections.contains_key(label) {
            return Err(PromptError::Invalid(format!("{id}: two '{label}' sections")));
        }
        sections.insert(label.clone(), py_strip(&text[*end..body_end]).to_owned());
    }
    Ok(sections)
}

/// Fill every placeholder. Missing or unexpected values are errors, so a typo can't slip through.
pub fn render(prompt: &Prompt, values: &BTreeMap<String, String>) -> Result<RenderedPrompt, PromptError> {
    let variables = prompt.variables();
    let missing: Vec<&str> =
        variables.iter().filter(|v| !values.contains_key(*v)).map(String::as_str).collect();
    let extra: Vec<&str> = values.keys().filter(|k| !variables.contains(*k)).map(String::as_str).collect();
    let id = prompt.id();
    if !missing.is_empty() || !extra.is_empty() {
        let mut parts = Vec::new();
        if !missing.is_empty() {
            parts.push(format!("missing {}", missing.join(", ")));
        }
        if !extra.is_empty() {
            parts.push(format!("unexpected {}", extra.join(", ")));
        }
        return Err(PromptError::Invalid(format!("{id}: {}", parts.join("; "))));
    }
    let fill = |text: &str| -> String {
        PLACEHOLDER
            .replace_all(text, |c: &regex::Captures<'_>| values.get(&c[1]).cloned().unwrap_or_default())
            .into_owned()
    };
    Ok(RenderedPrompt::new(id, fill(&prompt.system), fill(&prompt.user)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_patterns_compile() {
        assert!(FILE.is_match("a.v1.md"));
        assert!(MARKER.is_match("=== user ==="));
        assert!(PLACEHOLDER.is_match("{{\u{3000}x\x1c}}"));
    }

    #[test]
    fn the_shipped_prompts_load() {
        let shipped = Prompts::shipped();
        for (file, _) in SHIPPED {
            let (name, version) = file.trim_end_matches(".md").rsplit_once(".v").unwrap_or_default();
            let prompt = shipped.load(name, version.parse().ok());
            assert!(prompt.is_ok_and(|p| !p.user.is_empty()), "{file}");
        }
    }
}
