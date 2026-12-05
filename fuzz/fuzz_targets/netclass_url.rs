//! URL and host classification (SSRF, egress, `is_public_host`, `url_host`) must never
//! panic on any input, including encoded, IPv6-mapped and oversized hosts.
#![no_main]

use ac_engine::netclass::{classify_host, classify_url, is_public_host};
use libfuzzer_sys::fuzz_target;
use url::{Host, Url};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = is_public_host(text);
    if let Ok(url) = Url::parse(text) {
        let _ = classify_url(&url);
        if let Some(host) = url.host() {
            let _ = classify_host(&host);
        }
    }
    if let Ok(host) = Host::parse(text) {
        let borrowed = match &host {
            Host::Domain(d) => Host::Domain(d.as_str()),
            Host::Ipv4(a) => Host::Ipv4(*a),
            Host::Ipv6(a) => Host::Ipv6(*a),
        };
        let _ = classify_host(&borrowed);
    }
});
