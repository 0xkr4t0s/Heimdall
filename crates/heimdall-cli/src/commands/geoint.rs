//! `heimdall geoint skills lint|list|show` (GEO-013, 13 §5).
//!
//! The binary bundles no skills since the pack moved to the operator's private repository
//! (ADR-0029, ADR-0032), so the built-in root is empty, as `heimdall-worker` has it; the pack is
//! `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR` (or `--extra` for the lint).

use std::path::{Path, PathBuf};

use heimdall_core::config::Settings;
use heimdall_geoint::registry::{self, LOCK_NAME, Level, SkillError, SkillRegistry, Source};

use crate::pyout::ljust;
use crate::{CliError, Console};

/// No skills ship with the binary. The built-in root is a path no file can have (a NUL byte), so
/// neither its packages nor a `skills.lock.json` beside it can be found; an empty path would make
/// the lock check read `skills.lock.json` in the current directory.
const NO_BUILTIN_SKILLS: &str = "\0";

/// `heimdall geoint skills lint [--extra DIR] [--update-lock]`: exit 1 on errors.
pub fn skills_lint(
    extra: Option<PathBuf>,
    update_lock: bool,
    console: &mut Console<'_>,
    settings: &Settings,
) -> Result<u8, CliError> {
    let extra_dir = extra.or_else(|| settings.geoint.extra_skills_dir.clone());
    let builtin = Path::new(NO_BUILTIN_SKILLS);
    let loaded = registry::load(builtin, extra_dir.as_deref(), !update_lock).map_err(CliError::failed)?;
    if update_lock {
        if loaded.issues.iter().any(|i| i.level == Level::Error) {
            for issue in &loaded.issues {
                console.echo(&issue.to_string())?;
            }
            console.echo("FAIL fix the errors before updating the lock")?;
            return Ok(1);
        }
        let mut roots: Vec<(&Path, Source)> = vec![(builtin, Source::Builtin)];
        if let Some(extra) = &extra_dir {
            roots.push((extra, Source::Extra));
        }
        for (root, source) in roots {
            let count = loaded.catalogue().iter().filter(|s| s.source == source).count();
            if count > 0 {
                let path = root.join(LOCK_NAME);
                std::fs::write(&path, registry::render_lock(&loaded, source))
                    .map_err(|e| CliError::failed(format!("{}: {e}", path.display())))?;
                console.echo(&format!("locked {count} skills in {}", path.display()))?;
            }
        }
    }
    for issue in &loaded.issues {
        console.echo(&issue.to_string())?;
    }
    let errors = loaded.issues.iter().filter(|i| i.level == Level::Error).count();
    console.echo(&format!("{} skills loaded, {errors} errors", loaded.skills.len()))?;
    Ok(if errors > 0 { 1 } else { 0 })
}

/// `get_registry()`: the pack without the lock check, problems logged.
fn pack(settings: &Settings) -> Result<SkillRegistry, CliError> {
    registry::load_for_settings(Path::new(NO_BUILTIN_SKILLS), settings.geoint.extra_skills_dir.as_deref())
        .map_err(CliError::failed)
}

/// `heimdall geoint skills list`.
pub fn skills_list(console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    for skill in pack(settings)?.catalogue() {
        let tags = if skill.scene_tags.is_empty() { "any".to_owned() } else { skill.scene_tags.join(",") };
        console.echo(&format!(
            "{} {} [{tags}] {}",
            ljust(&skill.reference(), 45),
            ljust(skill.source.as_str(), 8),
            skill.clue_types.join(", ")
        ))?;
    }
    Ok(0)
}

/// `heimdall geoint skills show SKILL_ID`: an unknown skill is a usage error, as Python's
/// `BadParameter`.
pub fn skills_show(skill_id: &str, console: &mut Console<'_>, settings: &Settings) -> Result<u8, CliError> {
    match pack(settings)?.render_skill(skill_id) {
        Ok(text) => console.echo(&text)?,
        Err(SkillError::Refused(message)) => return Err(CliError::usage(message)),
        Err(SkillError::Raised(e)) => return Err(CliError::failed(e)),
    }
    Ok(0)
}
