//! OpenCode Free BoringSSL-backed HTTP client matching Bun 1.4.4's exact TLS ClientHello.
//! Baseline: `vendor/bridge/transport-baseline.json` (17 cipher suites, 12 extensions, exact order).
//! Supports Direct, Proxy, and Relay exits without ever falling back to Direct on proxy failure.
use super::compatible_exit::Exit;
use super::deepai_http::decode_base64;
use super::http::strip;
use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;
use wreq::{
    Client, Proxy,
    tls::{AlpnProtocol, ExtensionType, TlsOptions, TlsVersion},
};

/// Exact BoringSSL cipher string producing Bun 1.4.4's 17-cipher ClientHello list.
pub const BUN_CIPHER_LIST: &str = concat!(
    "TLS_AES_128_GCM_SHA256:",
    "TLS_AES_256_GCM_SHA384:",
    "TLS_CHACHA20_POLY1305_SHA256:",
    "ECDHE-ECDSA-AES128-GCM-SHA256:",
    "ECDHE-RSA-AES128-GCM-SHA256:",
    "ECDHE-ECDSA-AES256-GCM-SHA384:",
    "ECDHE-RSA-AES256-GCM-SHA384:",
    "ECDHE-ECDSA-CHACHA20-POLY1305:",
    "ECDHE-RSA-CHACHA20-POLY1305:",
    "ECDHE-ECDSA-AES128-SHA:",
    "ECDHE-RSA-AES128-SHA:",
    "ECDHE-ECDSA-AES256-SHA:",
    "ECDHE-RSA-AES256-SHA:",
    "AES128-GCM-SHA256:",
    "AES256-GCM-SHA384:",
    "AES128-SHA:",
    "AES256-SHA",
);

/// Exact extension permutation producing Bun 1.4.4's 12-extension ClientHello order
/// (no GREASE, no ECH, `server_name` omitted when connecting to an IP literal).
pub const BUN_EXTENSIONS: &[ExtensionType] = &[
    ExtensionType::EXTENDED_MASTER_SECRET,
    ExtensionType::RENEGOTIATE,
    ExtensionType::SUPPORTED_GROUPS,
    ExtensionType::EC_POINT_FORMATS,
    ExtensionType::SESSION_TICKET,
    ExtensionType::APPLICATION_LAYER_PROTOCOL_NEGOTIATION,
    ExtensionType::STATUS_REQUEST,
    ExtensionType::SIGNATURE_ALGORITHMS,
    ExtensionType::CERTIFICATE_TIMESTAMP,
    ExtensionType::KEY_SHARE,
    ExtensionType::PSK_KEY_EXCHANGE_MODES,
    ExtensionType::SUPPORTED_VERSIONS,
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Transport {
    method: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    body: Option<String>,
    body_base64: Option<String>,
}

pub fn bun_tls_options() -> TlsOptions {
    TlsOptions::builder()
        .min_tls_version(TlsVersion::TLS_1_2)
        .max_tls_version(TlsVersion::TLS_1_3)
        .alpn_protocols([AlpnProtocol::HTTP2, AlpnProtocol::HTTP1])
        .cipher_list(BUN_CIPHER_LIST)
        .preserve_tls13_cipher_list(true)
        .extension_permutation(BUN_EXTENSIONS)
        .permute_extensions(false)
        .grease_enabled(false)
        .enable_ech_grease(false)
        .session_ticket(true)
        .renegotiation(true)
        .enable_ocsp_stapling(true)
        .enable_signed_cert_timestamps(true)
        .psk_dhe_ke(true)
        .build()
}

pub fn build_client(proxy_url: Option<&str>) -> Result<Client, wreq::Error> {
    let mut builder = Client::builder()
        .tls_options(bun_tls_options())
        .redirect(wreq::redirect::Policy::none())
        .no_proxy();
    if let Some(url) = proxy_url {
        builder = builder.proxy(Proxy::all(url)?);
    }
    builder.build()
}

fn direct_client() -> Result<&'static Client, StatusCode> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| build_client(None).ok())
        .as_ref()
        .ok_or(StatusCode::BAD_GATEWAY)
}

