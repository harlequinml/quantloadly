//! Restricts the remote provider to public HTTPS/WSS destinations.

use std::io;
use std::net::{IpAddr, SocketAddr};

use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

pub(super) fn validate_remote_url(raw: &str) -> io::Result<Url> {
    let url = Url::parse(raw).map_err(io::Error::other)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(io::Error::other(
            "Anisette requires a public HTTPS server on port 443",
        ));
    }
    match url.host_str() {
        Some(host)
            if host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| !is_public(ip)) =>
        {
            return Err(io::Error::other(
                "Anisette requires a public server address",
            ));
        }
        Some(host) if is_local_name(host) => {
            return Err(io::Error::other("Anisette requires a public server name"));
        }
        None => return Err(io::Error::other("Missing Anisette server name")),
        _ => {}
    }
    Ok(url)
}

fn is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    !host.contains(['.', ':'])
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
}

pub(super) fn endpoint(base: &str, method: &str) -> io::Result<Url> {
    let mut url = validate_remote_url(base)?;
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
}
