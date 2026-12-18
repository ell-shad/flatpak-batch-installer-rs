//! Installation/scope identity types.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::FlatpakError;

/// User or system scope. User is the safe default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    User,
    System,
}

impl Scope {
    /// CLI flag for this scope.
    pub fn flag(self) -> &'static str {
        match self {
            Scope::User => "--user",
            Scope::System => "--system",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        match input {
            "user" => Some(Scope::User),
            "system" => Some(Scope::System),
            _ => None,
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Scope::User => "user",
            Scope::System => "system",
        })
    }
}

/// A specific Flatpak installation: user, default system, or a named system
/// installation. Named installations are modelled now so future support does
/// not change the domain types.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Installation {
    User,
    System,
    Named(String),
}

impl Installation {
    pub const fn user() -> Self {
        Self::User
    }

    pub const fn system() -> Self {
        Self::System
    }

    pub fn named(name: impl Into<String>) -> Result<Self, FlatpakError> {
        let name = name.into();
        if !valid_installation_name(&name) {
            return Err(FlatpakError::InvalidRef(format!(
                "invalid installation name: {name:?}"
            )));
        }
        Ok(Self::Named(name))
    }

    /// Flag(s) to pass to `flatpak`. Every call must carry one of these.
    pub fn cli_args(&self) -> Result<Vec<String>, FlatpakError> {
        match self {
            Self::User => Ok(vec!["--user".to_owned()]),
            Self::System => Ok(vec!["--system".to_owned()]),
            Self::Named(name) => {
                if !valid_installation_name(name) {
                    return Err(FlatpakError::InvalidRef(format!(
                        "invalid installation name: {name:?}"
                    )));
                }
                Ok(vec!["--installation".to_owned(), name.clone()])
            }
        }
    }

    pub fn scope(&self) -> Option<Scope> {
        match self {
            Self::User => Some(Scope::User),
            Self::System | Self::Named(_) => Some(Scope::System),
        }
    }

    pub fn from_scope(scope: Scope) -> Self {
        match scope {
            Scope::User => Self::User,
            Scope::System => Self::System,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::User => "user".to_owned(),
            Self::System => "system".to_owned(),
            Self::Named(name) => format!("system ({name})"),
        }
    }
}

impl fmt::Display for Installation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

fn valid_installation_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap_or(' ');
    if !(first.is_ascii_alphanumeric() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn scope_flags() {
        assert_eq!(Scope::User.flag(), "--user");
        assert_eq!(Scope::System.flag(), "--system");
        assert_eq!(Scope::parse("user"), Some(Scope::User));
        assert_eq!(Scope::parse("bogus"), None);
    }

    #[test]
    fn installation_args() {
        assert_eq!(Installation::User.cli_args().unwrap(), vec!["--user"]);
        assert_eq!(Installation::System.cli_args().unwrap(), vec!["--system"]);
        assert_eq!(
            Installation::named("laptop").unwrap().cli_args().unwrap(),
            vec!["--installation", "laptop"]
        );
        assert!(Installation::named("--evil").is_err());
        assert!(Installation::named("bad name").is_err());
    }
}
