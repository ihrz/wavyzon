//! Trusted reverse proxies (`WAVYZON_PLUGIN_ACCESS_TRUSTED_PROXIES`).
//!
//! Behind a proxy (Cloudflare, nginx…) every connection comes from the proxy:
//! fail2ban would count every client's failures against it and end up
//! blocking it, cutting the node off for everyone. A trusted proxy is never
//! counted nor blocked; the client is the address it forwards:
//! `CF-Connecting-IP`, else the right-most `X-Forwarded-For` entry that isn't
//! a trusted proxy itself.
//!
//! Format: comma-separated CIDRs or addresses (`10.0.0.0/8`, `127.0.0.1`,
//! `2001:db8::/32`) and the keyword `cloudflare` (its published ranges).
use std::net::IpAddr;

use wavyzon_plugin::axum::http::HeaderMap;

/// Cloudflare's published ranges (<https://www.cloudflare.com/ips-v4>, `ips-v6`), as of 2026-11.
const CLOUDFLARE: &[&str] = &[
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

/// One network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Net {
    addr: IpAddr,
    prefix: u8,
}

impl Net {
    fn parse(s: &str) -> Result<Self, String> {
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = addr
            .trim()
            .parse()
            .map_err(|_| format!("{s:?} is not an address or a CIDR"))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("{s:?}: the prefix must be 0 to {max}"))?,
            None => max,
        };
        Ok(Self { addr, prefix })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        // An IPv4 client may reach an IPv6 socket as ::ffff:a.b.c.d.
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
            v4 => v4,
        };
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX.checked_shl(32 - u32::from(self.prefix)).unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX.checked_shl(128 - u32::from(self.prefix)).unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// The trusted proxies (none by default: the TCP peer is the client).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proxies(Vec<Net>);

impl Proxies {
    pub fn parse(value: &str) -> Result<Self, String> {
        let mut nets = Vec::new();
        for item in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if item.eq_ignore_ascii_case("cloudflare") {
                nets.extend(CLOUDFLARE.iter().map(|n| Net::parse(n).expect("built-in range")));
            } else {
                nets.push(Net::parse(item)?);
            }
        }
        Ok(Self(nets))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn trusts(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|n| n.contains(ip))
    }

    /// The client behind `peer`: `peer` itself unless it is a trusted proxy.
    /// `None` when the client can't be told (no peer, or a trusted proxy that
    /// forwarded no usable address): nothing is counted nor blocked then.
    pub fn client(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
        let peer = peer?;
        if !self.trusts(peer) {
            return Some(peer);
        }
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        if let Some(ip) = header("cf-connecting-ip").and_then(|v| v.trim().parse::<IpAddr>().ok()) {
            return (!self.trusts(ip)).then_some(ip);
        }
        // Right to left: the entries the trusted proxies appended, then the client.
        header("x-forwarded-for")?
            .rsplit(',')
            .map(str::trim)
            .filter_map(|v| v.parse::<IpAddr>().ok())
            .find(|ip| !self.trusts(*ip))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wavyzon_plugin::axum::http::HeaderValue;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn ranges_and_keywords() {
        let p = Proxies::parse("cloudflare, 10.0.0.0/8, 127.0.0.1").unwrap();
        assert!(p.trusts(ip("162.158.12.1")));
        assert!(p.trusts(ip("2606:4700::1")));
        assert!(p.trusts(ip("10.200.0.1")));
        assert!(p.trusts(ip("127.0.0.1")));
        assert!(p.trusts(ip("::ffff:127.0.0.1")));
        assert!(!p.trusts(ip("127.0.0.2")));
        assert!(!p.trusts(ip("203.0.113.9")));
        assert!(Proxies::parse("").unwrap().is_empty());
        assert!(Proxies::parse("10.0.0.0/33").is_err());
        assert!(Proxies::parse("not-an-ip").is_err());
    }

    #[test]
    fn the_client_behind_a_trusted_proxy() {
        let p = Proxies::parse("cloudflare,10.0.0.1").unwrap();
        let cf = Some(ip("162.158.1.1"));
        // Not trusted: the peer is the client, whatever it claims.
        let direct = Some(ip("203.0.113.5"));
        assert_eq!(p.client(direct, &headers(&[("cf-connecting-ip", "1.2.3.4")])), direct);
        // Cloudflare tells.
        assert_eq!(
            p.client(cf, &headers(&[("cf-connecting-ip", "198.51.100.7")])),
            Some(ip("198.51.100.7"))
        );
        // nginx after Cloudflare: the right-most entry that isn't a proxy.
        let xff = headers(&[("x-forwarded-for", "6.6.6.6, 198.51.100.8, 162.158.1.2")]);
        assert_eq!(p.client(Some(ip("10.0.0.1")), &xff), Some(ip("198.51.100.8")));
        // A trusted proxy that forwarded nothing: unknown, never the proxy.
        assert_eq!(p.client(cf, &HeaderMap::new()), None);
    }
}
