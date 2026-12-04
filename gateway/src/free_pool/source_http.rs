//! Source-only HTTP transport. Address policy runs on the connector's DNS path.

use super::is_routable_ip;
use ipnet::Ipv4Net;
use reqwest::{
    dns::{Addrs, Name, Resolve, Resolving},
    Url,
};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

const HTTPS_PORT: u16 = 443;

pub(super) struct SourcePolicy {
    denied: Vec<Ipv4Net>,
    extra_ports: Vec<u16>,
}

impl SourcePolicy {
    pub(super) fn parse(denied: &str, extra_ports: &str) -> Result<Self, &'static str> {
        Ok(Self {
            denied: config_items(denied)
                .map(|item| item.parse().map_err(|_| "invalid FREE_SOURCE_DENY_CIDRS"))
                .collect::<Result<_, _>>()?,
            extra_ports: config_items(extra_ports)
                .map(|item| {
                    item.parse::<u16>()
                        .ok()
                        .filter(|port| *port != 0)
                        .ok_or("invalid FREE_SOURCE_EXTRA_PORTS")
                })
                .collect::<Result<_, _>>()?,
        })
    }

    fn allows(&self, ip: Ipv4Addr) -> bool {
        is_routable_ip(&ip.to_string()) && !self.denied.iter().any(|net| net.contains(&ip))
    }

    pub(super) fn url(&self, input: &str) -> Result<Url, String> {
        let url = Url::parse(input).map_err(|_| "invalid source URL".to_string())?;
        let port = url.port_or_known_default();
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !port.is_some_and(|p| p == HTTPS_PORT || self.extra_ports.contains(&p))
        {
            return Err("source URL violates HTTPS, credentials, fragment or port policy".into());
        }
        // IP literals can bypass reqwest's resolver, so apply the same policy here.
        match url.host_str() {
            Some(host) if host.starts_with('[') => Err("source URL address denied".into()),
            Some(host) if host.parse::<Ipv4Addr>().is_ok_and(|ip| !self.allows(ip)) => {
                Err("source URL address denied".into())
            }
            Some(_) => Ok(url),
            None => Err("source URL has no host".into()),
        }
    }

    pub(super) fn connector_addresses(
        &self,
        answers: impl IntoIterator<Item = SocketAddr>,
    ) -> io::Result<Vec<SocketAddr>> {
        let allowed: Vec<_> = answers
            .into_iter()
            .filter(|addr| match addr.ip() {
                IpAddr::V4(ip) => self.allows(ip),
                IpAddr::V6(_) => false,
            })
            .collect();
        if allowed.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "source DNS returned no approved IPv4 address",
            ));
        }
        Ok(allowed)
    }
}

fn config_items(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
}

struct SourceResolver(Arc<SourcePolicy>);

impl Resolve for SourceResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = Arc::clone(&self.0);
        Box::pin(async move {
            // Return addresses directly to the connector. Keep the hostname in
            // the request URL so normal SNI and certificate checks still apply.
            let answers = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let allowed = policy.connector_addresses(answers)?;
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

#[derive(Clone)]
pub(crate) struct SourceHttpClient {
    client: reqwest::Client,
    policy: Arc<SourcePolicy>,
    #[cfg(test)]
    allow_loopback_fixture: bool,
}

impl SourceHttpClient {
    pub(crate) fn new(
        denied: &str,
        extra_ports: &str,
        timeout: Duration,
    ) -> Result<Self, &'static str> {
        let policy = Arc::new(SourcePolicy::parse(denied, extra_ports)?);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .dns_resolver(Arc::new(SourceResolver(Arc::clone(&policy))))
            .build()
            .map_err(|_| "could not build FreePool source HTTP client")?;
        Ok(Self {
            client,
            policy,
            #[cfg(test)]
            allow_loopback_fixture: false,
        })
    }

    pub(super) fn get(&self, input: &str) -> Result<reqwest::RequestBuilder, String> {
        #[cfg(test)]
        if self.allow_loopback_fixture {
            if let Ok(url) = Url::parse(input) {
                if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
                    return Ok(self.client.get(url));
                }
            }
        }
        Ok(self.client.get(self.policy.url(input)?))
    }

    #[cfg(test)]
    pub(super) fn fixture() -> Self {
        Self {
            allow_loopback_fixture: true,
            ..Self::new("", "", Duration::from_secs(5)).unwrap()
        }
    }
}

/// Stable diagnostics avoid printing feed URLs, headers or query values.
pub(super) fn request_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "source request timed out"
    } else if error.is_connect() {
        "source connection failed"
    } else {
        "source request failed"
    }
    .into()
}
