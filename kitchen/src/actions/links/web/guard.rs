//! What the Kitchen may fetch (ADR-0008, decision 17): a check of each hop's URL, and a resolver
//! that hands the connection only addresses it checked. An allow rule, not a block list.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;

use laravel::http::client::reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

/// IPv4 ranges of IANA's special-purpose address registry that are not "globally reachable", as
/// ADR-0008 lists them on 2026-12-25. Multicast and the reserved block are with them.
const NOT_GLOBAL_V4: [(Ipv4Addr, u8); 14] = [
    (Ipv4Addr::new(0, 0, 0, 0), 8),
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    (Ipv4Addr::new(192, 88, 99, 0), 24),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    (Ipv4Addr::new(224, 0, 0, 0), 3),
];

/// IPv6 is global unicast only, `2000::/3`, without these ranges of the same registry.
const NOT_GLOBAL_V6: [(Ipv6Addr, u8); 4] = [
    // IETF protocol assignments, Teredo (`2001::/32`) among them.
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23),
    (Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
];

const GLOBAL_UNICAST_V6: (Ipv6Addr, u8) = (Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3);

/// Names that are never a public web page, each with everything under it.
const PRIVATE_SUFFIXES: [&str; 5] = ["ts.net", "internal", "local", "localhost", "home.arpa"];

fn in_v4(ip: Ipv4Addr, (net, bits): (Ipv4Addr, u8)) -> bool {
    let mask = u32::MAX << (32 - u32::from(bits));
    u32::from(ip) & mask == u32::from(net) & mask
}

fn in_v6(ip: Ipv6Addr, (net, bits): (Ipv6Addr, u8)) -> bool {
    let mask = u128::MAX << (128 - u32::from(bits));
    u128::from(ip) & mask == u128::from(net) & mask
}

/// Whether `ip` is a globally reachable unicast address. Every form that embeds an IPv4 address
/// (`::/96`, `::ffff:0:0/96`, `64:ff9b::/96`, `64:ff9b:1::/48`) is outside `2000::/3`.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !NOT_GLOBAL_V4.iter().any(|range| in_v4(ip, *range)),
        IpAddr::V6(ip) => in_v6(ip, GLOBAL_UNICAST_V6) && !NOT_GLOBAL_V6.iter().any(|range| in_v6(ip, *range)),
    }
}

/// The NAT64 prefixes the network's DNS64 shows: the answers for `ipv4only.arpa` (RFC 7050) hold
/// 192.0.0.170 or 192.0.0.171 at one of RFC 6052's places.
fn nat64_prefixes(answers: &[IpAddr]) -> Vec<(Ipv6Addr, u8)> {
    let mut prefixes = Vec::new();
    for answer in answers {
        let IpAddr::V6(v6) = answer else { continue };
        let octets = v6.octets();
        // The IPv4 bytes' places for each prefix length, byte 8 skipped.
        for (bits, at) in [
            (32, [4, 5, 6, 7]),
            (40, [5, 6, 7, 9]),
            (48, [6, 7, 9, 10]),
            (56, [7, 9, 10, 11]),
            (64, [9, 10, 11, 12]),
            (96, [12, 13, 14, 15]),
        ] {
            let held = at.map(|i| octets[i]);
            if held == [192, 0, 0, 170] || held == [192, 0, 0, 171] {
                prefixes.push((*v6, bits));
            }
        }
    }

    prefixes
}

/// Whether the hop at `url` may be asked: `http` or `https` on the scheme's own port, no userinfo,
/// and a name, not an address, that is not the Kitchen's own or under `refused_domains` or the
/// private suffixes. It also removes the name's trailing dot, so what is checked is what is sent.
pub fn check_url(url: &mut Url, refused_domains: &[String]) -> bool {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    // `url` has applied IDNA UTS-46 and read every form of an IPv4 literal as one.
    let Some(Host::Domain(host)) = url.host() else {
        return false;
    };
    let name = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if name.ends_with('.') || !name.contains('.') {
        return false;
    }
    let under = |suffix: &str| name == suffix || name.strip_suffix(suffix).is_some_and(|rest| rest.ends_with('.'));
    if PRIVATE_SUFFIXES.iter().any(|suffix| under(suffix))
        || refused_domains.iter().any(|domain| under(&domain.to_ascii_lowercase()))
    {
        return false;
    }

    url.set_host(Some(&name)).is_ok() && matches!(url.host(), Some(Host::Domain(_)))
}

/// A name's addresses, each with the port to connect to, or 0 for the scheme's own.
pub type Answers = Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send>>;
pub type Lookup = Arc<dyn Fn(String) -> Answers + Send + Sync>;

/// The system's resolver.
pub fn system_lookup() -> Lookup {
    Arc::new(|name| Box::pin(async move { Ok(tokio::net::lookup_host((name.as_str(), 0)).await?.collect()) }))
}

