//! What the commands of a repository's agents run in.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::config::AllowedHosts;

/// The tooling a workspace gives the agents of a repository it manages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "image", rename_all = "snake_case")]
pub enum Tooling {
    /// The operator's tools image, which prepares the tools the repository declares.
    #[default]
    Default,
    /// The operator's tools image with nothing prepared: what the repository declares is ignored.
    None,
    /// An image of the workspace's own.
    Image(ToolsImage),
}

/// The full name of an image and its digest: `registry/path[:tag]@sha256:<64 hexadecimal digits>`.
/// A tag alone would let whoever pushes to the registry change what the next run starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ToolsImage(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ToolsImageError {
    #[error("not an image pinned by its digest: `registry/name@sha256:` and 64 hexadecimal digits")]
    Malformed,
    #[error("no registry in the image's name, such as `docker.io/library/` before `debian`")]
    NoRegistry,
}

impl ToolsImage {
    /// The image `value` names.
    ///
    /// # Errors
    ///
    /// `value` is not the full name of an image with its digest.
    pub fn parse(value: &str) -> Result<Self, ToolsImageError> {
        let (name, digest) = value
            .split_once("@sha256:")
            .ok_or(ToolsImageError::Malformed)?;
        let hexadecimal = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if value.len() > 512 || digest.len() != 64 || !digest.bytes().all(hexadecimal) {
            return Err(ToolsImageError::Malformed);
        }
        let (registry, path) = name.split_once('/').ok_or(ToolsImageError::NoRegistry)?;
        // What tells a registry from the first part of a path is the same for every engine.
        if !registry.contains(['.', ':']) {
            return Err(ToolsImageError::NoRegistry);
        }
        let (path, tag) = path.split_once(':').unwrap_or((path, "latest"));
        let (host, port) = registry.split_once(':').unwrap_or((registry, "443"));
        let shaped = host.split('.').all(|label| is_part(label, b"-"))
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|port| port != 0)
            && path.split('/').all(|part| is_part(part, b"._-"))
            && is_tag(tag);
        shaped
            .then(|| Self(value.to_owned()))
            .ok_or(ToolsImageError::Malformed)
    }

    /// Whether the image's registry is one of `hosts`.
    #[must_use]
    pub fn is_from(&self, hosts: &AllowedHosts) -> bool {
        let registry = self.registry();
        let (host, port) = registry.split_once(':').unwrap_or((registry, "443"));
        port.parse().is_ok_and(|port| hosts.allows(host, port))
    }

    #[must_use]
    pub fn registry(&self) -> &str {
        self.0.split('/').next().unwrap_or_default()
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Lowercase letters and digits, with `inside` anywhere but at the ends.
fn is_part(part: &str, inside: &[u8]) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = part.as_bytes();
    bytes.first().is_some_and(|&b| plain(b))
        && bytes.last().is_some_and(|&b| plain(b))
        && bytes.iter().all(|&b| plain(b) || inside.contains(&b))
}

fn is_tag(tag: &str) -> bool {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    (1..=128).contains(&tag.len())
        && tag.bytes().next().is_some_and(word)
        && tag.bytes().all(|b| word(b) || matches!(b, b'.' | b'-'))
}

impl fmt::Display for ToolsImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ToolsImage {
    type Error = ToolsImageError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<ToolsImage> for String {
    fn from(image: ToolsImage) -> Self {
        image.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pinned(name: &str) -> String {
        format!("{name}@sha256:{}", "0a".repeat(32))
    }

    #[test]
    fn takes_the_full_name_of_an_image_with_its_digest() {
        for name in [
            "ghcr.io/acme/tools",
            "docker.io/library/debian:13.8-slim",
            "registry.example.com:5000/a/b_c/d.e",
        ] {
            let image = ToolsImage::parse(&pinned(name));

            assert_eq!(image.map(String::from), Ok(pinned(name)), "{name}");
        }
    }

    #[test]
    fn refuses_an_image_without_its_registry() {
        for name in ["debian", "acme/tools", "localhost/tools"] {
            let image = ToolsImage::parse(&pinned(name));

            assert_eq!(image, Err(ToolsImageError::NoRegistry), "{name}");
        }
    }

    #[test]
    fn refuses_what_is_no_pinned_image() {
        let values = [
            "ghcr.io/acme/tools".to_owned(),
            "ghcr.io/acme/tools:latest".to_owned(),
            "ghcr.io/acme/tools@sha256:0a".to_owned(),
            pinned("ghcr.io/acme/tools").to_uppercase(),
            pinned("ghcr.io/Acme/tools"),
            pinned("ghcr.io/acme//tools"),
            pinned("ghcr.io/acme/../tools"),
            pinned("ghcr.io/acme/tools:"),
            pinned("ghcr.io/acme/tools --privileged"),
            pinned("https://ghcr.io/acme/tools"),
            pinned("user@ghcr.io/acme/tools"),
            pinned("ghcr.io:0/acme/tools"),
            pinned("ghcr.io:+443/acme/tools"),
            pinned("ghcr.io/acme/tools\n"),
        ];
        for value in values {
            let image = ToolsImage::parse(&value);

            assert!(image.is_err(), "{value}");
        }
    }

    #[test]
    fn is_from_a_registry_the_operator_allows_on_its_port() {
        let hosts = AllowedHosts(vec!["ghcr.io".into(), "*.example.com:5000".into()]);
        let from = |name: &str| ToolsImage::parse(&pinned(name)).unwrap().is_from(&hosts);

        let allowed = [
            from("ghcr.io/acme/tools"),
            from("registry.example.com:5000/tools"),
            from("registry.example.com/tools"),
            from("ghcr.io:5000/acme/tools"),
            from("docker.io/library/debian"),
        ];

        assert_eq!(allowed, [true, true, false, false, false]);
    }

    #[test]
    fn reads_back_no_image_it_would_refuse() {
        let tooling: Result<Tooling, _> =
            serde_json::from_str(r#"{"kind":"image","image":"debian"}"#);

        assert!(tooling.is_err());
    }
}
