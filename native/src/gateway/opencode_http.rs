//! OpenCode Free BoringSSL-backed HTTP client matching Bun 1.4.4's exact TLS ClientHello.
//! Baseline: `vendor/bridge/transport-baseline.json` (17 cipher suites, 12 extensions, exact order).
#![allow(dead_code)]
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
