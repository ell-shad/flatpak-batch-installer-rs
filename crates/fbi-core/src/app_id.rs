//! Validated Flatpak application IDs.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Maximum accepted length of an application ID.
pub const MAX_APP_ID_LEN: usize = 255;

/// A validated Flatpak application ID.
///
/// The only constructor is [`AppId::parse`] (or `FromStr`/`TryFrom`), so an
/// unvalidated string cannot reach a Flatpak command builder.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AppId(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppIdError {
    #[error("app ID is empty")]
    Empty,
    #[error("app ID is longer than {MAX_APP_ID_LEN} characters")]
    TooLong,
    #[error("app ID must start with an ASCII letter or digit")]
    BadStart,
    #[error("app ID contains an invalid character: {0:?}")]
    InvalidChar(char),
}

impl AppId {
    /// Parse and validate an application ID.
    ///
    /// Parity rule with the Python app: `^[A-Za-z0-9][A-Za-z0-9._-]*$` with a
    /// maximum length of 255 characters. The reverse-DNS shape is checked
    /// separately as advisory warnings.
    pub fn parse(input: &str) -> Result<Self, AppIdError> {
        if input.is_empty() {
            return Err(AppIdError::Empty);
        }
        if input.len() > MAX_APP_ID_LEN {
            return Err(AppIdError::TooLong);
        }
        let mut chars = input.chars();
        let first = chars.next().ok_or(AppIdError::Empty)?;
        if !first.is_ascii_alphanumeric() {
            return Err(AppIdError::BadStart);
        }
        for ch in chars {
            if !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')) {
                return Err(AppIdError::InvalidChar(ch));
            }
        }
        Ok(Self(input.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Advisory reverse-DNS shape warnings. Never rejects an ID.
    pub fn reverse_dns_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let parts: Vec<&str> = self.0.split('.').collect();
        if parts.len() < 3 {
            warnings.push(
                "app ID does not look reverse-DNS (fewer than 3 dot-separated elements)".to_owned(),
            );
        }
        for part in &parts {
            if part.is_empty() {
                warnings.push("app ID has an empty dot-separated element".to_owned());
                continue;
            }
            let first = part.chars().next().unwrap_or(' ');
            if !first.is_ascii_alphabetic() {
                warnings.push(format!(
                    "app ID element {part:?} does not start with a letter"
                ));
            }
        }
        warnings
    }
}

impl fmt::Display for AppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for AppId {
    type Err = AppIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<String> for AppId {
    type Error = AppIdError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl TryFrom<&str> for AppId {
    type Error = AppIdError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl Serialize for AppId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for AppId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        AppId::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn accepts_valid_ids() {
        for good in [
            "org.gimp.GIMP",
            "io.github.flatpak-batch-installer",
            "a",
            "app.1",
            "org.example.App_1",
        ] {
            assert!(AppId::parse(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn rejects_dangerous_or_malformed_ids() {
        let too_long = "a".repeat(MAX_APP_ID_LEN + 1);
        for bad in [
            "",
            "--assumeyes",
            "; rm -rf ~",
            "-lead",
            "has space",
            "org.a\nB",
            "tab\tid",
            "slash/id",
            too_long.as_str(),
        ] {
            assert!(AppId::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn reverse_dns_warnings_are_advisory() {
        let gimp = AppId::parse("org.gimp.GIMP").unwrap();
        assert!(gimp.reverse_dns_warnings().is_empty());
        let single = AppId::parse("app").unwrap();
        assert!(!single.reverse_dns_warnings().is_empty());
        let digit = AppId::parse("org.1app.Test").unwrap();
        assert!(!digit.reverse_dns_warnings().is_empty());
    }

    #[test]
    fn serde_round_trip_validates() {
        let id = AppId::parse("org.gimp.GIMP").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"org.gimp.GIMP\"");
        let back: AppId = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
        assert!(serde_json::from_str::<AppId>("\"--assumeyes\"").is_err());
    }
}
