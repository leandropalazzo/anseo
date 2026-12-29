//! Guardrails for customer-supplied (BYOK) endpoints: HTTPS only, no
//! credentials, query or fragment, and no address that is not public. Names
//! are resolved on every request and the connection is pinned to the vetted
//! addresses, which defeats DNS rebinding.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use anseo_core::egress;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EndpointError {
    #[error("the endpoint must be an https URL ending in /v1")]
    Shape,
    #[error("the endpoint must not contain credentials, a query string or a fragment")]
    ExtraParts,
    #[error("the endpoint host is not allowed")]
    ForbiddenHost,
    #[error("the endpoint host could not be resolved")]
    Unresolvable,
}

#[async_trait::async_trait]
pub trait HostResolver: Send + Sync {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>>;
}

pub struct SystemResolver;

#[async_trait::async_trait]
impl HostResolver for SystemResolver {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((host, port)).await?.collect())
    }
}

/// A vetted endpoint: the normalized base URL and, for host names, the
/// addresses the connection must use.
#[derive(Debug, Clone)]
pub struct Vetted {
    pub base_url: String,
    pub pin: Option<(String, Vec<SocketAddr>)>,
}

fn forbidden_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    egress::is_forbidden_ip(IpAddr::V4(ip))
        || ip.is_broadcast()
        || ip.is_documentation()
        || (o[0] == 100 && (64..128).contains(&o[1])) // shared address space
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || o[0] >= 240
}

fn forbidden_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let embedded = |a: u16, b: u16| {
        let [w, x] = a.to_be_bytes();
        let [y, z] = b.to_be_bytes();
        Ipv4Addr::new(w, x, y, z)
    };
    if egress::is_forbidden_ip(IpAddr::V6(ip)) {
        return true;
    }
    // IPv4-mapped, IPv4-compatible, NAT64 and 6to4 carry an IPv4 target.
    if s[..5] == [0; 5] && (s[5] == 0xffff || s[5] == 0) {
        return forbidden_v4(embedded(s[6], s[7]));
    }
    if s[0] == 0x64 && s[1] == 0xff9b {
        return s[2] != 0 || forbidden_v4(embedded(s[6], s[7]));
    }
    if s[0] == 0x2002 {
        return forbidden_v4(embedded(s[1], s[2]));
    }
    (s[0] & 0xffc0) == 0xfec0 || (s[0] == 0x2001 && s[1] == 0x0db8)
}

pub fn is_forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => forbidden_v4(v4),
        IpAddr::V6(v6) => forbidden_v6(v6),
    }
}

/// Validate a customer base URL and resolve it. `allow_test_loopback` admits
/// `http://127.0.0.1` for local mock servers only.
pub async fn vet(
    base_url: &str,
    resolver: &dyn HostResolver,
    allow_test_loopback: bool,
) -> Result<Vetted, EndpointError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.len() > 2048 || trimmed.chars().any(char::is_control) {
        return Err(EndpointError::Shape);
    }
    let url = reqwest::Url::parse(trimmed).map_err(|_| EndpointError::Shape)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || trimmed.contains(['@', '?', '#'])
    {
        return Err(EndpointError::ExtraParts);
    }
    let host = url.host_str().ok_or(EndpointError::Shape)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let loopback_exception = allow_test_loopback && host == "127.0.0.1";
    let scheme_ok = url.scheme() == "https" || (loopback_exception && url.scheme() == "http");
    if !scheme_ok || !url.path().ends_with("/v1") {
        return Err(EndpointError::Shape);
    }
    let vetted = |pin| Vetted {
        base_url: trimmed.to_string(),
        pin,
    };
    if loopback_exception {
        return Ok(vetted(None));
    }

    if let Some(ip) = egress::parse_ip_literal(host) {
        return if is_forbidden(ip) {
            Err(EndpointError::ForbiddenHost)
        } else {
            Ok(vetted(None))
        };
    }
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost"
        || !lower.contains('.')
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|s| lower.ends_with(s))
    {
        return Err(EndpointError::ForbiddenHost);
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs = resolver
        .resolve(host, port)
        .await
        .map_err(|_| EndpointError::Unresolvable)?;
    if addrs.is_empty() {
        return Err(EndpointError::Unresolvable);
    }
    // One forbidden address rejects the whole name.
    if addrs.iter().any(|a| is_forbidden(a.ip())) {
        return Err(EndpointError::ForbiddenHost);
    }
    Ok(vetted(Some((host.to_string(), addrs))))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Vec<&'static str>);

    #[async_trait::async_trait]
    impl HostResolver for Fixed {
        async fn resolve(&self, _: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
            Ok(self
                .0
                .iter()
                .map(|a| SocketAddr::new(a.parse().unwrap(), port))
                .collect())
        }
    }

    #[tokio::test]
    async fn accepts_a_public_https_endpoint_and_pins_it() {
        let v = vet(
            "https://llm.customer.example/v1/",
            &Fixed(vec!["93.184.216.34"]),
            false,
        )
        .await
        .unwrap();
        assert_eq!(v.base_url, "https://llm.customer.example/v1");
        assert_eq!(v.pin.unwrap().1[0].to_string(), "93.184.216.34:443");
    }

    #[tokio::test]
    async fn rejects_unsafe_urls_before_any_request() {
        let public = Fixed(vec!["93.184.216.34"]);
        for url in [
            "http://llm.customer.example/v1",
            "https://llm.customer.example/api",
            "https://user:pw@llm.customer.example/v1",
            "https://llm.customer.example/v1?key=1",
            "https://llm.customer.example/v1#f",
            "https://localhost/v1",
            "https://127.0.0.1/v1",
            "https://127.1/v1",
            "https://2130706433/v1",
            "https://10.0.0.5/v1",
            "https://192.168.1.1/v1",
            "https://172.16.0.1/v1",
            "https://100.64.0.1/v1",
            "https://169.254.169.254/v1",
            "https://[::1]/v1",
            "https://[fe80::1]/v1",
            "https://[fd00::1]/v1",
            "https://[::ffff:127.0.0.1]/v1",
            "https://[64:ff9b::a00:1]/v1",
            "https://metadata.google.internal/v1",
            "https://db.flycast.internal/v1",
        ] {
            assert!(vet(url, &public, false).await.is_err(), "{url}");
        }
    }

    #[tokio::test]
    async fn rejects_names_resolving_to_private_addresses() {
        for addr in ["127.0.0.1", "10.1.2.3", "169.254.169.254", "fd00::1"] {
            let err = vet(
                "https://rebind.example.com/v1",
                &Fixed(vec!["93.184.216.34", addr]),
                false,
            )
            .await
            .unwrap_err();
            assert_eq!(err, EndpointError::ForbiddenHost, "{addr}");
        }
    }

    #[tokio::test]
    async fn loopback_exception_is_opt_in_and_narrow() {
        let r = Fixed(vec![]);
        assert!(vet("http://127.0.0.1:9/v1", &r, false).await.is_err());
        assert!(vet("http://127.0.0.1:9/v1", &r, true).await.is_ok());
        assert!(vet("http://10.0.0.1/v1", &r, true).await.is_err());
    }
}
