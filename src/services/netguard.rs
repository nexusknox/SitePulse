//! Decides which IP addresses website checks may connect to.
//!
//! SitePulse sends requests to URLs that users type in. Without limits, a
//! URL such as `http://127.0.0.1:6379/` or `http://169.254.169.254/` would
//! make the server probe its own machine, its private network or a cloud
//! metadata service (server-side request forgery, SSRF). Every address a
//! check is about to connect to is passed through [`is_restricted`], after
//! DNS resolution, so a public-looking host name that resolves to a private
//! address is refused too.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Whether connections to `ip` must be refused.
///
/// Only ordinary public unicast addresses are allowed. Everything else is
/// restricted: loopback, private networks, link-local, carrier-grade NAT,
/// multicast, broadcast, documentation and benchmarking ranges, and other
/// special-purpose blocks. IPv6 addresses that embed an IPv4 address
/// (IPv4-mapped, NAT64, 6to4) are judged by the embedded address.
pub fn is_restricted(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_restricted_v4(v4),
        IpAddr::V6(v6) => is_restricted_v6(v6),
    }
}

fn is_restricted_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_unspecified()        // 0.0.0.0
        || a == 0              // 0.0.0.0/8 "this network"
        || ip.is_loopback()    // 127.0.0.0/8
        || ip.is_private()     // 10/8, 172.16/12, 192.168/16
        || ip.is_link_local()  // 169.254/16, incl. cloud metadata services
        || (a == 100 && (b & 0xC0) == 64)          // 100.64/10 carrier-grade NAT
        || (a == 192 && b == 0 && c == 0)          // 192.0.0/24 IETF protocol assignments
        || (a == 192 && b == 0 && c == 2)          // 192.0.2/24 TEST-NET-1
        || (a == 192 && b == 88 && c == 99)        // 192.88.99/24 6to4 relay anycast
        || (a == 198 && (b & 0xFE) == 18)          // 198.18/15 benchmarking
        || (a == 198 && b == 51 && c == 100)       // 198.51.100/24 TEST-NET-2
        || (a == 203 && b == 0 && c == 113)        // 203.0.113/24 TEST-NET-3
        || ip.is_multicast()                       // 224/4
        || a >= 240 // 240/4 reserved, incl. 255.255.255.255 broadcast
}

fn is_restricted_v6(ip: Ipv6Addr) -> bool {
    // Addresses that carry an IPv4 address are only as safe as that address.
    if let Some(v4) = embedded_v4(ip) {
        return is_restricted_v4(v4);
    }
    let segments = ip.segments();
    let first = segments[0];

    // Only global unicast (2000::/3) is ever allowed. This alone excludes
    // ::, ::1, unique local fc00::/7, link-local fe80::/10, site-local
    // fec0::/10, multicast ff00::/8 and the discard prefix 100::/64.
    if (first & 0xE000) != 0x2000 {
        return true;
    }
    // Special-purpose blocks inside 2000::/3.
    (first == 0x2001 && segments[1] < 0x0200) // 2001::/23 IETF protocol assignments, incl. Teredo
        || (first == 0x2001 && segments[1] == 0x0db8) // 2001:db8::/32 documentation
        || first == 0x3fff // 3fff::/20 documentation (RFC 9637)
}

/// The IPv4 address inside an IPv4-mapped (`::ffff:a.b.c.d`), NAT64
/// (`64:ff9b::a.b.c.d`) or 6to4 (`2002:aabb:ccdd::`) address.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return Some(v4);
    }
    let s = ip.segments();
    let from_halves = |hi: u16, lo: u16| {
        let [a, b] = hi.to_be_bytes();
        let [c, d] = lo.to_be_bytes();
        Ipv4Addr::new(a, b, c, d)
    };
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
        return Some(from_halves(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return Some(from_halves(s[1], s[2]));
    }
    None
}

/// Host names that always refer to the local machine or never resolve
/// (RFC 6761): `localhost` and `*.localhost`.
pub fn is_local_hostname(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost" || host.ends_with(".localhost")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restricted(addr: &str) -> bool {
        is_restricted(addr.parse().unwrap())
    }

    #[test]
    fn blocks_local_private_and_special_ipv4() {
        for addr in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "192.0.0.8",
            "192.0.2.10",
            "192.88.99.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.7",
            "203.0.113.9",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            assert!(restricted(addr), "{addr} should be blocked");
        }
    }

    #[test]
    fn allows_public_ipv4() {
        for addr in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.215.14",
            "172.15.255.255",
            "172.32.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "198.17.255.255",
            "198.20.0.1",
            "223.255.255.255",
        ] {
            assert!(!restricted(addr), "{addr} should be allowed");
        }
    }

    #[test]
    fn blocks_local_private_and_special_ipv6() {
        for addr in [
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "100::1",
            "2001::1",
            "2001:db8::1",
            "3fff::1",
            // IPv4 addresses hidden inside IPv6.
            "::ffff:127.0.0.1",
            "::ffff:10.1.2.3",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "2002:c0a8:0101::1",
        ] {
            assert!(restricted(addr), "{addr} should be blocked");
        }
    }

    #[test]
    fn allows_public_ipv6() {
        for addr in [
            "2606:4700:4700::1111",
            "2a00:1450:4001:80b::200e",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:0808:0808::1",
        ] {
            assert!(!restricted(addr), "{addr} should be allowed");
        }
    }

    #[test]
    fn recognises_localhost_names() {
        assert!(is_local_hostname("localhost"));
        assert!(is_local_hostname("LOCALHOST."));
        assert!(is_local_hostname("app.localhost"));
        assert!(!is_local_hostname("localhost.example.com"));
        assert!(!is_local_hostname("example.com"));
    }
}
