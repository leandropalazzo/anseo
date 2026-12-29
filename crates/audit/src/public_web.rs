//! Fetching for crawls requested by untrusted callers (Story 70.3).
//!
//! Only `http` and `https` URLs on public addresses are fetched. Every
//! redirect hop is checked, host names resolve only to public addresses, and
//! the connection uses the addresses that were checked.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

use crate::AuditError;

const MAX_REDIRECTS: usize = 5;
/// Largest page body read from a public site.
pub(crate) const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct PublicWeb {
    client: reqwest::Client,
    /// A loopback server tests may reach.
    #[cfg(test)]
    allowed: Option<SocketAddr>,
}

impl PublicWeb {
    pub(crate) fn new(timeout: Duration) -> Self {
        Self::build(
            timeout,
            #[cfg(test)]
            None,
        )
    }

    fn build(timeout: Duration, #[cfg(test)] allowed: Option<SocketAddr>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .user_agent("anseo-audit/0.6")
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .dns_resolver(Arc::new(PublicResolver))
            .build()
            .expect("reqwest client builder");
        Self {
            client,
            #[cfg(test)]
            allowed,
        }
    }

    /// Sends a GET, following redirects only to vetted public URLs.
    pub(crate) async fn get(&self, mut url: Url) -> Result<reqwest::Response, AuditError> {
        let target = url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            self.check(&url)?;
            let response = self
                .client
                .get(url.clone())
                .send()
                .await
                .map_err(|source| AuditError::Fetch {
                    url: url.to_string(),
                    source,
                })?;
            if !response.status().is_redirection() {
                return Ok(response);
            }
            let Some(location) = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(response);
            };
            url = url
                .join(location)
                .map_err(|_| AuditError::ForbiddenTarget(location.to_string()))?;
        }
        Err(AuditError::TooManyRedirects(target))
    }

    fn check(&self, url: &Url) -> Result<(), AuditError> {
        #[cfg(test)]
        if let (Some(allowed), Some(Host::Ipv4(ip))) = (self.allowed, url.host()) {
            if IpAddr::V4(ip) == allowed.ip() && url.port_or_known_default() == Some(allowed.port())
            {
                return Ok(());
            }
        }
        check_url(url)
    }
}

/// Reads at most [`MAX_BODY_BYTES`] of a response body.
pub(crate) async fn read_body(mut response: reqwest::Response) -> Result<String, AuditError> {
    let url = response.url().to_string();
    if response
        .content_length()
        .is_some_and(|len| len > MAX_BODY_BYTES as u64)
    {
        return Err(AuditError::TooLarge(url));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|source| AuditError::Fetch {
        url: url.clone(),
        source,
    })? {
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(AuditError::TooLarge(url));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Whether `url` is an `http` or `https` URL without credentials whose host is
/// not a non-public address literal. Host names are checked when resolved.
pub fn check_url(url: &Url) -> Result<(), AuditError> {
    let forbidden = || AuditError::ForbiddenTarget(url.to_string());
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(forbidden());
    }
    match url.host() {
        Some(Host::Ipv4(ip)) if is_public_ip(IpAddr::V4(ip)) => Ok(()),
        Some(Host::Ipv6(ip)) if is_public_ip(IpAddr::V6(ip)) => Ok(()),
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            let internal = !name.contains('.')
                || [".localhost", ".local", ".internal", ".home.arpa"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix));
            if internal {
                Err(forbidden())
            } else {
                Ok(())
            }
        }
        _ => Err(forbidden()),
    }
}

/// Whether `ip` is a globally routable unicast address.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        // Shared address space (carrier-grade NAT).
        || (a == 100 && (64..128).contains(&b))
        // IETF protocol assignments.
        || (a == 192 && b == 0 && c == 0)
        // 6to4 relay anycast.
        || (a == 192 && b == 88 && c == 99)
        // Benchmarking.
        || (a == 198 && (b == 18 || b == 19))
        // Reserved.
        || a >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let s = ip.segments();
    // Only global unicast 2000::/3 is public.
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    // IETF protocol assignments (including Teredo), documentation, 6to4.
    !((s[0] == 0x2001 && (s[1] < 0x0200 || s[1] == 0x0db8))
        || s[0] == 0x2002
        || (s[0] == 0x3fff && s[1] < 0x1000))
}

struct PublicResolver;

impl Resolve for PublicResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if addrs.is_empty() || addrs.iter().any(|a| !is_public_ip(a.ip())) {
                return Err(format!("`{host}` does not resolve to public addresses").into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn only_public_addresses_are_allowed() {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "fc00::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "2002:7f00:1::",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn only_public_web_urls_are_allowed() {
        for url in [
            "file:///etc/passwd",
            "ftp://example.com/",
            "http://127.0.0.1/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://[::1]/",
            "http://[::ffff:169.254.169.254]/",
            "http://localhost/",
            "http://api.localhost/",
            "http://metadata.google.internal/",
            "http://intranet/",
            "https://user:pass@example.com/",
        ] {
            assert!(check_url(&Url::parse(url).unwrap()).is_err(), "{url}");
        }
        assert!(check_url(&Url::parse("https://example.com/docs").unwrap()).is_ok());
    }

    #[tokio::test]
    async fn the_resolver_refuses_internal_addresses() {
        let name: Name = "localhost".parse().unwrap();
        assert!(PublicResolver.resolve(name).await.is_err());
    }

    async fn serve(response: String) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        addr
    }

    #[tokio::test]
    async fn redirects_to_internal_addresses_are_refused() {
        let addr = serve(
            "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_string(),
        )
        .await;
        let web = PublicWeb::build(Duration::from_secs(5), Some(addr));
        let result = web
            .get(Url::parse(&format!("http://{addr}/")).unwrap())
            .await;
        assert!(
            matches!(result, Err(AuditError::ForbiddenTarget(_))),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn redirect_loops_end() {
        let addr = serve(
            "HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_string(),
        )
        .await;
        let web = PublicWeb::build(Duration::from_secs(5), Some(addr));
        let result = web
            .get(Url::parse(&format!("http://{addr}/")).unwrap())
            .await;
        assert!(
            matches!(result, Err(AuditError::TooManyRedirects(_))),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn oversized_bodies_are_refused() {
        let addr = serve(format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_BODY_BYTES + 1
        ))
        .await;
        let web = PublicWeb::build(Duration::from_secs(5), Some(addr));
        let response = web
            .get(Url::parse(&format!("http://{addr}/")).unwrap())
            .await
            .unwrap();
        assert!(matches!(
            read_body(response).await,
            Err(AuditError::TooLarge(_))
        ));
    }
}
