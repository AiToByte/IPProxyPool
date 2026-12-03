//! Stable metadata for free-proxy sources.
//!
//! The legacy environment variables remain the compatibility path.  This module
//! describes the opt-in catalog used by newly onboarded sources.  Source IDs are
//! deliberately independent from endpoint URLs and list positions so that a
//! mirror change does not silently rename metrics or provider identities.

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

/// Maximum length of a source ID used in logs, metrics and administrative views.
pub const SOURCE_ID_MAX_LEN: usize = 64;

/// Stable source identity.  It is not derived from a URL or array position.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(String);

impl SourceId {
    /// Parse a bounded, label-safe source identifier.
    pub fn parse(value: &str) -> Result<Self, SourceConfigError> {
        if value.is_empty() || value.len() > SOURCE_ID_MAX_LEN {
            return Err(SourceConfigError::InvalidId(value.to_string()));
        }
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(SourceConfigError::InvalidId(value.to_string()));
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Parser family for an opt-in source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Text,
    Uri,
    Json,
    HtmlTable,
}

/// Protocol declared by the endpoint contract.  It is never guessed from an
/// arbitrary URL when a catalog entry has an explicit value.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolHint {
    Http,
    Https,
    Socks4,
    Socks5,
    Mixed,
}

/// A validated source definition.  The constructor remains fallible so config
/// errors are reported before any network request is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpec {
    pub id: SourceId,
    pub publisher: String,
    pub endpoint: String,
    pub kind: SourceKind,
    pub protocol: ProtocolHint,
    pub enabled: bool,
    pub priority: u16,
    pub refresh_interval: Duration,
}

impl SourceSpec {
    pub fn new(
        id: impl AsRef<str>,
        publisher: impl Into<String>,
        endpoint: impl Into<String>,
        kind: SourceKind,
        protocol: ProtocolHint,
    ) -> Result<Self, SourceConfigError> {
        let id = SourceId::parse(id.as_ref())?;
        let endpoint = endpoint.into();
        let url = reqwest::Url::parse(&endpoint)
            .map_err(|_| SourceConfigError::InvalidEndpoint(endpoint.clone()))?;
        if url.scheme() != "https" || url.host().is_none() {
            return Err(SourceConfigError::InvalidEndpoint(endpoint));
        }
        Ok(Self {
            id,
            publisher: publisher.into(),
            endpoint,
            kind,
            protocol,
            enabled: false,
            priority: 100,
            refresh_interval: Duration::from_secs(600),
        })
    }
}

/// Validated collection of source definitions.
#[derive(Debug, Clone)]
pub struct SourceCatalog {
    sources: Vec<SourceSpec>,
}

impl SourceCatalog {
    pub fn new(sources: Vec<SourceSpec>) -> Result<Self, SourceConfigError> {
        let mut ids = HashSet::with_capacity(sources.len());
        for source in &sources {
            let endpoint = reqwest::Url::parse(&source.endpoint)
                .map_err(|_| SourceConfigError::InvalidEndpoint(source.endpoint.clone()))?;
            if endpoint.scheme() != "https" || endpoint.host().is_none() {
                return Err(SourceConfigError::InvalidEndpoint(source.endpoint.clone()));
            }
            if !ids.insert(source.id.clone()) {
                return Err(SourceConfigError::DuplicateId(source.id.to_string()));
            }
        }
        Ok(Self { sources })
    }

    pub fn sources(&self) -> &[SourceSpec] {
        &self.sources
    }
}

