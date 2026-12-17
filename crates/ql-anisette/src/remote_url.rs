//! Restricts the remote provider to public HTTPS/WSS destinations unless local opt-in is enabled.

use std::io;
use std::net::{IpAddr, SocketAddr};

use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

#[cfg(test)]
pub(super) fn validate_remote_url(raw: &str) -> io::Result<Url> {
    validate_url_with_policy(raw, false)
}

pub(super) fn validate_url_with_policy(raw: &str, allow_custom_local: bool) -> io::Result<Url> {
    let url = Url::parse(raw).map_err(io::Error::other)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(io::Error::other(
            "Anisette server URL must not include credentials, query, or fragment",
        ));
    }
    let Some(host) = url.host_str() else {
        return Err(io::Error::other("Missing Anisette server name"));
    };
    let parsed_ip = host.trim_matches(['[', ']']).parse::<IpAddr>().ok();
    let is_local_dest = is_local_name(host) || parsed_ip.is_some_and(|ip| !is_public(ip));

    if allow_custom_local {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(io::Error::other(
                "Custom Anisette server requires an http:// or https:// URL",
            ));
        }
        if url.scheme() == "http" && !is_local_dest {
            return Err(io::Error::other(
                "Plain HTTP Anisette is permitted only for local or LAN addresses",
            ));
        }
        return Ok(url);
    }

    if url.scheme() != "https" || url.port_or_known_default() != Some(443) {
        return Err(io::Error::other(
            "Anisette requires a public HTTPS server on port 443",
        ));
    }
    if is_local_dest {
        return Err(io::Error::other(
            "Anisette requires a public server address",
        ));
    }
    Ok(url)
}

fn is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    !host.contains(['.', ':'])
        || host.eq_ignore_ascii_case("localhost")
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
}

#[cfg(test)]
pub(super) fn endpoint(base: &str, method: &str) -> io::Result<Url> {
    endpoint_with_policy(base, method, false)
}

pub(super) fn endpoint_with_policy(
    base: &str,
    method: &str,
    allow_custom_local: bool,
) -> io::Result<Url> {
    let mut url = validate_url_with_policy(base, allow_custom_local)?;
    url.path_segments_mut()
        .map_err(|()| io::Error::other("Invalid Anisette server path"))?
        .pop_if_empty()
        .extend(["v3", method]);
    Ok(url)
}

pub(super) struct PublicDns;

impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses = public_addresses(name.as_str(), 0).await?;
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

pub(super) async fn resolve_addresses(
    host: &str,
    port: u16,
    allow_custom_local: bool,
) -> io::Result<Vec<SocketAddr>> {
    if allow_custom_local {
        let addresses: Vec<_> = tokio::net::lookup_host((host, port)).await?.collect();
        if addresses.is_empty() {
            Err(io::Error::other("Anisette server host did not resolve"))
        } else {
            Ok(addresses)
        }
    } else {
        public_addresses(host, port).await
    }
}

pub(super) async fn public_addresses(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let addresses: Vec<_> = tokio::net::lookup_host((host, port))
        .await?
        .filter(|addr| is_public(addr.ip()))
        .collect();
    if addresses.is_empty() {
        Err(io::Error::other(
            "Anisette server did not resolve to a public address",
        ))
    } else {
        Ok(addresses)
    }
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..128).contains(&b))
                && !(a == 192 && b == 0 && c == 0)
                && !(a == 198 && matches!(b, 18 | 19))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000
                && a != 0x2002
                && a != 0x3fff
                && !(a == 0x2001 && (b == 0x0db8 || b < 0x0200))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn policy_accepts_public_tls_and_rejects_local_destinations() {
        assert_eq!(
            endpoint("https://provider.example/api/", "client_info")
                .unwrap()
                .path(),
            "/api/v3/client_info"
        );
        for invalid in [
            "http://provider.example",
            "https://localhost",
            "https://127.0.0.1",
            "https://[::1]",
            "https://10.0.0.1",
            "https://[::ffff:127.0.0.1]",
            "https://provider.example:444",
            "https://name@provider.example",
        ] {
            assert!(validate_remote_url(invalid).is_err());
        }
    }

    #[tokio::test]
    async fn resolver_does_not_return_local_addresses() {
        assert!(public_addresses("localhost", 443).await.is_err());
    }

    #[test]
    fn custom_local_policy_permits_loopback_http_and_lan_urls_only_when_opted_in() {
        for url in [
            "http://127.0.0.1:6969",
            "http://localhost:6969",
            "http://192.168.1.50:6969",
            "https://192.168.1.50:8443",
            "https://ani.sidestore.io",
        ] {
            assert!(validate_url_with_policy(url, true).is_ok(), "{url}");
        }
        for url in [
            "http://127.0.0.1:6969",
            "http://localhost:6969",
            "https://192.168.1.50:8443",
        ] {
            assert!(validate_url_with_policy(url, false).is_err(), "{url}");
        }
        for bad in [
            "http://public.example:80",
            "ftp://127.0.0.1:6969",
            "http://user@127.0.0.1:6969",
            "http://127.0.0.1:6969?q=1",
        ] {
            assert!(validate_url_with_policy(bad, true).is_err(), "{bad}");
        }
    }
}
