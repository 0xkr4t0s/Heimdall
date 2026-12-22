//! The helper's own settings, `config.toml` in its folder. Heimdall can't read or change them, so
//! what they rule out stays ruled out whatever Heimdall asks for. Without the file the defaults hold.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use heimdall_helper_protocol::action::{ALL, Limits};
use serde::Deserialize;
use tokio_tungstenite::tungstenite::http::Uri;

pub const FILE: &str = "config.toml";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Where Heimdall is: on this computer, always.
    pub url: String,
    /// The actions Heimdall may ask for. All of them when it isn't set.
    pub actions: Option<Vec<String>>,
    /// The `docker` program, when it isn't in one of the usual places.
    pub docker: Option<PathBuf>,
    pub limits: LimitSettings,
    pub code: CodeSettings,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitSettings {
    pub memory_mb: u32,
    pub cpus: f64,
    pub processes: u32,
    pub scratch_mb: u32,
    pub timeout_s: u32,
    pub at_once: u32,
}

/// The coding container (AI-016).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CodeSettings {
    /// Where the source is copied from: a public repository, over HTTPS.
    pub repository: String,
    pub branch: String,
    pub memory_mb: u32,
    pub cpus: f64,
    pub processes: u32,
    /// What one session may have on disk before it is stopped.
    pub disk_gb: u32,
    /// How long a session may run at a time.
    pub hours: u32,
    /// The `git` and `gh` programs a change is sent with, when they aren't in one of the usual places.
    pub git: Option<PathBuf>,
    pub gh: Option<PathBuf>,
}

impl Default for CodeSettings {
    fn default() -> Self {
        Self {
            repository: "https://github.com/0xkr4t0s/Heimdall".to_owned(),
            branch: "main".to_owned(),
            memory_mb: 8192,
            cpus: 4.0,
            processes: 2048,
            disk_gb: 60,
            hours: 12,
            git: None,
            gh: None,
        }
    }
}

impl CodeSettings {
    /// `host:port` of the repository, or why the source can't be copied from there.
    pub fn repository_host(&self) -> Result<String> {
        let uri: Uri = self.repository.parse().context("code.repository isn't an address")?;
        let authority = uri.authority().filter(|_| uri.scheme_str() == Some("https"));
        let authority = authority.context("code.repository must start with https://")?;
        ensure!(!authority.as_str().contains('@'), "code.repository can't hold a name or password");
        ensure!(uri.path().len() > 1 && uri.query().is_none(), "code.repository must name a repository");
        Ok(format!("{}:{}", authority.host(), authority.port_u16().unwrap_or(443)))
    }

    fn check(&self) -> Result<()> {
        self.repository_host()?;
        ensure!(
            !self.branch.is_empty() && !self.branch.starts_with('-'),
            "code.branch must be the name of a branch"
        );
        ensure!(self.memory_mb >= 2048, "the coding container needs 2048 MB of memory");
        ensure!(self.cpus >= 0.01 && self.cpus.is_finite(), "code.cpus must be at least 0.01");
        ensure!(self.processes >= 128, "the coding container needs 128 processes");
        ensure!(self.disk_gb >= 1 && self.hours >= 1, "code.disk_gb and code.hours must be at least 1");
        Ok(())
    }
}

impl From<&CodeSettings> for Limits {
    fn from(c: &CodeSettings) -> Self {
        Self {
            memory_mb: c.memory_mb,
            cpus: c.cpus,
            processes: c.processes,
            // Only what doesn't follow TMPDIR to the session's volume.
            scratch_mb: 512,
            timeout_s: c.hours.saturating_mul(3600),
            at_once: 1,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            url: "http://127.0.0.1:8080".to_owned(),
            actions: None,
            docker: None,
            limits: LimitSettings::default(),
            code: CodeSettings::default(),
        }
    }
}

impl Default for LimitSettings {
    fn default() -> Self {
        Self { memory_mb: 2048, cpus: 2.0, processes: 256, scratch_mb: 512, timeout_s: 900, at_once: 2 }
    }
}

