//! The volumes of the coding container and of the subscriptions: the only things a container leaves
//! behind. Docker keeps them in
//! its own storage. They are not folders of the computer, and no action can name one: a [`Volume`] is
//! made here, with a name of the helper's.

use std::time::Duration;

use heimdall_helper_protocol::ask::Provider;
use heimdall_helper_protocol::{Failure, FailureCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::docker::Docker;
use crate::images::{ALL, PREFIX};

/// On each volume, with a value that tells helpers apart. Not the label of containers and networks,
/// which are removed when a helper starts.
const LABEL: &str = "io.heimdall.helper.volume";
/// Which session a volume belongs to.
const SESSION: &str = "io.heimdall.helper.session";
/// Docker goes over every file of every volume to tell their sizes.
const MEASURING: Duration = Duration::from_secs(5 * 60);
/// Removing one with a build in it takes a while.
const REMOVING: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume(String);

impl Volume {
    /// What `docker create` needs to put it at `at`. `type=volume` never takes a folder.
    pub fn mount(&self, at: &str) -> String {
        format!("--mount=type=volume,src={},dst={at}", self.0)
    }
}

/// The volumes of one helper.
#[derive(Debug)]
pub struct Volumes {
    docker: Docker,
    owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub session: String,
    /// As Docker writes it, RFC 3339.
    pub created_at: String,
}

/// What is on disk, in bytes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sizes {
    volumes: Vec<(String, u64)>,
    pub images: u64,
    pub old_images: u64,
}

