//! Brokered HTTP egress for OCP skills.
//!
//! Skills never receive raw sockets. A caller must first consume a one-shot
//! `AuthorizedCall` from `ocp-skill-broker`; this layer binds that permit to
//! the exact URL origin, disables redirects, bounds response size, and then
//! performs the request through a host-owned transport.

#![forbid(unsafe_code)]

use ocp_skill_broker::AuthorizedCall;
use ocp_skill_capability::{CapabilityRequest, NetworkProtocol};
use std::fmt;
use std::io::Read;
use std::time::Duration;
use url::{Host, Url};

pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 256 * 1024;
pub const HARD_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: Option<String>,
}

pub trait HttpTransport {
    fn get(&self, url: &Url, max_response_bytes: usize)
        -> Result<HttpResponse, NetworkBrokerError>;
}

#[derive(Debug)]
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(ureq::Proxy::try_from_env())
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        Self {
            agent: config.new_agent(),
        }
    }
}

impl HttpTransport for UreqTransport {
    fn get(
        &self,
        url: &Url,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, NetworkBrokerError> {
        let mut response = self
            .agent
            .get(url.as_str())
            .call()
            .map_err(|error| NetworkBrokerError::Transport(error.to_string()))?;

        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let mut reader = response
            .body_mut()
            .as_reader()
            .take((max_response_bytes as u64).saturating_add(1));
        let mut body = Vec::new();
        reader
            .read_to_end(&mut body)
            .map_err(|error| NetworkBrokerError::Body(error.to_string()))?;

        Ok(HttpResponse {
            status,
            body,
            content_type,
        })
    }
}

#[derive(Debug)]
pub struct NetworkBroker<T> {
    transport: T,
}

impl<T> NetworkBroker<T>
where
    T: HttpTransport,
{
    #[must_use]
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    pub fn execute_get(
        &self,
        authorized: AuthorizedCall,
        url: &str,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, NetworkBrokerError> {
        validate_response_limit(max_response_bytes)?;
        let (parsed, expected_request) = request_for_url(url)?;

        if authorized.request() != &expected_request {
            return Err(NetworkBrokerError::AuthorizationMismatch);
        }

        let response = self.transport.get(&parsed, max_response_bytes)?;
        if response.body.len() > max_response_bytes {
            return Err(NetworkBrokerError::ResponseTooLarge {
                limit: max_response_bytes,
                actual: response.body.len(),
            });
        }
        if (300..400).contains(&response.status) {
            return Err(NetworkBrokerError::RedirectBlocked(response.status));
        }
        if !(200..300).contains(&response.status) {
            return Err(NetworkBrokerError::HttpStatus(response.status));
        }
        Ok(response)
    }
}

pub fn request_for_url(url: &str) -> Result<(Url, CapabilityRequest), NetworkBrokerError> {
    let parsed =
        Url::parse(url).map_err(|error| NetworkBrokerError::InvalidUrl(error.to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(NetworkBrokerError::CredentialsInUrl);
    }
    if parsed.fragment().is_some() {
        return Err(NetworkBrokerError::FragmentNotAllowed);
    }

    let protocol = match parsed.scheme() {
        "https" => NetworkProtocol::Https,
        "http" => NetworkProtocol::Http,
        other => return Err(NetworkBrokerError::UnsupportedScheme(other.to_owned())),
    };
    let host = match parsed.host().ok_or(NetworkBrokerError::MissingHost)? {
        Host::Domain(domain) => {
            let normalized = domain.to_ascii_lowercase();
            if normalized == "localhost" || normalized.ends_with(".localhost") {
                return Err(NetworkBrokerError::LocalTargetNotAllowed(normalized));
            }
            normalized
        }
        Host::Ipv4(address) => {
            return Err(NetworkBrokerError::IpLiteralNotAllowed(address.to_string()))
        }
        Host::Ipv6(address) => {
            return Err(NetworkBrokerError::IpLiteralNotAllowed(address.to_string()))
        }
    };
    let port = parsed
        .port_or_known_default()
        .ok_or(NetworkBrokerError::MissingPort)?;

    Ok((
        parsed,
        CapabilityRequest::Network {
            host,
            port,
            protocol,
        },
    ))
}

fn validate_response_limit(max_response_bytes: usize) -> Result<(), NetworkBrokerError> {
    if max_response_bytes == 0 || max_response_bytes > HARD_MAX_RESPONSE_BYTES {
        return Err(NetworkBrokerError::InvalidResponseLimit(max_response_bytes));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkBrokerError {
    InvalidUrl(String),
    UnsupportedScheme(String),
    MissingHost,
    MissingPort,
    IpLiteralNotAllowed(String),
    LocalTargetNotAllowed(String),
    CredentialsInUrl,
    FragmentNotAllowed,
    InvalidResponseLimit(usize),
    AuthorizationMismatch,
    RedirectBlocked(u16),
    HttpStatus(u16),
    ResponseTooLarge { limit: usize, actual: usize },
    Transport(String),
    Body(String),
}

impl fmt::Display for NetworkBrokerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(error) => write!(f, "invalid URL: {error}"),
            Self::UnsupportedScheme(scheme) => write!(f, "unsupported URL scheme: {scheme}"),
            Self::MissingHost => write!(f, "URL is missing a host"),
            Self::MissingPort => write!(f, "URL has no known port"),
            Self::IpLiteralNotAllowed(host) => {
                write!(f, "IP-literal skill network targets are forbidden: {host}")
            }
            Self::LocalTargetNotAllowed(host) => {
                write!(f, "local skill network targets are forbidden: {host}")
            }
            Self::CredentialsInUrl => write!(f, "URL credentials are forbidden"),
            Self::FragmentNotAllowed => write!(f, "URL fragments are forbidden"),
            Self::InvalidResponseLimit(limit) => write!(f, "invalid response limit: {limit}"),
            Self::AuthorizationMismatch => {
                write!(f, "authorized capability does not match URL origin")
            }
            Self::RedirectBlocked(status) => write!(f, "HTTP redirect blocked: {status}"),
            Self::HttpStatus(status) => write!(f, "HTTP request failed with status {status}"),
            Self::ResponseTooLarge { limit, actual } => {
                write!(
                    f,
                    "response exceeded limit {limit} bytes (received {actual})"
                )
            }
            Self::Transport(error) => write!(f, "transport error: {error}"),
            Self::Body(error) => write!(f, "response body error: {error}"),
        }
    }
}

impl std::error::Error for NetworkBrokerError {}
