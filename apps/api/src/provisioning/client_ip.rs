//! Which address the per-IP provisioning limit is keyed on.
//!
//! The `apps/web` BFF calls this API server to server, so the peer address is
//! often the BFF's. Keying on it would give every user one shared bucket, so:
//!
//! * a forwarded-address header is read only from a configured trusted proxy,
//!   and a trusted proxy's own address is never the key;
//! * without that configuration, only a publicly routable peer is used. A
//!   loopback or private peer is a proxy or a co-located BFF, not a client.
//!
//! `None` means there is no trustworthy client address, and only the per-user
//! limit applies.

use std::net::{IpAddr, Ipv6Addr};

use axum::http::{HeaderMap, HeaderName};

/// Header the trusted proxy or BFF sets to the client address.
pub const CLIENT_IP_HEADER_ENV: &str = "ANSEO_CLIENT_IP_HEADER";
/// Comma-separated addresses or CIDR ranges allowed to set that header.
pub const TRUSTED_PROXIES_ENV: &str = "ANSEO_TRUSTED_PROXIES";

#[derive(Debug, Clone, Copy)]
struct Network {
    address: IpAddr,
    prefix: u8,
}

impl Network {
    fn parse(raw: &str) -> Option<Self> {
        let (address, prefix) = match raw.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix.parse::<u8>().ok()?)),
            None => (raw, None),
        };
        let address: IpAddr = address.parse().ok()?;
        let width = if address.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(width);
        // A /0 would trust every caller to name its own address.
        (1..=width)
            .contains(&prefix)
            .then_some(Self { address, prefix })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self.address, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let shift = 32 - u32::from(self.prefix);
                u32::from(net) >> shift == u32::from(ip) >> shift
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let shift = 128 - u32::from(self.prefix);
                u128::from(net) >> shift == u128::from(ip) >> shift
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClientIpPolicy {
    header: Option<HeaderName>,
    trusted: Vec<Network>,
}

impl ClientIpPolicy {
    /// Read `header` from the peers in `proxies`. Both are needed, or neither.
    pub fn new(header: Option<&str>, proxies: Option<&str>) -> Result<Self, String> {
        let header = header.map(str::trim).filter(|v| !v.is_empty());
        let proxies = proxies.map(str::trim).filter(|v| !v.is_empty());
        let (header, proxies) = match (header, proxies) {
            (None, None) => return Ok(Self::default()),
            (Some(header), Some(proxies)) => (header, proxies),
            _ => {
                return Err(format!(
                    "{CLIENT_IP_HEADER_ENV} and {TRUSTED_PROXIES_ENV} must be set together"
                ))
            }
        };
        let header = header
            .parse::<HeaderName>()
            .map_err(|_| format!("{CLIENT_IP_HEADER_ENV} is not a header name"))?;
        let trusted = proxies
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| {
                Network::parse(v)
                    .ok_or_else(|| format!("{TRUSTED_PROXIES_ENV}: `{v}` is not an address range"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            header: Some(header),
            trusted,
        })
    }

    pub fn from_env() -> Result<Self, String> {
        Self::new(
            std::env::var(CLIENT_IP_HEADER_ENV).ok().as_deref(),
            std::env::var(TRUSTED_PROXIES_ENV).ok().as_deref(),
        )
    }

    fn trusts(&self, ip: IpAddr) -> bool {
        self.trusted.iter().any(|n| n.contains(ip))
    }

    /// The client address to limit on, if one can be trusted.
    pub fn client_ip(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
        let peer = peer?.to_canonical();
        if self.trusts(peer) {
            // The rightmost entry that is not itself a trusted proxy: entries
            // further left are whatever the caller sent.
            let header = self.header.as_ref()?;
            for value in headers.get_all(header).iter().rev() {
                for entry in value.to_str().ok()?.rsplit(',') {
                    let ip = entry.trim().parse::<IpAddr>().ok()?.to_canonical();
                    if !self.trusts(ip) {
                        return Some(ip);
                    }
                }
            }
            return None;
        }
        is_public(peer).then_some(peer)
    }
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || (a == 100 && (64..128).contains(&b)))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6 == Ipv6Addr::UNSPECIFIED
                || first & 0xfe00 == 0xfc00
                || first & 0xffc0 == 0xfe80)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(raw: &str) -> IpAddr {
        raw.parse().unwrap()
    }

    fn headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-client-ip", value.parse().unwrap());
        headers
    }

    #[test]
    fn unconfigured_uses_only_a_public_peer_and_ignores_headers() {
        let policy = ClientIpPolicy::default();
        let spoofed = headers("198.51.100.9");
        assert_eq!(
            policy.client_ip(Some(ip("203.0.113.5")), &spoofed),
            Some(ip("203.0.113.5"))
        );
        for internal in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.1",
            "100.64.0.1",
            "::1",
            "fdaa::3",
            "::ffff:10.0.0.1",
        ] {
            assert_eq!(
                policy.client_ip(Some(ip(internal)), &spoofed),
                None,
                "{internal}"
            );
        }
        assert_eq!(policy.client_ip(None, &spoofed), None);
    }

    #[test]
    fn a_trusted_proxy_names_the_client_and_is_never_the_key() {
        let policy =
            ClientIpPolicy::new(Some("x-client-ip"), Some("10.0.0.0/8, 203.0.113.5")).unwrap();
        let proxy = Some(ip("10.0.0.2"));
        assert_eq!(
            policy.client_ip(proxy, &headers("192.0.2.1, 198.51.100.7, 10.0.0.9")),
            Some(ip("198.51.100.7"))
        );
        // A public BFF without the header is not the client either.
        assert_eq!(
            policy.client_ip(Some(ip("203.0.113.5")), &HeaderMap::new()),
            None
        );
        assert_eq!(policy.client_ip(proxy, &headers("not-an-address")), None);
        // An untrusted caller cannot name its own address.
        assert_eq!(
            policy.client_ip(Some(ip("198.51.100.200")), &headers("192.0.2.1")),
            Some(ip("198.51.100.200"))
        );
    }

    #[test]
    fn half_or_unsafe_configuration_is_an_error() {
        assert!(ClientIpPolicy::new(Some("x-client-ip"), None).is_err());
        assert!(ClientIpPolicy::new(None, Some("10.0.0.1")).is_err());
        assert!(ClientIpPolicy::new(Some("x-client-ip"), Some("0.0.0.0/0")).is_err());
        assert!(ClientIpPolicy::new(Some("x-client-ip"), Some("10.0.0.0/33")).is_err());
    }
}
