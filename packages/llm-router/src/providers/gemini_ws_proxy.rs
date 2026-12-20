//! Corporate HTTP CONNECT support for Gemini Live and Gemini ASR WebSockets.
//! A plain tungstenite::connect does not honor HTTPS_PROXY on Windows.
//! Never include the Gemini API key in the CONNECT target, errors, or logs.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use tungstenite::handshake::client::Response;
use tungstenite::handshake::HandshakeError;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{client_tls_with_config, connect, Error as WebSocketError, WebSocket};
use url::Url;

const GEMINI_HOST: &str = "generativelanguage.googleapis.com";
const GEMINI_PORT: u16 = 443;
const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_PROXY_RESPONSE_HEADER: usize = 8192;

pub(super) type GeminiSocket = WebSocket<MaybeTlsStream<TcpStream>>;

#[derive(Debug)]
pub(super) enum GeminiConnectError {
    WebSocket(WebSocketError),
    ProxyAuthRequired,
    ProxyConnectFailed,
    ProxyConfigInvalid,
}

fn no_proxy_matches(host: &str, rules: &str) -> bool {
    rules.split(',').any(|part| {
        let part = part.trim().trim_start_matches('.').to_ascii_lowercase();
        if part == "*" {
            return true;
        }
        let hostname = part.split(':').next().unwrap_or("");
        !hostname.is_empty()
            && (host.eq_ignore_ascii_case(hostname)
                || host.to_ascii_lowercase().ends_with(&format!(".{hostname}")))
    })
}

#[cfg(windows)]
fn windows_user_proxy() -> Result<Option<Url>, GeminiConnectError> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let key = match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings")
    {
        Ok(key) => key,
        Err(_) => return Ok(None),
    };
    if key.get_value::<u32, _>("ProxyEnable").unwrap_or(0) == 0 {
        return Ok(None);
    }
    let config: String = key.get_value("ProxyServer").unwrap_or_default();
    let selected = select_windows_https_proxy(&config);
    selected.map(|value| parse_proxy(&value)).transpose()
}

#[cfg(not(windows))]
fn windows_user_proxy() -> Result<Option<Url>, GeminiConnectError> {
    Ok(None)
}

#[cfg(any(windows, test))]
fn select_windows_https_proxy(config: &str) -> Option<String> {
    let config = config.trim();
    if config.is_empty() {
        return None;
    }
    if !config.contains('=') {
        return Some(config.to_owned());
    }
    config.split(';').find_map(|part| {
        let (scheme, address) = part.trim().split_once('=')?;
        (scheme.trim().eq_ignore_ascii_case("https") && !address.trim().is_empty())
            .then(|| address.trim().to_owned())
    })
}

fn parse_proxy(value: &str) -> Result<Url, GeminiConnectError> {
    let normalized = if value.contains("://") {
        value.to_owned()
    } else {
        format!("http://{value}")
    };
    let url = Url::parse(&normalized).map_err(|_| GeminiConnectError::ProxyConfigInvalid)?;
    if url.scheme() != "http"
        || url.host_str().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        // A credential-bearing proxy URL requires explicit secure support.
        return Err(GeminiConnectError::ProxyConfigInvalid);
    }
    Ok(url)
}

fn configured_proxy() -> Result<Option<Url>, GeminiConnectError> {
    let bypass = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    if no_proxy_matches(GEMINI_HOST, &bypass) {
        return Ok(None);
    }
    for name in [
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ] {
        let Some(raw) = std::env::var(name).ok().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        // Explicit fail-closed: never bypass a malformed or unsupported proxy.
        return parse_proxy(&raw).map(Some);
    }
    windows_user_proxy()
}

