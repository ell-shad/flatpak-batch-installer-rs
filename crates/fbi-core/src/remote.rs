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

/// Scheme of a validated remote URL. HTTP is accepted but must trigger an
/// explicit warning dialog: a `.flatpakrepo` fetched over HTTP lets an attacker
/// on the network supply the signing key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteUrlScheme {
    Https,
    Http,
}

fn valid_port(port: &str) -> bool {
    !port.is_empty() && port.len() <= 5 && port.chars().all(|c| c.is_ascii_digit())
}

/// Check a remote URL entered by the user. Accepts only http(s) URLs with a
/// host. Rejects user information (`user:password@host`), whitespace and
/// control characters. Supports bracketed IPv6 literals.
pub fn validate_remote_url(input: &str) -> Result<RemoteUrlScheme, String> {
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
    let (scheme, rest) = if let Some(rest) = value.strip_prefix("https://") {
        (RemoteUrlScheme::Https, rest)
    } else if let Some(rest) = value.strip_prefix("http://") {
        (RemoteUrlScheme::Http, rest)
    } else {
        return Err("Remote URL must start with https:// or http://.".to_owned());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err("Remote URL has no host.".to_owned());
    }
    if authority.contains('@') {
        return Err(
            "Remote URL must not contain user information (user:password@host).".to_owned(),
        );
    }
    if let Some(inner) = authority.strip_prefix('[') {
        let Some((v6, after)) = inner.split_once(']') else {
            return Err("Remote URL has an invalid IPv6 host.".to_owned());
        };
        if v6.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("Remote URL has an invalid IPv6 host.".to_owned());
        }
        if let Some(port) = after.strip_prefix(':') {
            if !valid_port(port) {
                return Err("Remote URL has an invalid port.".to_owned());
            }
        } else if !after.is_empty() {
            return Err("Remote URL has an invalid IPv6 host.".to_owned());
        }
        return Ok(scheme);
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if let Some(port) = port
        && !valid_port(port)
    {
        return Err("Remote URL has an invalid port.".to_owned());
    }
    if host.is_empty() {
        return Err("Remote URL has no host.".to_owned());
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err("Remote URL has an invalid host.".to_owned());
    }
    Ok(scheme)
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
        assert_eq!(
            validate_remote_url("https://dl.flathub.org/repo/flathub.flatpakrepo"),
            Ok(RemoteUrlScheme::Https)
        );
        assert_eq!(
            validate_remote_url("http://example.org/repo"),
            Ok(RemoteUrlScheme::Http)
        );
        assert!(validate_remote_url("--assumeyes").is_err());
        assert!(validate_remote_url("file:///tmp/repo").is_err());
        assert!(validate_remote_url("https://").is_err());
        assert!(validate_remote_url("https://example.org/repo with space").is_err());
        assert!(validate_remote_url("").is_err());
        // User information is rejected.
        assert!(validate_remote_url("https://user:pass@example.org/repo").is_err());
        assert!(validate_remote_url("https://user@example.org/repo").is_err());
        // IPv6 literals with and without a port.
        assert_eq!(
            validate_remote_url("https://[2001:db8::1]/repo"),
            Ok(RemoteUrlScheme::Https)
        );
        assert_eq!(
            validate_remote_url("https://[2001:db8::1]:8443/repo"),
            Ok(RemoteUrlScheme::Https)
        );
        assert!(validate_remote_url("https://[2001:db8::1/repo").is_err());
        assert!(validate_remote_url("https://[bad]/repo").is_err());
        assert!(validate_remote_url("https://[2001:db8::1]:port/repo").is_err());
    }
}