/// The addresses that are refused beyond the rule, from `KITCHEN_FETCH_DENY`: the Incus host's and
/// the Kitchen's own public ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Denied(Vec<IpAddr>);

impl Denied {
    /// A comma-separated list of addresses. A zone (`%eth0`) and brackets are dropped. An entry
    /// that is no address is returned as the error: the guard then fetches nothing.
    pub fn parse(list: &str) -> Result<Self, String> {
        list.split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let bare = entry.trim_start_matches('[').trim_end_matches(']');
                let bare = bare.split('%').next().unwrap_or(bare);
                bare.parse::<IpAddr>()
                    .map(|ip| ip.to_canonical())
                    .map_err(|_| entry.to_owned())
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn addresses(&self) -> &[IpAddr] {
        &self.0
    }
}

/// The name has an address the Kitchen does not connect to.
#[derive(Debug, thiserror::Error)]
#[error("the name has an address that is not public")]
pub struct Blocked;

/// The resolver of the Kitchen's page client: every answer must pass, and only checked addresses
/// go back, so the check and the connection are one step (no rebinding).
pub struct Guard {
    pub lookup: Lookup,
    pub denied: Denied,
    /// Addresses a test's local server listens on. Empty outside tests.
    pub also_allowed: Vec<IpAddr>,
}

impl Guard {
    pub async fn checked(&self, name: &str) -> Result<Vec<SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
        let answers = (self.lookup)(name.to_owned()).await?;
        // `None`: the probe failed, so no IPv6 answer can be told from a NAT64 one.
        let nat64 = if answers.iter().any(|a| a.is_ipv6()) {
            (self.lookup)("ipv4only.arpa".to_owned())
                .await
                .ok()
                .map(|probe| nat64_prefixes(&probe.iter().map(SocketAddr::ip).collect::<Vec<_>>()))
        } else {
            Some(Vec::new())
        };
        let passes = |ip: IpAddr| {
            !self.denied.0.contains(&ip.to_canonical())
                && (self.also_allowed.contains(&ip)
                    || is_public(ip)
                        && match ip {
                            IpAddr::V4(_) => true,
                            IpAddr::V6(v6) => nat64
                                .as_ref()
                                .is_some_and(|found| !found.iter().any(|prefix| in_v6(v6, *prefix))),
                        })
        };
        if answers.is_empty() || !answers.iter().all(|answer| passes(answer.ip())) {
            return Err(Box::new(Blocked));
        }

        Ok(answers)
    }
}

