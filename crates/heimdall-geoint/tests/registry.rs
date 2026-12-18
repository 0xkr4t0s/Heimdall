//! The skills registry and lint against what `heimdall.geoint.registry` made of the same packs
//! (`tests/fixtures/registry.json`, written by `scripts/rust_parity/geoint_fixtures.py`):
//! every issue, the skills kept with their digests, the catalogue, selections, rendered skills,
//! reference reads, `resolve` and the rendered locks. `GEOINT_REGISTRY_FIXTURE=FILE` runs a
//! bigger generated set (`geoint_fixtures.py --registry-fuzz N --out FILE`).
//!
//! Three messages carry a parser's own words, which differ between the Python and Rust parsers:
//! YAML (`SKILL.md frontmatter is not YAML: …`), TOML (`skill.toml: …`) and JSON (`…: not JSON: …`).
//! Those are compared up to the colon; the issue itself must be the same.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use base64::Engine;
use heimdall_geoint::registry::{self, SkillError, Source};
use serde_json::Value;

fn write_tree(root: &Path, tree: &Value) {
    let Some(tree) = tree.as_object() else { return };
    std::fs::create_dir_all(root).unwrap();
    for (rel, content) in tree {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = match content {
            Value::String(s) => s.as_bytes().to_vec(),
            Value::Object(o) if o.contains_key("b64") => {
                base64::engine::general_purpose::STANDARD.decode(o["b64"].as_str().unwrap()).unwrap()
            }
            Value::Object(o) => {
                let text = o.get("text").and_then(Value::as_str).unwrap_or("");
                let times = usize::try_from(o["times"].as_u64().unwrap()).unwrap();
                format!("{text}{}", o["repeat"].as_str().unwrap().repeat(times)).into_bytes()
            }
            other => panic!("{other}"),
        };
        std::fs::write(path, bytes).unwrap();
    }
}

/// A message with a parser's own words cut after the issue's name.
fn comparable(message: &str) -> String {
    for marker in ["SKILL.md frontmatter is not YAML: ", "skill.toml: ", ": not JSON: "] {
        if let Some(at) = message.find(marker) {
            if marker == "skill.toml: " && at != 0 {
                continue;
            }
            return message[..at + marker.len()].to_owned();
        }
    }
    message.to_owned()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect()
}