/// Candidates recorded by the research report.  All entries are disabled by
/// default; enabling one is an explicit deployment decision.
pub fn builtin_candidate_catalog() -> Vec<SourceSpec> {
    [
        (
            "litport-http",
            "litport",
            "https://raw.githubusercontent.com/litportnet/free-proxy-list/live/proxies/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            100,
            300,
        ),
        (
            "litport-socks5",
            "litport",
            "https://raw.githubusercontent.com/litportnet/free-proxy-list/live/proxies/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            100,
            300,
        ),
        (
            "iplocate-http",
            "iplocate",
            "https://raw.githubusercontent.com/iplocate/free-proxy-list/main/protocols/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            90,
            1800,
        ),
        (
            "iplocate-socks5",
            "iplocate",
            "https://raw.githubusercontent.com/iplocate/free-proxy-list/main/protocols/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            90,
            1800,
        ),
        (
            "maximilianfeix-http",
            "maximilianfeix",
            "https://raw.githubusercontent.com/maximilianfeix/free-proxy-list/main/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            80,
            3600,
        ),
        (
            "maximilianfeix-socks5",
            "maximilianfeix",
            "https://raw.githubusercontent.com/maximilianfeix/free-proxy-list/main/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            80,
            3600,
        ),
        (
            "proxyscrape-mixed",
            "proxyscrape",
            "https://api.proxyscrape.com/v4/free-proxy-list/get?request=displayproxies&proxy_format=protocolipport&format=text",
            SourceKind::Uri,
            ProtocolHint::Mixed,
            70,
            600,
        ),
        (
            "litport-stable-uri",
            "litport",
            "https://raw.githubusercontent.com/litportnet/free-proxy-list/live/proxies/stable.txt",
            SourceKind::Uri,
            ProtocolHint::Mixed,
            95,
            300,
        ),
        (
            "maximilianfeix-stable-uri",
            "maximilianfeix",
            "https://raw.githubusercontent.com/maximilianfeix/free-proxy-list/main/stable.txt",
            SourceKind::Uri,
            ProtocolHint::Mixed,
            75,
            3600,
        ),
        (
            "iplocate-all-uri",
            "iplocate",
            "https://raw.githubusercontent.com/iplocate/free-proxy-list/main/all-proxies.txt",
            SourceKind::Uri,
            ProtocolHint::Mixed,
            90,
            1800,
        ),
        (
            "proxifly-http-uri",
            "proxifly",
            "https://raw.githubusercontent.com/proxifly/free-proxy-list/main/proxies/protocols/http/data.txt",
            SourceKind::Uri,
            ProtocolHint::Http,
            55,
            600,
        ),
        (
            "proxifly-socks5-uri",
            "proxifly",
            "https://raw.githubusercontent.com/proxifly/free-proxy-list/main/proxies/protocols/socks5/data.txt",
            SourceKind::Uri,
            ProtocolHint::Socks5,
            55,
            600,
        ),
        (
            "speedx-http",
            "thespeedx",
            "https://raw.githubusercontent.com/TheSpeedX/PROXY-List/master/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            50,
            1800,
        ),
        (
            "speedx-socks5",
            "thespeedx",
            "https://raw.githubusercontent.com/TheSpeedX/PROXY-List/master/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            50,
            1800,
        ),
        (
            "mmpx12-http",
            "mmpx12",
            "https://raw.githubusercontent.com/mmpx12/proxy-list/master/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            45,
            3600,
        ),
        (
            "mmpx12-socks5",
            "mmpx12",
            "https://raw.githubusercontent.com/mmpx12/proxy-list/master/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            45,
            3600,
        ),
        (
            "thordata-http",
            "thordata",
            "https://raw.githubusercontent.com/Thordata/awesome-free-proxy-list/main/proxies/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            60,
            21600,
        ),
        (
            "hproxy-http",
            "hproxy",
            "https://raw.githubusercontent.com/hproxy-com/free-proxy-list/main/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            40,
            3600,
        ),
        (
            "hproxy-socks5",
            "hproxy",
            "https://raw.githubusercontent.com/hproxy-com/free-proxy-list/main/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            40,
            3600,
        ),
        (
            "kangproxy-http",
            "kangproxy",
            "https://raw.githubusercontent.com/officialputuid/KangProxy/main/http/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            35,
            1800,
        ),
        (
            "kangproxy-socks5",
            "kangproxy",
            "https://raw.githubusercontent.com/officialputuid/KangProxy/main/socks5/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            35,
            1800,
        ),
        (
            "vpslab-http-elite",
            "vpslab",
            "https://raw.githubusercontent.com/VPSLabCloud/VPSLab-Free-Proxy-List/main/http_elite.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            50,
            1800,
        ),
        (
            "vpslab-socks5",
            "vpslab",
            "https://raw.githubusercontent.com/VPSLabCloud/VPSLab-Free-Proxy-List/main/socks5_all.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            35,
            1800,
        ),
        (
            "proxmint-http",
            "proxmint",
            "https://raw.githubusercontent.com/proxmint/free-proxy-list/main/proxies/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            60,
            1800,
        ),
        (
            "proxmint-socks5",
            "proxmint",
            "https://raw.githubusercontent.com/proxmint/free-proxy-list/main/proxies/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            60,
            1800,
        ),
        (
            "proxio-http",
            "proxio",
            "https://raw.githubusercontent.com/proxio-io/proxy-list/main/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            55,
            1800,
        ),
        (
            "proxio-socks5",
            "proxio",
            "https://raw.githubusercontent.com/proxio-io/proxy-list/main/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            55,
            1800,
        ),
        (
            "proxyspace-http",
            "proxyspace",
            "https://proxyspace.pro/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            30,
            1800,
        ),
        (
            "proxyspace-socks5",
            "proxyspace",
            "https://proxyspace.pro/socks5.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            30,
            1800,
        ),
        (
            "spys-http",
            "spys",
            "https://spys.me/proxy.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            25,
            3600,
        ),
        (
            "spys-socks5",
            "spys",
            "https://spys.me/socks.txt",
            SourceKind::Text,
            ProtocolHint::Socks5,
            25,
            3600,
        ),
        (
            "proxy-free-http",
            "proxy-free",
            "https://raw.githubusercontent.com/proxy-free/free-proxy-list/main/http.txt",
            SourceKind::Text,
            ProtocolHint::Http,
            10,
            3600,
        ),
    ]
    .into_iter()
    .map(|(id, publisher, endpoint, kind, protocol, priority, refresh_secs)| {
        let mut source = SourceSpec::new(id, publisher, endpoint, kind, protocol)
            .expect("built-in source catalog is valid");
        source.priority = priority;
        source.refresh_interval = Duration::from_secs(refresh_secs);
        source
    })
    .collect()
}

