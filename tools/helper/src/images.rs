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
        format!("heimdall-helper/{}:{}", self.name, &hex::encode(hasher.finalize())[..16])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_base_image_is_named_by_its_digest() {
        for image in [&PROXY, &TEST] {
            let from: Vec<_> = image.files[0].1.lines().filter(|l| l.starts_with("FROM ")).collect();
            assert!(!from.is_empty());
            for line in from {
                assert!(line.contains("@sha256:") || line == "FROM scratch", "{line}");
            }
            assert!(image.files[0].1.contains("\nUSER 65534:65534\n"), "{} runs as root", image.name);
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