fn check_pack(pack: &Value) -> Vec<String> {
    let name = pack["name"].as_str().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let (builtin, extra) = (tmp.path().join("builtin"), tmp.path().join("extra"));
    write_tree(&builtin, &pack["builtin"]);
    write_tree(&extra, &pack["extra"]);
    let clean = |text: &str| {
        text.replace(&builtin.display().to_string(), "{builtin}")
            .replace(&extra.display().to_string(), "{extra}")
    };
    let mut diffs = Vec::new();
    let mut diff = |what: String| diffs.push(format!("{name}: {what}"));
    let loaded = registry::load(
        &builtin,
        pack["extra"].is_object().then_some(extra.as_path()),
        pack["locks"].as_bool().unwrap(),
    );
    let reg = match (loaded, pack.get("raises")) {
        (Err(e), Some(raises)) => {
            if e.python != raises.as_str().unwrap() {
                diff(format!("raises {} where Python raises {raises}", e.python));
            }
            return diffs;
        }
        (Err(e), None) => {
            diff(format!("raises {e}"));
            return diffs;
        }
        (Ok(_), Some(raises)) => {
            diff(format!("loads where Python raises {raises}"));
            return diffs;
        }
        (Ok(reg), None) => reg,
    };
    let got: Vec<(String, String, String)> = reg
        .issues
        .iter()
        .map(|i| (i.skill.clone(), comparable(&clean(&i.message)), i.level.as_str().to_owned()))
        .collect();
    let want: Vec<(String, String, String)> = pack["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i[0].as_str().unwrap().to_owned(),
                comparable(i[1].as_str().unwrap()),
                i[2].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    if got != want {
        diff(format!("issues\n   got  {got:?}\n   want {want:?}"));
    }
    let skills = pack["skills"].as_array().unwrap();
    if skills.len() != reg.skills.len() {
        diff(format!("{} skills where Python keeps {}", reg.skills.len(), skills.len()));
        return diffs;
    }
    for (s, w) in reg.catalogue().into_iter().zip(skills) {
        let checks = [
            ("id", Value::from(s.id.clone())),
            ("version", Value::from(s.version.clone())),
            ("description", Value::from(s.description.clone())),
            ("body", Value::from(s.body.clone())),
            ("clue_types", Value::from(s.clue_types.clone())),
            ("scene_tags", Value::from(s.scene_tags.clone())),
            ("regions", Value::from(s.regions.clone())),
            ("tools", Value::from(s.tools.clone())),
            ("references", Value::from(s.references.clone())),
            ("source", Value::from(s.source.as_str())),
            ("digest", Value::from(s.digest.clone())),
            ("ref", Value::from(s.reference())),
            ("always_offered", Value::from(s.always_offered())),
            ("streetview_only", Value::from(s.streetview_only())),
        ];
        for (key, value) in checks {
            if w[key] != value {
                diff(format!("{} {key}: {value} where Python has {}", s.id, w[key]));
            }
        }
    }
    if reg.render_catalogue() != pack["catalogue"].as_str().unwrap() {
        diff("catalogue".to_owned());
    }
    for sel in pack["selects"].as_array().unwrap() {
        let tags = strings(&sel["scene_tags"]);
        let requested = strings(&sel["requested"]);
        let countries = sel["countries"].is_array().then(|| strings(&sel["countries"]));
        let t: Vec<&str> = tags.iter().map(String::as_str).collect();
        let r: Vec<&str> = requested.iter().map(String::as_str).collect();
        let c: Option<Vec<&str>> = countries.as_ref().map(|c| c.iter().map(String::as_str).collect());
        let got: Vec<Value> = reg
            .select(&t, &r, c.as_deref())
            .iter()
            .map(|x| serde_json::json!([x.skill.id, x.reason.as_str(), x.downweighted]))
            .collect();
        if Value::from(got.clone()) != sel["out"] {
            diff(format!("select {sel}: {got:?}"));
        }
    }
    for (id, text) in pack["rendered"].as_object().unwrap() {
        if reg.render_skill(id).unwrap() != text.as_str().unwrap() {
            diff(format!("render_skill {id}"));
        }
    }
    for read in pack["reads"].as_array().unwrap() {
        let got = reg.read_reference(read["skill"].as_str().unwrap(), read["name"].as_str().unwrap());
        let ok = match (&got, read.get("out"), read.get("error"), read.get("raises")) {
            (Ok(text), Some(out), _, _) => out == text,
            (Err(SkillError::Refused(m)), _, Some(error), _) => error == m,
            (Err(SkillError::Raised(e)), _, _, Some(raises)) => raises == e.python,
            _ => false,
        };
        if !ok {
            diff(format!("read_reference {read}: {got:?}"));
        }
    }
    for res in pack["resolves"].as_array().unwrap() {
        let got = reg.resolve(res["ref"].as_str().unwrap());
        let ok = match (&got, res.get("out"), res.get("error")) {
            (Ok(s), Some(out), _) => out == &Value::from(s.reference()),
            (Err(SkillError::Refused(m)), _, Some(error)) => error == m,
            _ => false,
        };
        if !ok {
            diff(format!("resolve {res}: {got:?}"));
        }
    }
    for (src, source) in [("builtin", Source::Builtin), ("extra", Source::Extra)] {
        if registry::render_lock(&reg, source) != pack["locks_rendered"][src].as_str().unwrap() {
            diff(format!("render_lock {src}: {:?}", registry::render_lock(&reg, source)));
        }
    }
    diffs
}

#[test]
fn the_registry_reads_every_pack_as_python_does() {
    let path = std::env::var("GEOINT_REGISTRY_FIXTURE")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/registry.json").to_owned());
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let packs = fixture["packs"].as_array().unwrap();
    let diffs: Vec<String> = packs.iter().flat_map(check_pack).collect();
    assert!(
        diffs.is_empty(),
        "{} differences over {} packs:\n{}",
        diffs.len(),
        packs.len(),
        diffs.join("\n")
    );
}
