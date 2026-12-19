//! Validated remote names.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const DEFAULT_REMOTE: &str = "flathub";
const MAX_REMOTE_LEN: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RemoteName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteNameError {
    #[error("remote name is empty")]
    Empty,
    #[error("remote name is too long")]
    TooLong,
    #[error("remote name contains an invalid character: {0:?}")]
    InvalidChar(char),
}

impl RemoteName {
    pub fn parse(input: &str) -> Result<Self, RemoteNameError> {
        if input.is_empty() {
            return Err(RemoteNameError::Empty);
        }
        if input.len() > MAX_REMOTE_LEN {
            return Err(RemoteNameError::TooLong);
        }
        let mut chars = input.chars();
        let first = chars.next().ok_or(RemoteNameError::Empty)?;
        if !first.is_ascii_alphanumeric() {
            return Err(RemoteNameError::InvalidChar(first));
        }
        for ch in chars {
            if !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')) {
                return Err(RemoteNameError::InvalidChar(ch));
            }
        }
        Ok(Self(input.to_owned()))
    }

    pub fn flathub() -> Self {
        Self(DEFAULT_REMOTE.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Check a remote URL entered by the user. Accepts only http(s) URLs with a
/// host and no whitespace or control characters.
pub fn validate_remote_url(input: &str) -> Result<(), String> {
    let value = input.trim();
    if value.is_empty() {
        return Err("Remote URL is empty.".to_owned());
    }
    if value.len() > 500 {
        return Err("Remote URL is too long (limit 500 characters).".to_owned());
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Remote URL contains whitespace or control characters.".to_owned());
    }
    let rest = if let Some(rest) = value.strip_prefix("https://") {
        rest
    } else if let Some(rest) = value.strip_prefix("http://") {
        rest
    } else {
        return Err("Remote URL must start with https:// or http://.".to_owned());
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_part = host.split(':').next().unwrap_or("");
    if host_part.is_empty() {
        return Err("Remote URL has no host.".to_owned());
    }
    Ok(())
}

impl Default for RemoteName {
    fn default() -> Self {
        Self::flathub()
    }
}

impl fmt::Display for RemoteName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RemoteName {
    type Err = RemoteNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for RemoteName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for RemoteName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        RemoteName::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn accepts_flathub_and_rejects_flags() {
        assert_eq!(RemoteName::parse("flathub").unwrap().as_str(), "flathub");
        assert!(RemoteName::parse("--evil").is_err());
        assert!(RemoteName::parse("bad remote").is_err());
        assert!(RemoteName::parse("").is_err());
    }

    #[test]
    fn validates_remote_urls() {
        assert!(validate_remote_url("https://dl.flathub.org/repo/flathub.flatpakrepo").is_ok());
        assert!(validate_remote_url("http://example.org/repo").is_ok());
        assert!(validate_remote_url("--assumeyes").is_err());
        assert!(validate_remote_url("file:///tmp/repo").is_err());
        assert!(validate_remote_url("https://").is_err());
        assert!(validate_remote_url("https://example.org/repo with space").is_err());
        assert!(validate_remote_url("").is_err());
    }
}
