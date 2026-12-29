// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The reverse proxies whose forwarding headers are believed, as the Go
//! server's internal/auth/proxy.go reads `-trusted-proxies`.

use std::fmt;
use std::net::IpAddr;

/// Trusted proxy addresses and ranges. Empty trusts no one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proxies {
    nets: Vec<(IpAddr, u8)>,
    /// Whether this server speaks TLS itself, so every request came over
    /// HTTPS.
    tls: bool,
}

/// The list as it is read, for logs and the setup screen.
impl fmt::Display for Proxies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (addr, bits)) in self.nets.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            write!(f, "{addr}/{bits}")?;
        }
        Ok(())
    }
}

/// An entry of the list that is not an address or a CIDR range.
#[derive(Debug, PartialEq, Eq)]
pub struct BadEntry(pub String);

impl fmt::Display for BadEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "trusted proxy {:?}: not an address or CIDR range",
            self.0
        )
    }
}

impl Proxies {
    /// Reads a comma-separated list such as `10.0.0.0/8, 127.0.0.1, ::1`.
    pub fn parse(list: &str) -> Result<Proxies, BadEntry> {
        let mut nets = Vec::new();
        for item in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
            let bad = || BadEntry(item.to_owned());
            let (addr, bits) = match item.split_once('/') {
                Some((addr, bits)) => {
                    let addr: IpAddr = addr.parse().map_err(|_| bad())?;
                    let bits: u8 = bits.parse().map_err(|_| bad())?;
                    (addr, bits)
                }
                None => {
                    let addr: IpAddr = item.parse().map_err(|_| bad())?;
                    (addr, if addr.is_ipv4() { 32 } else { 128 })
                }
            };
            let max = if addr.is_ipv4() { 32 } else { 128 };
            if bits > max {
                return Err(bad());
            }
            // An IPv4 range written as IPv4-mapped IPv6 is the IPv4 range.
            let (addr, bits) = match addr {
                IpAddr::V6(v6) if bits >= 96 => match v6.to_ipv4_mapped() {
                    Some(v4) => (IpAddr::V4(v4), bits - 96),
                    None => (addr, bits),
                },
                _ => (addr, bits),
            };
            nets.push((addr, bits));
        }
        Ok(Proxies { nets, tls: false })
    }

    /// The same proxies for a server that speaks TLS itself, or doesn't.
    pub fn with_tls(self, tls: bool) -> Proxies {
        Proxies { tls, ..self }
    }

    /// Whether the browser behind a request reached us over HTTPS: TLS
    /// served here, or the word of a trusted proxy. `forwarded` is its
    /// `X-Forwarded-Proto`. Go's `Proxies.HTTPS`.
    pub fn https(&self, peer: Option<IpAddr>, forwarded: Option<&str>) -> bool {
        self.tls
            || peer.is_some_and(|p| self.trusts(p))
                && forwarded.is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
    }

    /// How a request that says nothing of it reached this server.
    pub fn scheme(&self) -> &'static str {
        if self.tls {
            "https"
        } else {
            "http"
        }
    }

    /// Whether `addr` is a trusted proxy.
    pub fn trusts(&self, addr: IpAddr) -> bool {
        let addr = unmap(addr);
        self.nets
            .iter()
            .any(|&(net, bits)| contains(net, bits, addr))
    }

    /// Whether any proxy is trusted.
    pub fn any(&self) -> bool {
        !self.nets.is_empty()
    }

    /// The address a request came from, as Go's `ClientIP`: the peer,
    /// unless it is a trusted proxy; then the nearest address in
    /// `X-Forwarded-For` that isn't one of ours, read from the right, since
    /// only the entries our own proxies appended can be believed.
    /// `forwarded_for` is each `X-Forwarded-For` header in order.
    pub fn client_ip<'a>(
        &self,
        peer: Option<IpAddr>,
        forwarded_for: impl IntoIterator<Item = &'a str>,
    ) -> String {
        let Some(peer) = peer else {
            return String::new();
        };
        let peer = unmap(peer);
        if !self.trusts(peer) {
            return peer.to_string();
        }
        let hops: Vec<&str> = forwarded_for
            .into_iter()
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .collect();
        for (i, hop) in hops.iter().enumerate().rev() {
            let Some(addr) = parse_host(hop) else {
                return (*hop).to_owned(); // garbage our proxy passed on: report it as is
            };
            if !self.trusts(addr) || i == 0 {
                return addr.to_string();
            }
        }
        peer.to_string()
    }
}

