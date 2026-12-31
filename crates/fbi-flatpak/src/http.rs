//! One hardened HTTP client for every outbound request (REVIEW-ROADMAP N1).
//!
//! Rules: HTTPS only, at most 3 redirects checked one by one, one global
//! timeout, a caller-supplied body limit, a common user agent, environment
//! proxy support, and no access to loopback, private or link-local addresses.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};
use std::time::Duration;

/// Maximum number of redirects followed for one request.
pub const MAX_REDIRECTS: usize = 3;

/// Read a proxy from environment variables (`ALL_PROXY`, `HTTPS_PROXY`,
/// `HTTP_PROXY`, with lower-case variants) through an injectable lookup.
pub fn proxy_from_lookup<F: Fn(&str) -> Option<String>>(lookup: F) -> Option<ureq::Proxy> {
    for key in [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ] {
        let Some(value) = lookup(key) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if let Ok(proxy) = ureq::Proxy::new(value) {
            return Some(proxy);
        }
    }
    None
}

pub fn env_proxy() -> Option<ureq::Proxy> {
    proxy_from_lookup(|key| std::env::var(key).ok())
}

/// Build the shared agent. Redirects are handled manually so each hop can be
/// checked.
pub fn agent(timeout: Duration, proxy: Option<ureq::Proxy>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .proxy(proxy)
        .user_agent(format!(
            "flatpak-batch-installer/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .build();
    config.new_agent()
}

fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => private_v4(v4),
        IpAddr::V6(v6) => private_v6(v6),
    }
}

fn private_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || o[0] == 0
        || o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 192 && o[1] == 0 && o[2] == 2)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
}

fn private_v6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return true;
    }
    let segments = ip.segments();
    // fc00::/7 unique local.
    if segments[0] & 0xfe00 == 0xfc00 {
        return true;
    }
    // fe80::/10 link local.
    if segments[0] & 0xffc0 == 0xfe80 {
        return true;
    }
    // IPv4-mapped addresses (::ffff:a.b.c.d).
    if segments[0] == 0
        && segments[1] == 0
        && segments[2] == 0
        && segments[3] == 0
        && segments[4] == 0
        && segments[5] == 0xffff
    {
        let v4 = Ipv4Addr::new(
            (segments[6] >> 8) as u8,
            segments[6] as u8,
            (segments[7] >> 8) as u8,
            segments[7] as u8,
        );
        return private_v4(v4);
    }
    false
}

struct ParsedUrl {
    host: String,
    port: u16,
    /// Path and query, starting with `/`.
    path: String,
}

fn parse_https_url(url: &str) -> Result<ParsedUrl, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "only HTTPS URLs are allowed".to_owned())?;
    if rest.contains([' ', '\t', '\r', '\n']) || rest.chars().any(char::is_control) {
        return Err("URL contains whitespace or control characters".to_owned());
    }
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err("URL has no host".to_owned());
    }
    if authority.contains('@') {
        return Err("URL must not contain user information".to_owned());
    }
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let Some((v6, after)) = inner.split_once(']') else {
            return Err("URL has an invalid IPv6 host".to_owned());
        };
        if v6.is_empty() {
            return Err("URL has an invalid IPv6 host".to_owned());
        }
        let port = match after.strip_prefix(':') {
            Some(raw) => raw
                .parse::<u16>()
                .map_err(|_| "URL has an invalid port".to_owned())?,
            None if after.is_empty() => 443,
            None => return Err("URL has an invalid IPv6 host".to_owned()),
        };
        (format!("[{v6}]"), port)
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, raw)) => (
                host,
                raw.parse::<u16>()
                    .map_err(|_| "URL has an invalid port".to_owned())?,
            ),
            None => (authority, 443),
        };
        if host.is_empty() {
            return Err("URL has no host".to_owned());
        }
        (host.to_owned(), port)
    };
    let path = path.split('#').next().unwrap_or("/").to_owned();
    Ok(ParsedUrl { host, port, path })
}

/// True when the host is a loopback, private or link-local target. Name
/// resolution errors are reported as `Err`.
fn host_is_private(parsed: &ParsedUrl) -> Result<bool, String> {
    let bare = parsed
        .host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase();
    if bare == "localhost" || bare.ends_with(".localhost") {
        return Ok(true);
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(private_ip(ip));
    }
    let addresses: Vec<_> = (bare.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|error| format!("could not resolve {}: {error}", parsed.host))?
        .collect();
    if addresses.is_empty() {
        return Err(format!("{} did not resolve to an address", parsed.host));
    }
    Ok(addresses.iter().any(|addr| private_ip(addr.ip())))
}

fn resolve_location(current: &str, location: &str) -> Result<String, String> {
    let location = location.trim();
    if location.starts_with("https://") {
        return Ok(location.to_owned());
    }
    if location.starts_with("http://") {
        return Err("redirect to a non-HTTPS URL was refused".to_owned());
    }
    let base = parse_https_url(current)?;
    if let Some(rest) = location.strip_prefix("//") {
        return Ok(format!("https://{rest}"));
    }
    if location.starts_with('/') {
        return Ok(format!("https://{}{}", authority_of(&base), location));
    }
    // Relative path: replace the last path segment.
    let path = base.path.split('?').next().unwrap_or("/");
    let dir = match path.rfind('/') {
        Some(index) => &path[..=index],
        None => "/",
    };
    Ok(format!(
        "https://{}{}{}",
        authority_of(&base),
        dir,
        location
    ))
}

