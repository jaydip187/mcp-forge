//! Outbound network policy for tool calls (see `--block-private-egress`).
//!
//! With `block_private`, requests may only reach public addresses: names are
//! resolved by [`client_builder`]'s resolver, which drops private, loopback,
//! link-local, metadata and other special-purpose addresses and hands the
//! connector only the addresses it checked (no second lookup, so DNS
//! rebinding can't swap one in). IP-literal URLs never reach a resolver, so
//! [`check_url`] covers those before each request and redirect hop.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::Url;

/// What outbound requests may reach. The default allows everything (today's
/// behaviour for self-hosted installs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EgressPolicy {
    /// Refuse private, loopback, link-local and other non-public addresses.
    pub block_private: bool,
}

/// Whether `ip` is an address tool calls must not reach when private egress
/// is blocked.
pub fn is_forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_forbidden(v4),
        IpAddr::V6(v6) => v6_forbidden(v6),
    }
}

fn v4_forbidden(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0 // "this network"
        || a == 10
        || (a == 100 && (64..128).contains(&b)) // CGNAT
        || a == 127
        || (a == 169 && b == 254) // link-local, cloud metadata
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
        || (a == 192 && b == 0 && c == 2) // TEST-NET-1
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19)) // benchmarking
        || (a == 198 && b == 51 && c == 100) // TEST-NET-2
        || (a == 203 && b == 0 && c == 113) // TEST-NET-3
        || a >= 224 // multicast, reserved, broadcast
}

fn v6_forbidden(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return v4_forbidden(v4);
    }
    let s = ip.segments();
    // NAT64 (64:ff9b::/96): judged by the IPv4 address it carries.
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let [a, b] = s[6].to_be_bytes();
        let [c, d] = s[7].to_be_bytes();
        return v4_forbidden(Ipv4Addr::new(a, b, c, d));
    }
    ip.is_unspecified()
        || ip.is_loopback()
        || (s[0] & 0xfe00) == 0xfc00 // unique local, incl. fd00:ec2::254
        || (s[0] & 0xffc0) == 0xfe80 // link-local
        || (s[0] & 0xff00) == 0xff00 // multicast
}

fn not_allowed(host: &str, ip: IpAddr) -> String {
    format!(
        "destination not allowed: {host} is a private or internal address ({ip}); \
         this server blocks private-network egress"
    )
}

/// Checks a URL's host when it is an IP literal. Names pass here and are
/// checked after resolution.
pub fn check_url(url: &Url, policy: EgressPolicy) -> Result<(), String> {
    if !policy.block_private {
        return Ok(());
    }
    let ip = match url.host() {
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip),
        _ => return Ok(()),
    };
    if is_forbidden(ip) {
        return Err(not_allowed(&ip.to_string(), ip));
    }
    Ok(())
}

/// A reqwest client builder for upstream requests under `policy`: when
/// blocking, names go through the guarded resolver and proxy environment
/// variables are ignored (a proxy would make the address check meaningless).
pub fn client_builder(policy: EgressPolicy) -> reqwest::ClientBuilder {
    let b = reqwest::Client::builder();
    if policy.block_private {
        b.dns_resolver(GuardedResolver).no_proxy()
    } else {
        b
    }
}

/// System DNS, minus forbidden addresses.
struct GuardedResolver;

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let all: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let allowed: Vec<SocketAddr> = all
                .iter()
                .copied()
                .filter(|a| !is_forbidden(a.ip()))
                .collect();
            if allowed.is_empty() {
                // Don't name the addresses: that would let tool editors map
                // internal DNS.
                let msg = if all.is_empty() {
                    format!("no addresses found for {host}")
                } else {
                    format!(
                        "destination not allowed: {host} resolves only to private or internal                          addresses; this server blocks private-network egress"
                    )
                };
                return Err(msg.into());
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

/// The egress guard's message, if `e` (anywhere in its source chain) is a
/// refused destination: from the resolver or a redirect hop.
pub fn blocked_reason(e: &reqwest::Error) -> Option<String> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = cur {
        let s = err.to_string();
        if s.starts_with("destination not allowed") {
            return Some(s);
        }
        cur = err.source();
    }
    None
}

#[cfg(test)]
#[path = "../tests/unit/egress.rs"]
mod tests;
