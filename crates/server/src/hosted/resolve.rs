//! Which tenant a request is for, from its Host header (and path).

/// What a request's host and path name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// `{slug}.{base}`.
    Subdomain(String),
    /// `{base}` with a path starting `/t/{slug}/`.
    Path(String),
    /// `{base}` itself, no tenant in the path.
    Base,
    /// Anything else (other domains, nested subdomains, bad labels).
    Unknown,
}

/// Lower-cased host without its port and one trailing dot.
fn normalize(host: &str) -> String {
    let host = host.trim();
    // No IPv6 literals here: tenants are always named hosts.
    let host = host.rsplit_once(':').map_or(host, |(h, port)| {
        if port.bytes().all(|b| b.is_ascii_digit()) {
            h
        } else {
            host
        }
    });
    host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase()
}

fn valid_label(s: &str) -> bool {
    forge_core::validate_tenant_slug(s).is_ok() && s.len() <= 63
}

/// Resolves `host` (a Host header) and `path` against `base` (lower-case,
/// no trailing dot).
pub fn resolve_tenant(host: &str, path: &str, base: &str) -> Resolved {
    let host = normalize(host);
    if host == base {
        let tenant = path
            .strip_prefix("/t/")
            .and_then(|rest| rest.split_once('/'))
            .map(|(slug, _)| slug);
        return match tenant {
            Some(slug) if valid_label(slug) => Resolved::Path(slug.to_owned()),
            Some(_) => Resolved::Unknown,
            None => Resolved::Base,
        };
    }
    match host.strip_suffix(base).and_then(|h| h.strip_suffix('.')) {
        Some(label) if !label.contains('.') && valid_label(label) => {
            Resolved::Subdomain(label.to_owned())
        }
        _ => Resolved::Unknown,
    }
}