fn authority_of(parsed: &ParsedUrl) -> String {
    if parsed.port == 443 {
        parsed.host.clone()
    } else {
        format!("{}:{}", parsed.host, parsed.port)
    }
}

fn check_target(url: &str) -> Result<(), String> {
    let parsed = parse_https_url(url)?;
    if host_is_private(&parsed)? {
        return Err(format!(
            "refused to connect to a loopback, private or link-local host: {}",
            parsed.host
        ));
    }
    Ok(())
}

/// GET a URL with the shared policy. Returns `Ok(None)` for 404. Follows at
/// most three HTTPS redirects, checking each target host.
fn get(
    url: &str,
    max_bytes: usize,
    timeout: Duration,
    headers: Option<&[(&str, &str)]>,
) -> Result<Option<Vec<u8>>, String> {
    let agent = agent(timeout, env_proxy());
    let mut current = url.to_owned();
    for hop in 0..=MAX_REDIRECTS {
        check_target(&current)?;
        let mut request = agent.get(&current);
        if let Some(headers) = headers {
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
        }
        let mut response = request.call().map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        if status == 404 {
            return Ok(None);
        }
        if (300..400).contains(&status) {
            if hop == MAX_REDIRECTS {
                return Err("too many redirects".to_owned());
            }
            let Some(location) = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
            else {
                return Err("redirect response has no Location header".to_owned());
            };
            current = resolve_location(&current, location)?;
            continue;
        }
        if status >= 400 {
            return Err(format!("HTTP status {status}"));
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(u64::try_from(max_bytes).unwrap_or(u64::MAX))
            .read_to_vec()
            .map_err(|error| error.to_string())?;
        return Ok(Some(bytes));
    }
    Err("too many redirects".to_owned())
}

/// Download bytes with a body limit. 404 is reported as an error here.
pub fn get_bytes(url: &str, max_bytes: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    match get(url, max_bytes, timeout, None)? {
        Some(bytes) => Ok(bytes),
        None => Err("HTTP status 404".to_owned()),
    }
}

/// Download UTF-8 text with a body limit.
pub fn get_text(url: &str, max_bytes: usize, timeout: Duration) -> Result<String, String> {
    let bytes = get_bytes(url, max_bytes, timeout)?;
    String::from_utf8(bytes).map_err(|_| "the response is not UTF-8".to_owned())
}

/// Download UTF-8 text with optional request headers. `Ok(None)` means 404.
pub fn get_raw(
    url: &str,
    max_bytes: usize,
    timeout: Duration,
    headers: Option<&[(&str, &str)]>,
) -> Result<Option<String>, String> {
    match get(url, max_bytes, timeout, headers)? {
        Some(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "the response is not UTF-8".to_owned()),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn proxy_is_read_from_environment_lookup() {
        let with_proxy =
            |key: &str| (key == "HTTPS_PROXY").then(|| "http://127.0.0.1:8080".to_owned());
        assert!(proxy_from_lookup(with_proxy).is_some());
        assert!(proxy_from_lookup(|_| None).is_none());
        assert!(proxy_from_lookup(|_| Some("   ".to_owned())).is_none());
        assert!(proxy_from_lookup(|_| Some("not a proxy".to_owned())).is_none());
    }

    #[test]
    fn rejects_private_and_link_local_addresses() {
        for host in [
            "localhost",
            "127.0.0.1",
            "10.1.2.3",
            "172.16.5.4",
            "192.168.1.10",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "[::1]",
            "[fe80::1]",
            "[fc00::1]",
            "[::ffff:127.0.0.1]",
        ] {
            let parsed = ParsedUrl {
                host: host.to_owned(),
                port: 443,
                path: "/".to_owned(),
            };
            assert_eq!(host_is_private(&parsed), Ok(true), "{host}");
        }
        // Public IP literals need no DNS lookup.
        let public = ParsedUrl {
            host: "93.184.216.34".to_owned(),
            port: 443,
            path: "/".to_owned(),
        };
        assert_eq!(host_is_private(&public), Ok(false));
    }

    #[test]
    fn parses_urls_and_redirects() {
        let parsed = parse_https_url("https://dl.flathub.org/repo/file?x=1#frag").unwrap();
        assert_eq!(parsed.host, "dl.flathub.org");
        assert_eq!(parsed.port, 443);
        assert_eq!(parsed.path, "/repo/file?x=1");
        assert!(parse_https_url("http://example.org/").is_err());
        assert!(parse_https_url("https://user:pass@example.org/").is_err());
        assert_eq!(
            parse_https_url("https://[2001:db8::1]:8443/repo")
                .unwrap()
                .port,
            8443
        );
        assert_eq!(
            resolve_location("https://example.org/a/b", "/c").unwrap(),
            "https://example.org/c"
        );
        assert_eq!(
            resolve_location("https://example.org/a/b", "https://other.example/x").unwrap(),
            "https://other.example/x"
        );
        assert!(resolve_location("https://example.org/a", "http://example.org/a").is_err());
        assert_eq!(
            resolve_location("https://example.org/a/b", "c").unwrap(),
            "https://example.org/a/c"
        );
    }
}