fn client_for_exit(exit: &Exit) -> Result<Client, StatusCode> {
    match exit {
        Exit::Direct {} | Exit::Relay { .. } => Ok(direct_client()?.clone()),
        Exit::Proxy { url } => {
            let address = Url::parse(url).map_err(|_| StatusCode::BAD_REQUEST)?;
            if !matches!(
                address.scheme(),
                "http" | "https" | "socks5" | "socks5h" | "socks4" | "socks4a"
            )
                || !address.has_host()
                || address.port() == Some(0)
                || address.fragment().is_some()
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            // Never share idle connections across selected proxies or credential changes.
            build_client(Some(url)).map_err(|_| StatusCode::BAD_GATEWAY)
        }
    }
}

fn is_forbidden_request_header(key: &str) -> bool {
    matches!(
        key,
        "host"
            | "content-length"
            | "connection"
            | "transfer-encoding"
            | "keep-alive"
            | "upgrade"
            | "proxy-authorization"
            | "proxy-connection"
            | "te"
            | "trailer"
    ) || key.starts_with("x-pg-")
}

impl Transport {
    fn validate(&self) -> Result<(Method, HeaderMap, Option<Vec<u8>>), StatusCode> {
        let raw_method = self.method.as_deref().unwrap_or("GET");
        let method = match raw_method.to_ascii_uppercase().as_str() {
            "GET" => Method::GET,
            "POST" => Method::POST,
            "HEAD" => Method::HEAD,
            "DELETE" => Method::DELETE,
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        if self.body.is_some() && self.body_base64.is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        if matches!(method, Method::GET | Method::HEAD | Method::DELETE)
            && (self.body.is_some() || self.body_base64.is_some())
        {
            return Err(StatusCode::BAD_REQUEST);
        }
        let payload = if let Some(b64) = &self.body_base64 {
            Some(decode_base64(b64)?)
        } else {
            self.body.as_ref().map(|s| s.as_bytes().to_vec())
        };
        let mut headers = HeaderMap::new();
        if let Some(raw_headers) = &self.headers {
            for (raw_key, value) in raw_headers {
                let key = raw_key.to_ascii_lowercase();
                if is_forbidden_request_header(&key) {
                    continue;
                }
                let name =
                    HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
                let mut field =
                    HeaderValue::from_str(value).map_err(|_| StatusCode::BAD_REQUEST)?;
                if matches!(
                    key.as_str(),
                    "authorization" | "x-api-key" | "x-relay-key" | "cookie"
                ) {
                    field.set_sensitive(true);
                }
                headers.insert(name, field);
            }
        }
        Ok((method, headers, payload))
    }
}

pub(super) async fn send(
    exit: Exit,
    target: String,
    transport: Transport,
) -> Result<Response, StatusCode> {
    let mut url = Url::parse(&target).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (method, fields, payload) = transport.validate()?;
    let relay = exit.relay(&mut url)?;
    let client = client_for_exit(&exit)?;
    let mut request = client
        .request(method, url.as_str())
        .headers(fields)
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some(relay_headers) = relay {
        request = request.headers(relay_headers);
    }
    if let Some(bytes) = payload {
        request = request.body(bytes);
    }
    let reply = request.send().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let status = reply.status();
    let mut headers = reply.headers().clone();
    strip(&mut headers);
    headers.remove("x-pg-input");
    headers.insert("x-pg-upstream", HeaderValue::from_static("1"));
    headers.remove("x-pg-freebuff-stream");
    let mut response = Response::new(Body::from_stream(reply.bytes_stream()));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_for_exit_accepts_socks5h_and_rejects_ftp() {
        assert!(
            client_for_exit(&Exit::Proxy {
                url: "socks5h://127.0.0.1:47400".into()
            })
            .is_ok()
        );
        assert!(matches!(
            client_for_exit(&Exit::Proxy {
                url: "ftp://127.0.0.1:21".into()
            }),
            Err(StatusCode::BAD_REQUEST)
        ));
    }
}
