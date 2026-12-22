//! The images of the helper's containers. They are built here, from files that are part of this
//! program, on base images named by their digest. None is ever pulled ready-made, and Heimdall can't
//! name one.

use sha2::{Digest, Sha256};

/// The name of the Dockerfile where an image is built.
pub const DOCKERFILE: &str = "Dockerfile";

#[derive(Debug)]
pub struct Image {
    name: &'static str,
    /// The Dockerfile and what it copies, by name.
    pub files: &'static [(&'static str, &'static str)],
}

/// The only way out of a sealed container.
pub static PROXY: Image = Image {
    name: "proxy",
    files: &[
        (DOCKERFILE, include_str!("../images/proxy.Dockerfile")),
        ("proxy.rs", include_str!("../images/proxy.rs")),
    ],
};

/// The harmless container that tries what no container may do.
pub static TEST: Image = Image {
    name: "test",
    files: &[
        (DOCKERFILE, include_str!("../images/test.Dockerfile")),
        ("test.sh", include_str!("../images/test.sh")),
    ],
};

/// The coding container: Claude Code, the toolchains and what Heimdall's tests need (AI-016).
pub static CODE: Image = Image {
    name: "code",
    files: &[
        (DOCKERFILE, include_str!("../images/code/Dockerfile")),
        ("package.json", include_str!("../images/code/package.json")),
        ("package-lock.json", include_str!("../images/code/package-lock.json")),
        ("managed-settings.json", include_str!("../images/code/managed-settings.json")),
        ("CLAUDE.md", include_str!("../images/code/CLAUDE.md")),
        ("change.sh", include_str!("../images/code/change.sh")),
        ("check.py", include_str!("../images/code/check.py")),
        ("check.sh", include_str!("../images/code/check.sh")),
        ("clone.sh", include_str!("../images/code/clone.sh")),
        ("session.sh", include_str!("../images/code/session.sh")),
        ("services.sh", include_str!("../images/code/services.sh")),
        ("terminal.py", include_str!("../images/code/terminal.py")),
    ],
};

/// The programs of the subscriptions (AI-014), each in a container of its own.
pub static ASK_CLAUDE: Image = Image {
    name: "ask-claude",
    files: &[
        (DOCKERFILE, include_str!("../images/ask/Dockerfile")),
        ("package.json", include_str!("../images/ask/claude.package.json")),
        ("package-lock.json", include_str!("../images/ask/claude.package-lock.json")),
        ("lib.mjs", include_str!("../images/ask/lib.mjs")),
        ("ask.mjs", include_str!("../images/ask/ask.mjs")),
        ("provider.mjs", include_str!("../images/ask/claude.mjs")),
    ],
};

pub static ASK_COPILOT: Image = Image {
    name: "ask-copilot",
    files: &[
        (DOCKERFILE, include_str!("../images/ask/Dockerfile")),
        ("package.json", include_str!("../images/ask/copilot.package.json")),
        ("package-lock.json", include_str!("../images/ask/copilot.package-lock.json")),
        ("lib.mjs", include_str!("../images/ask/lib.mjs")),
        ("ask.mjs", include_str!("../images/ask/ask.mjs")),
        ("provider.mjs", include_str!("../images/ask/copilot.mjs")),
    ],
};

pub static ASK_GROK: Image = Image {
    name: "ask-grok",
    files: &[
        (DOCKERFILE, include_str!("../images/ask/Dockerfile")),
        ("package.json", include_str!("../images/ask/grok.package.json")),
        ("package-lock.json", include_str!("../images/ask/grok.package-lock.json")),
        ("lib.mjs", include_str!("../images/ask/lib.mjs")),
        ("ask.mjs", include_str!("../images/ask/ask.mjs")),
        ("provider.mjs", include_str!("../images/ask/grok.mjs")),
    ],
};

/// Every image of this version.
pub static ALL: [&Image; 6] = [&PROXY, &TEST, &CODE, &ASK_CLAUDE, &ASK_COPILOT, &ASK_GROK];

/// What the names of the helper's images start with.
pub const PREFIX: &str = "heimdall-helper/";

impl Image {
    /// The image's name with a tag made from its files, so that a changed one is built again.
    pub fn tag(&self) -> String {
        let mut hasher = Sha256::new();
        for (name, content) in self.files {
            for part in [name, content] {
                hasher.update((part.len() as u64).to_be_bytes());
                hasher.update(part);
            }
        }
        format!("{PREFIX}{}:{}", self.name, &hex::encode(hasher.finalize())[..16])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_base_image_is_named_by_its_digest() {
        for image in ALL {
            let from: Vec<_> = image.files[0].1.lines().filter(|l| l.starts_with("FROM ")).collect();
            assert!(!from.is_empty());
            for line in from {
                assert!(line.contains("@sha256:") || line == "FROM scratch", "{line}");
            }
            assert!(image.files[0].1.contains("\nUSER 65534:65534\n"), "{} runs as root", image.name);
        }
    }

    /// The coding container is of no use when it can't build the source it is given.
    #[test]
    fn the_coding_image_has_the_toolchain_of_the_source() {
        let toolchain = include_str!("../../../rust-toolchain.toml");
        let channel = toolchain.lines().find_map(|l| l.strip_prefix("channel = ")).unwrap().trim_matches('"');
        let dockerfile = CODE.files[0].1;
        assert!(dockerfile.contains(&format!("\nFROM rust:{channel}-slim-bookworm@sha256:")), "{channel}");
    }

    #[test]
    fn claude_code_is_pinned_by_checksum() {
        let file = |name| CODE.files.iter().find(|(n, _)| *n == name).unwrap().1;
        let wanted: serde_json::Value = serde_json::from_str(file("package.json")).unwrap();
        let version = wanted["dependencies"]["@anthropic-ai/claude-code"].as_str().unwrap();
        assert!(version.chars().all(|c| c.is_ascii_digit() || c == '.'), "{version}");
        let lock: serde_json::Value = serde_json::from_str(file("package-lock.json")).unwrap();
        for (name, package) in lock["packages"].as_object().unwrap().iter().filter(|(n, _)| !n.is_empty()) {
            assert_eq!(package["version"], version, "{name}");
            assert!(package["integrity"].as_str().unwrap().starts_with("sha512-"), "{name}");
        }
    }

    #[test]
    fn the_programs_of_the_subscriptions_are_pinned_by_checksum() {
        for image in [&ASK_CLAUDE, &ASK_COPILOT, &ASK_GROK] {
            let file = |name| image.files.iter().find(|(n, _)| *n == name).unwrap().1;
            let wanted: serde_json::Value = serde_json::from_str(file("package.json")).unwrap();
            let lock: serde_json::Value = serde_json::from_str(file("package-lock.json")).unwrap();
            for (name, version) in wanted["dependencies"].as_object().unwrap() {
                assert!(version.as_str().unwrap().chars().all(|c| c.is_ascii_digit() || c == '.'), "{name}");
                assert_eq!(&lock["packages"][format!("node_modules/{name}")]["version"], version);
            }
            for (name, package) in lock["packages"].as_object().unwrap().iter().filter(|(n, _)| !n.is_empty())
            {
                assert!(package["integrity"].as_str().unwrap().starts_with("sha512-"), "{name}");
            }
        }
    }

    #[test]
    fn a_tag_follows_the_content() {
        let changed = Image { name: "test", files: &[(DOCKERFILE, "FROM scratch")] };
        assert_ne!(changed.tag(), TEST.tag());
        assert_eq!(TEST.tag(), TEST.tag());
        assert!(TEST.tag().starts_with("heimdall-helper/test:"));
    }
}