/// Select explicitly requested candidates while preserving catalog order.
pub fn select_enabled_candidates(ids: &[String]) -> Result<Vec<SourceSpec>, SourceConfigError> {
    let catalog = SourceCatalog::new(builtin_candidate_catalog())?;
    let requested: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let available: HashSet<&str> = catalog
        .sources()
        .iter()
        .map(|source| source.id.as_str())
        .collect();
    if let Some(unknown) = ids.iter().find(|id| !available.contains(id.as_str())) {
        return Err(SourceConfigError::UnknownId(unknown.clone()));
    }
    Ok(catalog
        .sources()
        .iter()
        .filter(|source| requested.contains(source.id.as_str()))
        .cloned()
        .map(|mut source| {
            source.enabled = true;
            source
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceConfigError {
    InvalidId(String),
    InvalidEndpoint(String),
    DuplicateId(String),
    UnknownId(String),
}

impl fmt::Display for SourceConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(id) => write!(f, "invalid source id: {id}"),
            Self::InvalidEndpoint(endpoint) => write!(f, "invalid source endpoint: {endpoint}"),
            Self::DuplicateId(id) => write!(f, "duplicate source id: {id}"),
            Self::UnknownId(id) => write!(f, "unknown built-in source id: {id}"),
        }
    }
}

impl std::error::Error for SourceConfigError {}
