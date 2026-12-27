//! Native Rust configuration builders and validators for external VPN helpers
//! (`wireproxy`, `usque`, and `psiphon-tunnel-core`).
//! Prevents INI/JSON/flag injection and enforces loopback-only local SOCKS binding.
#![allow(dead_code)]
use serde_json::{Value, json};

fn is_safe_value(s: &str) -> bool {
    !s.is_empty() && !s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn validate_port(port: u16) -> Result<u16, &'static str> {
    if port < 1024 {
        Err("invalid_port")
    } else {
        Ok(port)
    }
}

pub fn build_wireproxy_config(
    private_key: &str,
    address: &str,
    public_key: &str,
    endpoint: &str,
    socks_port: u16,
) -> Result<String, &'static str> {
    let port = validate_port(socks_port)?;
    for field in [private_key, address, public_key, endpoint] {
        if !is_safe_value(field) {
            return Err("invalid_config_field");
        }
    }
    Ok(format!(
        "[Interface]\nPrivateKey = {private_key}\nAddress = {address}\nDNS = 1.1.1.1\n\n[Peer]\nPublicKey = {public_key}\nEndpoint = {endpoint}\nAllowedIPs = 0.0.0.0/0, ::/0\n\n[Socks5]\nBindAddress = 127.0.0.1:{port}\n"
    ))
}

pub fn build_usque_args(config_path: &str, socks_port: u16) -> Result<Vec<String>, &'static str> {
    let port = validate_port(socks_port)?;
    if !is_safe_value(config_path) {
        return Err("invalid_config_field");
    }
    Ok(vec![
        "socks".to_owned(),
        "-c".to_owned(),
        config_path.to_owned(),
        "-b".to_owned(),
        "127.0.0.1".to_owned(),
        "-p".to_owned(),
        port.to_string(),
    ])
}

pub fn build_psiphon_config(
    socks_port: u16,
    region: Option<&str>,
    data_dir: &str,
) -> Result<Value, &'static str> {
    let port = validate_port(socks_port)?;
    if !is_safe_value(data_dir) {
        return Err("invalid_config_field");
    }
    if let Some(r) = region
        && (!r.is_empty() && !r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return Err("invalid_region");
    }
    Ok(json!({
        "DataRootDirectory": data_dir,
        "LocalSocksProxyPort": port,
        "LocalHttpProxyPort": 0,
        "EgressRegion": region.unwrap_or(""),
        "EmitDiagnosticNotices": true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_loopback_configs_and_rejects_injection_or_privileged_ports() {
        let ini =
            build_wireproxy_config("priv", "10.0.0.2/32", "pub", "1.2.3.4:51820", 10808).unwrap();
        assert!(ini.contains("BindAddress = 127.0.0.1:10808"));
        assert!(
            build_wireproxy_config("bad\n[Peer]", "10.0.0.2/32", "pub", "1.2.3.4:51820", 10808)
                .is_err()
        );
        assert!(build_wireproxy_config("p", "a", "k", "e", 80).is_err());

        let args = build_usque_args("C:\\cfg.json", 10809).unwrap();
        assert_eq!(
            args,
            [
                "socks",
                "-c",
                "C:\\cfg.json",
                "-b",
                "127.0.0.1",
                "-p",
                "10809"
            ]
        );

        let psi = build_psiphon_config(10810, Some("NL"), "C:\\psi").unwrap();
        assert_eq!(psi["LocalSocksProxyPort"], 10810);
        assert_eq!(psi["EgressRegion"], "NL");
        assert!(build_psiphon_config(10810, Some("NL;rm"), "C:\\psi").is_err());
    }
}
