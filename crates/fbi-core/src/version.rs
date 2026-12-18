//! Simple version parsing and comparison for app update checks.

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<String>,
}

impl Version {
    /// Parse `v1.2.3`, `1.2.3`, or `1.2.3-rc.1`. Build metadata (`+...`) is ignored.
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        let trimmed = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
        let without_build = trimmed.split('+').next().unwrap_or(trimmed);
        let (core, prerelease) = match without_build.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = match parts.next() {
            Some(part) => part.parse().ok()?,
            None => 0,
        };
        if parts.next().is_some() {
            return None;
        }
        let prerelease = match prerelease {
            Some(pre) => {
                if pre.is_empty() {
                    return None;
                }
                let mut identifiers = Vec::new();
                for item in pre.split('.') {
                    if item.is_empty()
                        || !item.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                    {
                        return None;
                    }
                    identifiers.push(item.to_owned());
                }
                identifiers
            }
            None => Vec::new(),
        };
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }
}

fn compare_prerelease(a: &[String], b: &[String]) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    for (left, right) in a.iter().zip(b.iter()) {
        let ordering = match (left.parse::<u64>(), right.parse::<u64>()) {
            (Ok(l), Ok(r)) => l.cmp(&r),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => left.cmp(right),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    a.len().cmp(&b.len())
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| compare_prerelease(&self.prerelease, &other.prerelease))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// True when `latest` is a valid version strictly greater than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (Version::parse(latest), Version::parse(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_and_compares_versions() {
        assert!(is_newer("v1.2.0", "1.1.9"));
        assert!(is_newer("1.0.0", "1.0.0-rc.1"));
        assert!(is_newer("1.0.0-rc.2", "1.0.0-rc.1"));
        assert!(is_newer("2.0.0", "1.9.9"));
        assert!(is_newer("1.0.0-beta", "1.0.0-alpha"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("v1.0.0", "1.0.0+build.5"));
        assert!(!is_newer("1.0.0-rc.1", "1.0.0"));
        assert!(!is_newer("not-a-version", "1.0.0"));
        assert!(!is_newer("1.0.0", "garbage"));
        assert_eq!(
            Version::parse("v1.2").map(|v| (v.major, v.minor, v.patch)),
            Some((1, 2, 0))
        );
        assert!(Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("1.2.3-").is_none());
    }

    #[test]
    fn parses_release_tags_and_build_metadata() {
        let parsed = Version::parse("  V2.10.3-rc.1+linux.x86_64 ").unwrap();
        assert_eq!(parsed.major, 2);
        assert_eq!(parsed.minor, 10);
        assert_eq!(parsed.patch, 3);
        assert_eq!(parsed.prerelease, vec!["rc".to_owned(), "1".to_owned()]);

        let short = Version::parse("1.4").unwrap();
        assert_eq!((short.major, short.minor, short.patch), (1, 4, 0));
        assert!(short.prerelease.is_empty());

        let plain = Version::parse("0.1.0+build.5").unwrap();
        assert!(plain.prerelease.is_empty());
        assert_eq!(plain, Version::parse("0.1.0").unwrap());
    }

    #[test]
    fn rejects_invalid_release_tags() {
        for invalid in [
            "",
            "v",
            "1",
            "1.2.3.4",
            "1.2.3-",
            "1.2.3-rc..1",
            "1.2.3-rc_1",
            "1.x.0",
            "1.2.3-β",
        ] {
            assert!(Version::parse(invalid).is_none(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn orders_release_versions_like_semver() {
        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0",
        ];
        for pair in ordered.windows(2) {
            let lower = Version::parse(pair[0]).unwrap();
            let higher = Version::parse(pair[1]).unwrap();
            assert!(
                lower < higher,
                "{} should be less than {}",
                pair[0],
                pair[1]
            );
            assert!(
                higher > lower,
                "{} should be greater than {}",
                pair[1],
                pair[0]
            );
        }
    }

    #[test]
    fn treats_v_prefix_and_build_metadata_as_equal() {
        let tagged = Version::parse("v1.2.3").unwrap();
        let plain = Version::parse("1.2.3").unwrap();
        let built = Version::parse("1.2.3+ci.42").unwrap();
        assert_eq!(tagged, plain);
        assert_eq!(plain, built);
        assert!(!is_newer("v1.2.3", "1.2.3+ci.42"));
        assert!(!is_newer("1.2.3+ci.42", "v1.2.3"));
    }
}