/// An address alone, or with a port, as Go's `parseHost` reads it.
fn parse_host(s: &str) -> Option<IpAddr> {
    if let Ok(a) = s.parse::<std::net::SocketAddr>() {
        return Some(unmap(a.ip()));
    }
    let bare = s
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(s);
    // A zone (fe80::1%eth0) is dropped, as Go's WithZone("").
    let bare = bare.split('%').next().unwrap_or(bare);
    bare.parse::<IpAddr>().ok().map(unmap)
}

fn unmap(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(addr, IpAddr::V4),
        IpAddr::V4(_) => addr,
    }
}

fn contains(net: IpAddr, bits: u8, addr: IpAddr) -> bool {
    match (net, addr) {
        (IpAddr::V4(n), IpAddr::V4(a)) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
            u32::from(n) & mask == u32::from(a) & mask
        }
        (IpAddr::V6(n), IpAddr::V6(a)) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
            u128::from(n) & mask == u128::from(a) & mask
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse()
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
    }

    #[test]
    fn ranges_and_addresses() {
        let p = Proxies::parse(" 10.0.0.0/8, 127.0.0.1 ,::1, ,192.168.1.0/24").unwrap_or_default();
        assert!(p.any());
        assert!(p.trusts(ip("10.200.3.4")));
        assert!(p.trusts(ip("127.0.0.1")));
        assert!(p.trusts(ip("::1")));
        assert!(p.trusts(ip("::ffff:10.1.2.3")));
        assert!(p.trusts(ip("192.168.1.77")));
        assert!(!p.trusts(ip("192.168.2.1")));
        let none = Proxies::default();
        assert_eq!(
            none.client_ip(Some(ip("10.0.0.5")), ["1.2.3.4"]),
            "10.0.0.5"
        );
        assert_eq!(
            p.client_ip(Some(ip("10.0.0.5")), ["1.2.3.4, 10.1.1.1"]),
            "1.2.3.4"
        );
        assert_eq!(
            p.client_ip(Some(ip("10.0.0.5")), ["9.9.9.9", "1.2.3.4:555"]),
            "1.2.3.4"
        );
        assert_eq!(p.client_ip(Some(ip("10.0.0.5")), ["10.2.2.2"]), "10.2.2.2");
        assert_eq!(p.client_ip(Some(ip("10.0.0.5")), ["junk"]), "junk");
        assert_eq!(
            p.client_ip(Some(ip("::ffff:10.0.0.5")), Vec::<&str>::new()),
            "10.0.0.5"
        );
        assert!(!p.trusts(ip("127.0.0.2")));
        assert!(!p.trusts(ip("8.8.8.8")));
    }

    #[test]
    fn mapped_ranges_and_whole_space() {
        let p = Proxies::parse("::ffff:10.0.0.0/104, 0.0.0.0/0").unwrap_or_default();
        assert!(p.trusts(ip("10.9.9.9")));
        assert!(p.trusts(ip("8.8.8.8")));
        assert!(!p.trusts(ip("2001:db8::1")));
    }

    #[test]
    fn empty_trusts_no_one() {
        let p = Proxies::parse("").unwrap_or_default();
        assert!(!p.any());
        assert!(!p.trusts(ip("127.0.0.1")));
    }

    #[test]
    fn bad_entries() {
        for bad in ["nope", "10.0.0.0/33", "::1/129", "10.0.0.0/x"] {
            assert_eq!(Proxies::parse(bad), Err(BadEntry(bad.to_owned())), "{bad}");
        }
    }
}
