//! Who may use the web interface: clients on a private network, and pages served from one.

/// Whether `address` is in a private, loopback or link-local IPv4 range.
pub fn is_private_ipv4(address: [u8; 4]) -> bool {
    matches!(
        address,
        [10, ..] | [127, ..] | [192, 168, ..] | [169, 254, ..]
    ) || (address[0] == 172 && (16..=31).contains(&address[1]))
}

/// Host suffixes of local networks.
const LOCAL_SUFFIXES: [&str; 7] = [
    ".local",
    ".lan",
    ".internal",
    ".home",
    ".home.arpa",
    ".localdomain",
    ".localhost",
];

/// Whether `host` (an IPv4 address, an IPv6 address with or without its brackets, or a name) is
/// on the local network: a private, loopback or link-local IPv4 address, a loopback, link-local
/// or unique local IPv6 address (an IPv4-mapped one by its IPv4 address), `localhost`, a name
/// without dots, or a name under a local network suffix.
pub fn is_local_host(host: &str) -> bool {
    let host = host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    let host = host.trim_end_matches('.');
    if let Some(address) = parse_ipv4(host) {
        return is_private_ipv4(address);
    }
    if let Ok(address) = host.parse::<core::net::Ipv6Addr>() {
        if let Some(mapped) = address.to_ipv4_mapped() {
            return is_private_ipv4(mapped.octets());
        }
        let first = address.segments()[0];
        // fe80::/10 link-local, fc00::/7 unique local
        return address.is_loopback() || first & 0xffc0 == 0xfe80 || first & 0xfe00 == 0xfc00;
    }
    let ends_with = |s: &str, suffix: &str| {
        s.len() >= suffix.len() && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
    };
    host.eq_ignore_ascii_case("localhost")
        || (!host.is_empty() && !host.contains('.'))
        || LOCAL_SUFFIXES.iter().any(|suffix| ends_with(host, suffix))
}

/// Whether a request with this `Origin` header comes from a page of a private network: no
/// origin, or an origin whose host is local ([`is_local_host`]).
pub fn is_allowed_origin(origin: Option<&str>) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    let origin = origin.trim();
    if origin.is_empty() || origin == "null" {
        return true;
    }
    let rest = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or("");
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    };
    is_local_host(host)
}

fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut address = [0; 4];
    let mut parts = s.split('.');
    for byte in &mut address {
        *byte = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(address)
}

/// The IPv6 link-local address of the interface with MAC address `mac`: `fe80::/64` and the
/// modified EUI-64 of the MAC (its universal/local bit flipped, `ff:fe` in the middle).
pub fn ipv6_link_local(mac: [u8; 6]) -> [u8; 16] {
    let mut address = [0u8; 16];
    address[0] = 0xfe;
    address[1] = 0x80;
    address[8] = mac[0] ^ 0x02;
    address[9] = mac[1];
    address[10] = mac[2];
    address[11] = 0xff;
    address[12] = 0xfe;
    address[13] = mac[3];
    address[14] = mac[4];
    address[15] = mac[5];
    address
}

/// Pools with a statistics page per user: the stratum host (or a parent domain of it) and the
/// page's address, before the user's address.
const POOL_PAGES: [(&str, &str); 15] = [
    ("public-pool.io", "https://web.public-pool.io/#/app/"),
    ("nerdminer.de", "https://pool.nerdminer.de/#/app/"),
    ("solomining.de", "https://pool.solomining.de/#/app/"),
    ("yourdevice.ch", "https://blitzpool.yourdevice.ch/#/app/"),
    ("ocean.xyz", "https://ocean.xyz/stats/"),
    (
        "pool.noderunners.network",
        "https://noderunners.network/en/pool/user/",
    ),
    ("satoshiradio.nl", "https://pool.satoshiradio.nl/user/"),
    ("solohash.co.uk", "https://solohash.co.uk/user/"),
    (
        "solo.stratum.braiins.com",
        "https://solo.braiins.com/stats/",
    ),
    ("parasite.wtf", "https://parasite.space/user/"),
    ("sololuck.io", "https://sololuck.io/users/"),
    ("solo.nexuspool.io", "https://nexuspool.io/users/"),
    ("pool.mekkalabs.io", "https://mekkalabs.io/pool?address="),
    ("solofury.com", "https://solofury.com/miner/?addr="),
    ("bdl-pool.com", "https://bdl-pool.com/#recompenses/"),
];