impl Sizes {
    pub fn of(&self, volume: &Volume) -> Option<u64> {
        self.volumes.iter().find(|(name, _)| *name == volume.0).map(|(_, bytes)| *bytes)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Inspected {
    created_at: String,
    labels: Option<std::collections::HashMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedVolume {
    name: String,
    size: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedImage {
    repository: String,
    tag: String,
    size: String,
}

fn read<T: DeserializeOwned>(text: &str) -> Result<T, Failure> {
    serde_json::from_str(text).map_err(|e| {
        Failure::new(FailureCode::ContainerFailed, format!("Docker's answer can't be read: {e}"))
    })
}

/// Whether `id` is a session's: the helper makes them of eight hexadecimal digits.
fn is_session(id: &str) -> bool {
    id.len() == 8 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `1.5GB` as Docker writes it, in bytes.
fn bytes(size: &str) -> u64 {
    let digits = size.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(size.len());
    let unit = match &size[digits..] {
        "kB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => 1.0,
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    size[..digits].parse::<f64>().map_or(0, |n| (n * unit).round() as u64)
}

impl Volumes {
    pub fn new(docker: Docker, owner: &str) -> Self {
        Self { docker, owner: owner.to_owned() }
    }

    /// Where Claude Code keeps its sign-in and its settings.
    pub fn sign_in(&self) -> Volume {
        Volume(format!("heimdall-helper-{}-sign-in", self.owner))
    }

    /// Where a subscription's program keeps its sign-in. Never the coding container's.
    pub fn of_plan(&self, provider: Provider) -> Volume {
        Volume(format!("heimdall-helper-{}-plan-{}", self.owner, provider.as_str()))
    }

    /// Where a session keeps its source, its changes and what it built.
    pub fn of_session(&self, id: &str) -> Volume {
        Volume(format!("heimdall-helper-{}-code-{id}", self.owner))
    }

    /// A new session and its volume.
    pub async fn add_session(&self) -> Result<(String, Volume), Failure> {
        let id = hex::encode(rand::random::<[u8; 4]>());
        let volume = self.of_session(&id);
        self.make(&volume, &["--label", &format!("{SESSION}={id}")]).await?;
        Ok((id, volume))
    }

    /// The volume of a session that is there.
    pub async fn session(&self, id: &str) -> Result<Volume, Failure> {
        if is_session(id) && self.sessions().await?.iter().any(|kept| kept.session == id) {
            return Ok(self.of_session(id));
        }
        Err(Failure::new(FailureCode::BadInput, "there is no such coding session on this computer"))
    }

    /// Makes `volume` unless it is there.
    pub async fn make(&self, volume: &Volume, labels: &[&str]) -> Result<(), Failure> {
        let owner = format!("{LABEL}={}", self.owner);
        let args = [&["volume", "create", "--label", &owner], labels, &[&volume.0]].concat();
        self.docker.text(&args).await.map(|_| ())
    }

    /// Removes `volume`. One that isn't there is as good as removed.
    pub async fn remove(&self, volume: &Volume) -> Result<(), Failure> {
        self.docker.text_within(&["volume", "rm", "--force", &volume.0], REMOVING).await.map(|_| ())
    }

    /// The sessions on this computer, the newest first.
    pub async fn sessions(&self) -> Result<Vec<Kept>, Failure> {
        let label = format!("label={LABEL}={}", self.owner);
        let names = self
            .docker
            .text(&["volume", "ls", "--quiet", "--filter", &label, "--filter", &format!("label={SESSION}")])
            .await?;
        let names: Vec<&str> = names.split_whitespace().collect();
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let found: Vec<Inspected> =
            read(&self.docker.text(&[&["volume", "inspect"], &names[..]].concat()).await?)?;
        let mut sessions: Vec<Kept> = found
            .into_iter()
            .filter_map(|v| {
                let session = v.labels?.remove(SESSION).filter(|id| is_session(id))?;
                Some(Kept { session, created_at: v.created_at })
            })
            .collect();
        sessions.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(sessions)
    }

    /// How much is on disk. Docker measures it, so nothing inside a container can make it look like less.
    pub async fn sizes(&self) -> Result<Sizes, Failure> {
        let df = |what: &'static str| async move {
            let format = format!("{{{{json .{what}}}}}");
            self.docker.text_within(&["system", "df", "--verbose", "--format", &format], MEASURING).await
        };
        let volumes: Vec<ListedVolume> = read(&df("Volumes").await?)?;
        let images: Vec<ListedImage> = read(&df("Images").await?)?;
        let mut sizes = Sizes {
            volumes: volumes.into_iter().map(|v| (v.name, bytes(&v.size))).collect(),
            ..Sizes::default()
        };
        for image in images.iter().filter(|i| i.repository.starts_with(PREFIX)) {
            let size = bytes(&image.size);
            if is_current(image) { sizes.images += size } else { sizes.old_images += size }
        }
        Ok(sizes)
    }

    /// Removes the images earlier versions of the helper built. One that is in use stays.
    pub async fn remove_old_images(&self) -> Result<(), Failure> {
        let found = self.docker.text(&["image", "ls", "--format", "{{json .}}"]).await?;
        for line in found.lines() {
            let image: ListedImage = read(line)?;
            if image.repository.starts_with(PREFIX) && !is_current(&image) {
                let name = format!("{}:{}", image.repository, image.tag);
                self.docker.text_within(&["image", "rm", &name], REMOVING).await?;
            }
        }
        Ok(())
    }
}

fn is_current(image: &ListedImage) -> bool {
    let name = format!("{}:{}", image.repository, image.tag);
    ALL.iter().any(|current| current.tag() == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_sizes_are_read() {
        for (text, expected) in [
            ("0B", 0),
            ("537B", 537),
            ("5.034kB", 5034),
            ("337.8MB", 337_800_000),
            ("10.51GB", 10_510_000_000),
            ("1.2TB", 1_200_000_000_000),
            ("N/A", 0),
            ("", 0),
        ] {
            assert_eq!(bytes(text), expected, "{text}");
        }
    }

    #[test]
    fn a_session_is_never_a_path_or_an_option() {
        assert!(is_session("0a1b2c3d"));
        for id in ["", "0a1b2c3", "0a1b2c3d4", "../../etc", "0A1B2C3D", "a,dst=/x", "0a1b2c3\n"] {
            assert!(!is_session(id), "{id:?}");
        }
    }
}