fn open_proxy_tunnel(proxy: &Url) -> Result<TcpStream, GeminiConnectError> {
    let host = proxy
        .host_str()
        .ok_or(GeminiConnectError::ProxyConfigInvalid)?;
    let port = proxy
        .port_or_known_default()
        .ok_or(GeminiConnectError::ProxyConfigInvalid)?;
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|_| GeminiConnectError::ProxyConnectFailed)?;
    let mut stream = addresses
        .filter_map(|addr| TcpStream::connect_timeout(&addr, PROXY_CONNECT_TIMEOUT).ok())
        .next()
        .ok_or(GeminiConnectError::ProxyConnectFailed)?;
    stream
        .set_read_timeout(Some(PROXY_CONNECT_TIMEOUT))
        .map_err(|_| GeminiConnectError::ProxyConnectFailed)?;
    stream
        .set_write_timeout(Some(PROXY_CONNECT_TIMEOUT))
        .map_err(|_| GeminiConnectError::ProxyConnectFailed)?;
    stream
        .write_all(format!(
            "CONNECT {GEMINI_HOST}:{GEMINI_PORT} HTTP/1.1\r\nHost: {GEMINI_HOST}:{GEMINI_PORT}\r\nProxy-Connection: Keep-Alive\r\n\r\n"
        ).as_bytes())
        .map_err(|_| GeminiConnectError::ProxyConnectFailed)?;

    // Read exactly through the header delimiter; don't consume any subsequent
    // TLS handshake bytes and never include the proxy's response in diagnostics.
    let mut response = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if response.len() >= MAX_PROXY_RESPONSE_HEADER {
            return Err(GeminiConnectError::ProxyConnectFailed);
        }
        stream
            .read_exact(&mut byte)
            .map_err(|_| GeminiConnectError::ProxyConnectFailed)?;
        response.push(byte[0]);
        if response.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let status = response.split(|b| *b == b'\r').next().unwrap_or_default();
    let first_line =
        std::str::from_utf8(status).map_err(|_| GeminiConnectError::ProxyConnectFailed)?;
    let mut fields = first_line.split_whitespace();
    let protocol = fields.next().unwrap_or_default();
    let code = fields.next().unwrap_or_default();
    if !matches!(protocol, "HTTP/1.1" | "HTTP/1.0") {
        return Err(GeminiConnectError::ProxyConnectFailed);
    }
    if code == "407" {
        return Err(GeminiConnectError::ProxyAuthRequired);
    }
    if code != "200" {
        return Err(GeminiConnectError::ProxyConnectFailed);
    }
    stream
        .set_read_timeout(None)
        .map_err(|_| GeminiConnectError::ProxyConnectFailed)?;
    stream
        .set_write_timeout(None)
        .map_err(|_| GeminiConnectError::ProxyConnectFailed)?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

pub(super) fn connect_gemini_ws(
    ws_url: &str,
) -> Result<(GeminiSocket, Response), GeminiConnectError> {
    if let Some(proxy) = configured_proxy()? {
        let tunnel = open_proxy_tunnel(&proxy)?;
        client_tls_with_config(ws_url, tunnel, None, None).map_err(|err| match err {
            HandshakeError::Failure(reason) => GeminiConnectError::WebSocket(reason),
            HandshakeError::Interrupted(_) => GeminiConnectError::ProxyConnectFailed,
        })
    } else {
        connect(ws_url).map_err(GeminiConnectError::WebSocket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn no_proxy_respects_host_boundaries_and_wildcards() {
        assert!(no_proxy_matches(GEMINI_HOST, "localhost, .googleapis.com"));
        assert!(no_proxy_matches(
            GEMINI_HOST,
            "generativelanguage.googleapis.com"
        ));
        assert!(no_proxy_matches(GEMINI_HOST, "*"));
        assert!(!no_proxy_matches(
            GEMINI_HOST,
            "fakegoogleapis.com, localhost"
        ));
    }

    #[test]
    fn windows_proxy_spec_selects_https_without_leaking_http_fallback() {
        assert_eq!(
            select_windows_https_proxy("https=proxy.example:3128;http=other:8080").as_deref(),
            Some("proxy.example:3128")
        );
        assert_eq!(
            select_windows_https_proxy("proxy.example:3128").as_deref(),
            Some("proxy.example:3128")
        );
        assert!(select_windows_https_proxy("http=proxy.example:8080").is_none());
        assert!(parse_proxy("http://proxy.example:3128").is_ok());
        assert!(parse_proxy("socks5://proxy.example:1080").is_err());
        assert!(parse_proxy("http://alice:password@proxy.example:3128").is_err());
    }

    #[test]
    fn connect_tunnel_only_sends_hostname_never_api_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut one = [0u8];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut one).unwrap();
                request.push(one[0]);
            }
            let request = String::from_utf8(request).unwrap();
            assert!(
                request.starts_with("CONNECT generativelanguage.googleapis.com:443 HTTP/1.1\r\n")
            );
            assert!(!request.contains("key="));
            stream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .unwrap();
        });
        let url = Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let _stream = open_proxy_tunnel(&url).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn connect_tunnel_distinguishes_proxy_authentication() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut one = [0u8];
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut one).unwrap();
                request.push(one[0]);
            }
            stream
                .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
                .unwrap();
        });
        let url = Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        assert!(matches!(
            open_proxy_tunnel(&url),
            Err(GeminiConnectError::ProxyAuthRequired)
        ));
        server.join().unwrap();
    }
}