/// The address of the pool's statistics page for `stratum_user` (its part before the first
/// dot, the payout address), when the pool of `stratum_host` has one.
pub fn pool_quick_link(stratum_host: &str, stratum_user: &str) -> Option<heapless::String<192>> {
    let user = stratum_user.split('.').next().unwrap_or("");
    let mut host = heapless::String::<128>::new();
    for c in stratum_host.chars() {
        host.push(c.to_ascii_lowercase()).ok()?;
    }
    let mut link = heapless::String::new();
    let under = |domain: &str| {
        host == domain
            || host
                .strip_suffix(domain)
                .is_some_and(|rest| rest.ends_with('.'))
    };
    if let Some((_, page)) = POOL_PAGES.iter().find(|(domain, _)| under(domain)) {
        link.push_str(page).ok()?;
    } else if let Some(label) = host.strip_suffix(".ckpool.org") {
        // solo.ckpool.org, eusolo.ckpool.org, stratum.ckpool.org…
        let solo = label.ends_with("solo") && label.chars().count() <= 6;
        if !(solo || label == "stratum") {
            return None;
        }
        link.push_str("https://stats.ckpool.org/users/").ok()?;
    } else if let Some(prefix) = host.strip_suffix("m45core.com") {
        if !matches!(prefix, "" | "eu." | "tinyminer.") {
            return None;
        }
        core::fmt::write(&mut link, format_args!("https://{prefix}m45core.com/user/")).ok()?;
    } else if under("atlaspool.io") {
        link.push_str("https://atlaspool.io/dashboard.html?wallet=")
            .ok()?;
    } else {
        return None;
    }
    link.push_str(user).ok()?;
    Some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ranges() {
        for a in [
            [10, 1, 2, 3],
            [172, 16, 0, 1],
            [172, 31, 255, 1],
            [192, 168, 4, 1],
            [127, 0, 0, 1],
            [169, 254, 1, 1],
        ] {
            assert!(is_private_ipv4(a), "{a:?}");
        }
        for a in [
            [8, 8, 8, 8],
            [172, 15, 0, 1],
            [172, 32, 0, 1],
            [192, 169, 0, 1],
            [100, 64, 0, 1],
        ] {
            assert!(!is_private_ipv4(a), "{a:?}");
        }
    }

    #[test]
    fn origins() {
        assert!(is_allowed_origin(None));
        assert!(is_allowed_origin(Some("http://192.168.1.42")));
        assert!(is_allowed_origin(Some("http://10.0.0.5:8080")));
        assert!(is_allowed_origin(Some("http://bitaxe")));
        assert!(is_allowed_origin(Some("http://bitaxe.local")));
        assert!(is_allowed_origin(Some("http://miner.home.arpa")));
        assert!(is_allowed_origin(Some("http://localhost:4200")));
        assert!(!is_allowed_origin(Some("https://evil.example")));
        assert!(!is_allowed_origin(Some("http://8.8.8.8")));
        assert!(!is_allowed_origin(Some("http://local.example.com")));
        assert!(is_allowed_origin(Some("http://[fe80::1]")));
        assert!(is_allowed_origin(Some("http://[fe80::1]:8080")));
        // an IPv6 address has no dots, as a local name: told apart
        assert!(!is_allowed_origin(Some("http://[2001:db8::1]")));
    }

    #[test]
    fn local_hosts() {
        for host in [
            "192.168.1.81",
            "10.0.0.5",
            "127.0.0.1",
            "169.254.3.4",
            "::1",
            "[fe80::1]",
            "fe80::8aa6:efff:fed0:9ac4",
            "fd12:3456::1",
            "::ffff:192.168.1.81",
            "bitaxe",
            "pool.local",
            "pool.local.",
            "Pool.LAN",
            "node.home.arpa",
            "pool.localhost",
            "localhost",
        ] {
            assert!(is_local_host(host), "{host}");
        }
        for host in [
            "public-pool.io",
            "8.8.8.8",
            "100.64.0.1",
            "2001:db8::1",
            "[2606:4700::1111]",
            "::ffff:8.8.8.8",
            "local.example.com",
            "",
        ] {
            assert!(!is_local_host(host), "{host}");
        }
    }

    #[test]
    fn pool_quick_links() {
        let user = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4.bitaxe";
        let link = |host| pool_quick_link(host, user).map(|l| l.as_str().to_owned());
        assert_eq!(
            link("public-pool.io").as_deref(),
            Some("https://web.public-pool.io/#/app/bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4")
        );
        assert_eq!(
            link("Mine.Ocean.XYZ").as_deref(),
            Some("https://ocean.xyz/stats/bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4")
        );
        assert_eq!(
            link("eusolo.ckpool.org").as_deref(),
            Some("https://stats.ckpool.org/users/bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4")
        );
        assert_eq!(
            link("stratum.ckpool.org").as_deref(),
            Some("https://stats.ckpool.org/users/bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4")
        );
        assert_eq!(
            link("eu.m45core.com").as_deref(),
            Some("https://eu.m45core.com/user/bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4")
        );
        assert_eq!(link("ckpool.org"), None);
        assert_eq!(link("pool.ckpool.org"), None);
        assert_eq!(link("xm45core.com"), None);
        assert_eq!(link("notpublic-pool.io"), None);
        assert_eq!(link("10.0.2.2"), None);
    }

    #[test]
    fn link_local_of_a_mac() {
        let address =
            core::net::Ipv6Addr::from(ipv6_link_local([0x7c, 0xdf, 0xa1, 0x0b, 0x17, 0xae]));
        assert_eq!(address.to_string(), "fe80::7edf:a1ff:fe0b:17ae");
    }
}