impl Settings {
    /// The settings in `folder`.
    pub fn load(folder: &Path) -> Result<Self> {
        let path = folder.join(FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("can't read {}", path.display())),
        };
        Self::parse(&text).with_context(|| format!("{} isn't right", path.display()))
    }

    fn parse(text: &str) -> Result<Self> {
        let settings: Self = toml::from_str(text)?;
        settings.link_url()?;
        for name in settings.actions.iter().flatten() {
            ensure!(ALL.contains(&name.as_str()), "there is no action \"{name}\"; the actions are {ALL:?}");
        }
        let l = &settings.limits;
        // Docker reads a 0 as "no limit".
        ensure!(
            l.memory_mb >= 16 && l.scratch_mb >= 1,
            "a container needs 16 MB of memory and 1 MB of scratch"
        );
        ensure!(l.cpus >= 0.01 && l.cpus.is_finite(), "cpus must be at least 0.01");
        ensure!(l.processes >= 8, "a container needs 8 processes");
        ensure!(l.timeout_s >= 1 && l.at_once >= 1, "timeout_s and at_once must be at least 1");
        settings.code.check()?;
        Ok(settings)
    }

    /// The address of Heimdall's WebSocket. Only an address of this computer passes: the helper is for
    /// the Heimdall next to it, and never opens a connection to anything else.
    pub fn link_url(&self) -> Result<String> {
        let uri: Uri = self.url.parse().context("url isn't an address")?;
        let (Some("http"), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
            bail!("url must look like http://127.0.0.1:8080");
        };
        ensure!(matches!(uri.path(), "" | "/") && uri.query().is_none(), "url must end after the port");
        ensure!(!authority.as_str().contains('@'), "url can't hold a name or password");
        ensure!(
            matches!(authority.host(), "127.0.0.1" | "localhost" | "[::1]"),
            "url must be on this computer (127.0.0.1), not {}",
            authority.host()
        );
        Ok(format!("ws://{authority}{}", heimdall_helper_protocol::PATH))
    }

    /// The actions Heimdall may ask for.
    pub fn allowed(&self) -> Vec<&'static str> {
        let allows = |name: &str| self.actions.as_ref().is_none_or(|list| list.iter().any(|a| a == name));
        ALL.into_iter().filter(|name| allows(name)).collect()
    }
}

impl From<&LimitSettings> for Limits {
    fn from(l: &LimitSettings) -> Self {
        Self {
            memory_mb: l.memory_mb,
            cpus: l.cpus,
            processes: l.processes,
            scratch_mb: l.scratch_mb,
            timeout_s: l.timeout_s,
            at_once: l.at_once,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_file_the_defaults_hold() {
        let folder = tempfile::tempdir().unwrap();
        let settings = Settings::load(folder.path()).unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.link_url().unwrap(), "ws://127.0.0.1:8080/api/helper/link");
        assert_eq!(settings.allowed(), ALL);
    }

    #[test]
    fn a_file_changes_what_it_names() {
        let settings = Settings::parse(
            "url = \"http://localhost:9000/\"\nactions = [\"status\"]\n[limits]\nmemory_mb = 512\n",
        )
        .unwrap();
        assert_eq!(settings.link_url().unwrap(), "ws://localhost:9000/api/helper/link");
        assert_eq!(settings.allowed(), ["status"]);
        assert_eq!(settings.limits, LimitSettings { memory_mb: 512, ..Default::default() });
    }

    #[test]
    fn the_source_comes_from_one_host() {
        let code = CodeSettings::default();
        assert_eq!(code.repository_host().unwrap(), "github.com:443");
        let own = CodeSettings { repository: "https://git.example.org:8443/me/h.git".into(), ..code };
        assert_eq!(own.repository_host().unwrap(), "git.example.org:8443");
    }

    #[test]
    fn heimdall_is_on_this_computer_only() {
        for url in [
            "http://example.org:8080",
            "http://192.168.1.4:8080",
            "http://127.0.0.1.example.org",
            "http://127.0.0.1@example.org",
            "http://u:p@127.0.0.1",
            "https://127.0.0.1:8080",
            "http://127.0.0.1:8080/other",
            "127.0.0.1:8080",
            "",
        ] {
            assert!(Settings { url: url.into(), ..Default::default() }.link_url().is_err(), "{url}");
        }
    }

    #[test]
    fn a_wrong_setting_is_an_error_and_never_the_default() {
        for text in [
            "action = []",
            "actions = [\"shell\"]",
            "[limits]\nmemory_mb = 0",
            "[limits]\ncpus = 0.0",
            "[limits]\ncpus = nan",
            "[limits]\nprocesses = 0",
            "[limits]\nprocesses = -1",
            "[limits]\ntimeout_s = 0",
            "[limits]\nmemory = 5",
            "[code]\nrepository = \"/home/me/heimdall\"",
            "[code]\nrepository = \"http://github.com/a/b\"",
            "[code]\nrepository = \"https://token@github.com/a/b\"",
            "[code]\nrepository = \"https://github.com\"",
            "[code]\nbranch = \"--upload-pack=x\"",
            "[code]\nmemory_mb = 512",
            "[code]\ndisk_gb = 0",
            "[code]\nhours = 0",
        ] {
            assert!(Settings::parse(text).is_err(), "{text}");
        }
    }
}