/// [`Guard`] as reqwest takes it. It reads the guard at each resolution.
pub struct Resolver(pub Arc<dyn Fn() -> Arc<Guard> + Send + Sync>);

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let guard = (self.0)();
        Box::pin(async move {
            let checked = guard.checked(name.as_str()).await?;
            Ok(Box::new(checked.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn every_special_range_is_refused_from_its_first_to_its_last_address() {
        for (first, last) in [
            ("0.0.0.0", "0.255.255.255"),
            ("10.0.0.0", "10.255.255.255"),
            ("100.64.0.0", "100.127.255.255"),
            ("127.0.0.0", "127.255.255.255"),
            ("169.254.0.0", "169.254.255.255"),
            ("172.16.0.0", "172.31.255.255"),
            ("192.0.0.0", "192.0.0.255"),
            ("192.0.2.0", "192.0.2.255"),
            ("192.88.99.0", "192.88.99.255"),
            ("192.168.0.0", "192.168.255.255"),
            ("198.18.0.0", "198.19.255.255"),
            ("198.51.100.0", "198.51.100.255"),
            ("203.0.113.0", "203.0.113.255"),
            ("224.0.0.0", "239.255.255.255"),
            ("240.0.0.0", "255.255.255.255"),
            ("2001::", "2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff"),
            ("2001:db8::", "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff"),
            ("2002::", "2002:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            ("3fff::", "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff"),
        ] {
            assert!(!is_public(ip(first)), "{first}");
            assert!(!is_public(ip(last)), "{last}");
        }
        for outside in [
            "::",
            "::1",
            "::8.8.8.8",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "64:ff9b:1::808:808",
            "100::1",
            "4000::1",
            "5f00::1",
            "fc00::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(ip(outside)), "{outside}");
        }
    }

    #[test]
    fn the_neighbours_of_the_ranges_are_public() {
        for public in [
            "1.0.0.0",
            "8.8.8.8",
            "9.255.255.255",
            "11.0.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "128.0.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.0",
            "192.169.0.0",
            "198.17.255.255",
            "198.20.0.0",
            "223.255.255.255",
            "2000::1",
            "2001:200::1",
            "2001:db9::1",
            "2003::1",
            "2606:4700::1111",
            "3ffe::1",
        ] {
            assert!(is_public(ip(public)), "{public}");
        }
    }

    fn hop(text: &str) -> Option<String> {
        let mut url = Url::parse(text).ok()?;
        let domains = vec!["kitchen.example.dev".to_owned(), "boxes.example.dev".to_owned()];
        check_url(&mut url, &domains).then(|| url.to_string())
    }

    #[test]
    fn a_hop_is_a_public_name_on_the_schemes_port() {
        for text in [
            "http://127.0.0.1/",
            "http://2130706433/",
            "http://0177.0.0.1/",
            "http://0x7f.0.0.1/",
            "http://127.1/",
            "http://127.0.0.1./",
            "http://%31%32%37.0.0.1/",
            "http://①②⑦.0.0.1/",
            "http://[::1]/",
            "http://[2606:4700::1111]/",
            "http://8.8.8.8/",
            "http://localhost/",
            "http://a.localhost/",
            "http://intranet/",
            "http://box.tail1234.ts.net/",
            "http://db.internal./",
            "http://printer.local/",
            "http://router.home.arpa/",
            "http://KITCHEN.example.dev/",
            "http://alice-1.boxes.example.dev/",
            "http://example.com:8080/",
            "https://example.com:80/",
            "http://user@example.com/",
            "http://:pw@example.com/",
            "ftp://example.com/",
            "file:///etc/passwd",
            "http://example.com../",
        ] {
            assert_eq!(hop(text), None, "{text}");
        }
        assert_eq!(hop("http://Example.COM./a").as_deref(), Some("http://example.com/a"));
        assert_eq!(hop("https://example.com:443/").as_deref(), Some("https://example.com/"));
        assert_eq!(
            hop("https://bücher.example/").as_deref(),
            Some("https://xn--bcher-kva.example/")
        );
        assert!(hop("https://notlocalhost.example.dev/").is_some());
    }

    fn guard(answers: &[&str], nat64: &[&str], denied: &str) -> Guard {
        let answers: Vec<SocketAddr> = answers.iter().map(|a| SocketAddr::new(ip(a), 0)).collect();
        let probe: Vec<SocketAddr> = nat64.iter().map(|a| SocketAddr::new(ip(a), 0)).collect();
        Guard {
            lookup: Arc::new(move |name| {
                let found = if name == "ipv4only.arpa" {
                    probe.clone()
                } else {
                    answers.clone()
                };
                Box::pin(async move { Ok(found) })
            }),
            denied: Denied::parse(denied).unwrap(),
            also_allowed: Vec::new(),
        }
    }

    #[tokio::test]
    async fn every_answer_must_pass_and_only_those_go_back() {
        let ok = guard(&["93.184.216.34", "2606:4700::1111"], &[], "")
            .checked("a.example")
            .await;
        assert_eq!(ok.unwrap().len(), 2);
        for answers in [
            &[][..],
            &["93.184.216.34", "10.0.0.1"],
            &["10.0.0.1", "93.184.216.34"],
            &["2606:4700::1111", "::1"],
            &["93.184.216.34", "::ffff:127.0.0.1"],
        ] {
            assert!(
                guard(answers, &[], "").checked("a.example").await.is_err(),
                "{answers:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_denied_address_and_the_networks_nat64_prefix_are_refused() {
        let denied = "93.184.216.34, [2606:4700::1111]";
        for answer in ["93.184.216.34", "2606:4700:0:0::1111"] {
            assert!(
                guard(&[answer], &[], denied).checked("a.example").await.is_err(),
                "{answer}"
            );
        }
        assert!(
            guard(&["93.184.216.35"], &[], denied)
                .checked("a.example")
                .await
                .is_ok()
        );
        // A DNS64 with a global prefix of its own: 2a00:1:2:3::/96.
        let nat64 = ["2a00:1:2:3::c000:aa"];
        let refused = guard(&["2a00:1:2:3::a00:1"], &nat64, "").checked("a.example").await;
        assert!(refused.is_err());
        assert!(guard(&["2a00:1:2:4::1"], &nat64, "").checked("a.example").await.is_ok());
    }

    #[tokio::test]
    async fn a_failed_nat64_probe_refuses_ipv6_answers() {
        let probe_fails = |answers: &[&str]| {
            let mut guard = guard(answers, &[], "");
            let found = guard.lookup.clone();
            guard.lookup = Arc::new(move |name| {
                if name == "ipv4only.arpa" {
                    Box::pin(async { Err(std::io::Error::other("no resolver")) })
                } else {
                    found(name)
                }
            });
            guard
        };
        let v6 = probe_fails(&["2606:4700::1111"]).checked("a.example").await;
        assert!(v6.is_err());
        assert!(probe_fails(&["93.184.216.34"]).checked("a.example").await.is_ok());
    }

    #[test]
    fn a_deny_list_that_does_not_parse_is_an_error() {
        assert_eq!(Denied::parse("1.2.3.4,nope"), Err("nope".to_owned()));
        assert_eq!(Denied::parse("").unwrap(), Denied::default());
        assert_eq!(Denied::parse("fe80::1%eth0").unwrap().addresses(), [ip("fe80::1")]);
    }
}
