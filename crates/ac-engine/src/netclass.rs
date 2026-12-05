//! Network classes of URL hosts (plan §9.1 EgressGuard, §10 #14): what an SSRF check
//! needs to know about a literal host. DNS is not consulted here (see the `resolve`
//! option, E09-EN02-T04).
//!
//! The WHATWG parser in `url` already folds decimal (`2130706433`), octal and hex
//! (`0x7f.0.0.1`) IPv4 spellings into addresses, so classification only sees
//! canonical forms.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

/// Where a host points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostClass {
    /// The public internet (or a domain name, unresolved).
    Public,
    /// `127.0.0.0/8`, `::1`.
    Loopback,
    /// RFC 1918.
    Private,
    /// `169.254.0.0/16`, `fe80::/10`.
    LinkLocal,
    /// `100.64.0.0/10` (carrier-grade NAT).
    Cgnat,
    /// `0.0.0.0/8`, `::`.
    Unspecified,
    /// `224.0.0.0/4`, `ff00::/8`.
    Multicast,
    /// `255.255.255.255`.
    Broadcast,
    /// `fc00::/7`.
    UniqueLocal,
    /// Cloud instance metadata (`169.254.169.254`, `fd00:ec2::254`,
    /// `metadata.google.internal`).
    Metadata,
    /// `localhost`, `*.localhost`.
    LocalName,
    /// Reserved, documentation and benchmarking ranges.
    Reserved,
}

impl HostClass {
    /// A short name for messages.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Loopback => "loopback",
            Self::Private => "private",
            Self::LinkLocal => "link-local",
            Self::Cgnat => "carrier-grade NAT",
            Self::Unspecified => "unspecified",
            Self::Multicast => "multicast",
            Self::Broadcast => "broadcast",
            Self::UniqueLocal => "unique-local",
            Self::Metadata => "cloud metadata",
            Self::LocalName => "local name",
            Self::Reserved => "reserved",
        }
    }
}

const METADATA_V4: Ipv4Addr = Ipv4Addr::new(169, 254, 169, 254);
const METADATA_V6: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);

/// The class of an IPv4 address.
pub fn classify_v4(ip: Ipv4Addr) -> HostClass {
    let [a, b, c, _] = ip.octets();
    if ip == METADATA_V4 {
        HostClass::Metadata
    } else if a == 0 {
        HostClass::Unspecified
    } else if a == 127 {
        HostClass::Loopback
    } else if a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) {
        HostClass::Private
    } else if a == 169 && b == 254 {
        HostClass::LinkLocal
    } else if a == 100 && (64..=127).contains(&b) {
        HostClass::Cgnat
    } else if ip.is_broadcast() {
        HostClass::Broadcast
    } else if (224..=239).contains(&a) {
        HostClass::Multicast
    } else if a >= 240
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
    {
        HostClass::Reserved
    } else {
        HostClass::Public
    }
}

/// The class of an IPv6 address; IPv4-mapped (`::ffff:a.b.c.d`), IPv4-compatible and
/// NAT64 (`64:ff9b::/96`) addresses are classified by their embedded IPv4.
pub fn classify_v6(ip: Ipv6Addr) -> HostClass {
    if ip == METADATA_V6 {
        return HostClass::Metadata;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return classify_v4(v4);
    }
    let seg = ip.segments();
    if seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] || (seg[..6] == [0; 6] && seg[6] != 0) {
        let [hi, lo] = [seg[6], seg[7]];
        return classify_v4(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
    }
    if ip.is_unspecified() {
        HostClass::Unspecified
    } else if ip.is_loopback() {
        HostClass::Loopback
    } else if seg[0] & 0xffc0 == 0xfe80 {
        HostClass::LinkLocal
    } else if seg[0] & 0xfe00 == 0xfc00 {
        HostClass::UniqueLocal
    } else if seg[0] & 0xff00 == 0xff00 {
        HostClass::Multicast
    } else if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        HostClass::Reserved
    } else {
        HostClass::Public
    }
}

/// The class of an address.
pub fn classify_ip(ip: IpAddr) -> HostClass {
    match ip {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => classify_v6(v6),
    }
}

/// The class of a parsed URL host. Domain names are `Public` unless they are local
/// names or a known metadata name.
pub fn classify_host(host: &Host<&str>) -> HostClass {
    match host {
        Host::Ipv4(v4) => classify_v4(*v4),
        Host::Ipv6(v6) => classify_v6(*v6),
        Host::Domain(name) => {
            // Non-special schemes (`gopher:`, `redis:`) keep the host opaque: re-parse it
            // with the HTTP rules so IP literals in any spelling are recognised.
            let literal = if name.contains(':') && !name.starts_with('[') {
                format!("http://[{name}]/")
            } else {
                format!("http://{name}/")
            };
            if let Ok(url) = Url::parse(&literal) {
                match url.host() {
                    Some(Host::Ipv4(v4)) => return classify_v4(v4),
                    Some(Host::Ipv6(v6)) => return classify_v6(v6),
                    _ => {}
                }
            }
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            if name == "localhost" || name.ends_with(".localhost") {
                HostClass::LocalName
            } else if name == "metadata.google.internal" || name == "metadata" {
                HostClass::Metadata
            } else {
                HostClass::Public
            }
        }
    }
}

/// The class of `url`'s host; `None` when it has none (`mailto:`, `file:///x`).
pub fn classify_url(url: &Url) -> Option<HostClass> {
    url.host().map(|host| classify_host(&host))
}

/// Whether `host` (a host name or address literal, as in a URL) is public.
pub fn is_public_host(host: &str) -> bool {
    let wrapped = if host.contains(':') && !host.starts_with('[') {
        format!("http://[{host}]/")
    } else {
        format!("http://{host}/")
    };
    Url::parse(&wrapped)
        .ok()
        .and_then(|url| classify_url(&url))
        .is_some_and(|class| class == HostClass::Public)
}
