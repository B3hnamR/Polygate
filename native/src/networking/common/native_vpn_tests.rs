//! Unit tests for native Psiphon, Surfshark, WARP engines, X25519 key derivation,
//! bundled helper discovery, managed route lifecycle, and strict exit isolation.
use super::compatible_exit::Exit;
use super::native_exit_resolver::resolve_exit;
use super::native_psiphon;
use super::native_surfshark;
use super::native_vpn_common;
use super::native_warp;
use super::proxy_pool::ProxyPool;
use serde_json::json;
use std::fs;
use std::path::Path;

fn hex_to_bytes_32(hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    out
}

fn b64_std_32(raw: &[u8; 32]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(44);
    for chunk in raw.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[test]
fn derives_rfc7748_x25519_public_key_and_rejects_invalid_keys() {
    // RFC 7748 Section 6.1 test vector (Alice).
    let priv_bytes =
        hex_to_bytes_32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let expected_pub_bytes =
        hex_to_bytes_32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    let priv_b64 = b64_std_32(&priv_bytes);
    let expected_pub_b64 = b64_std_32(&expected_pub_bytes);

    let derived = native_vpn_common::derive_x25519_public_key(&priv_b64).unwrap();
    assert_eq!(derived, expected_pub_b64);
    assert!(native_vpn_common::is_valid_wg_key(&priv_b64));
    assert!(!native_vpn_common::is_valid_wg_key("not-a-key"));
    assert!(native_vpn_common::derive_x25519_public_key("bad").is_err());
}

#[test]
fn discovers_bundled_psiphon_surfshark_and_warp_binaries() {
    let psi = native_vpn_common::find_psiphon_bundle();
    assert!(psi.is_some(), "expected bundled resources/psiphon");
    let (_, bundle_dir) = psi.unwrap();
    assert!(bundle_dir.join("psiphon.json").is_file());
    assert!(bundle_dir.join("server-list.dat").is_file());

    assert!(
        native_vpn_common::find_wireproxy().is_some(),
        "expected bundled resources/surfshark wireproxy"
    );
    assert!(
        native_vpn_common::find_usque(None).is_some(),
        "expected bundled resources/warp usque"
    );
}

#[test]
fn builds_merged_psiphon_surfshark_and_usque_configs() {
    let (_, bundle_dir) = native_vpn_common::find_psiphon_bundle().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg =
        native_psiphon::build_merged_psiphon_config(&bundle_dir, dir.path(), 47100, Some("nl"))
            .unwrap();
    assert_eq!(cfg["LocalSocksProxyPort"], 47100);
    assert_eq!(cfg["EgressRegion"], "NL");
    assert_eq!(cfg["DisableLocalHTTPProxy"], true);
    assert_eq!(cfg["DisableRemoteServerListFetcher"], true);
    assert_eq!(cfg["EnableUpgradeDownload"], false);
    assert_eq!(cfg["EnableFeedbackUpload"], false);

    let sample_key = b64_std_32(&[0x42u8; 32]);
    assert!(native_surfshark::parse_servers(&json!({"not":"a list"})).is_empty());
    let servers = native_surfshark::parse_servers(&json!([
        {
            "connectionName": "nl-ams.prod.surfshark.com",
            "pubKey": sample_key,
            "country": "Netherlands",
            "countryCode": "nl",
            "location": "Amsterdam",
            "load": 25
        },
        {
            "connectionName": "nl-ams.prod.surfshark.com",
            "pubKey": sample_key,
            "country": "Netherlands",
            "countryCode": "NL",
            "location": "Duplicate"
        },
        {
            "connectionName": "fr-par.prod.surfshark.com",
            "pubKey": "short",
            "country": "France"
        },
        {
            "connectionName": "bad.example.com",
            "pubKey": sample_key,
            "country": "Bad"
        },
        {
            "connectionName": "de-fra.prod.surfshark.com",
            "pubKey": sample_key,
            "country": "Germany",
            "countryCode": "de",
            "location": "Frankfurt"
        }
    ]));
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[0]["id"], "de-fra");
    assert_eq!(servers[1]["id"], "nl-ams");

    assert_eq!(servers[1]["country"], "Netherlands");
    assert_eq!(servers[1]["countryCode"], "NL");
    assert_eq!(servers[1]["location"], "Amsterdam");
    assert_eq!(servers[1]["host"], "nl-ams.prod.surfshark.com");
    assert_eq!(servers[1]["pubKey"], sample_key);
    assert_eq!(servers[1]["load"].as_f64(), Some(25.0));

    let client = b64_std_32(&[0x24; 32]);
    let ini = native_surfshark::build_surfshark_wireproxy_conf(
        &client,
        "10.14.0.2/16",
        &sample_key,
        "nl-ams.prod.surfshark.com",
        47400,
    )
    .unwrap();
    assert!(ini.contains(&format!("PrivateKey = {client}")));
    assert!(ini.contains(&format!("PublicKey = {sample_key}")));
    assert!(ini.contains("Address = 10.14.0.2/32"));
    assert!(ini.contains("DNS = 162.252.172.57"));
    assert!(ini.contains("MTU = 1280"));
    assert!(ini.contains("Endpoint = nl-ams.prod.surfshark.com:51820"));
    assert!(ini.contains("BindAddress = 127.0.0.1:47400"));

    let args = native_warp::build_usque_socks_args("C:\\warp\\id.json", 40000).unwrap();
    assert_eq!(
        args,
        vec![
            "-c",
            "C:\\warp\\id.json",
            "socks",
            "--http2",
            "-b",
            "127.0.0.1",
            "-p",
            "40000",
            "-d",
            "8.8.8.8",
            "-d",
            "9.9.9.9",
            "--keepalive-period",
            "10s",
            "--always-reconnect",
        ]
    );
    let _ = Path::new(".");
}

#[test]
fn managed_route_lifecycle_and_strict_vpn_exit_isolation() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("vault.key"), [0x51u8; 32]).unwrap();
    crate::storage::save_settings(
        dir.path(),
        json!({
            "enabled": true,
            "routeId": "direct",
            "previousRouteId": "direct",
            "providers": [],
            "routes": [{ "id": "direct", "name": "Direct", "kind": "direct", "enabled": true }]
        }),
    )
    .unwrap();

    native_vpn_common::ensure_managed_route(
        dir.path(),
        "psiphon",
        "Psiphon",
        "psiphon://local",
        true,
        false,
    );
    let s = crate::storage::load_settings(dir.path()).unwrap();
    assert!(
        s["routes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "psiphon" && r["enabled"] == true)
    );

    // Select psiphon and explicitly stop -> falls back to direct and records managedChoice.
    crate::storage::update_settings(dir.path(), |v| {
        v["routeId"] = json!("psiphon");
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    native_vpn_common::ensure_managed_route(
        dir.path(),
        "psiphon",
        "Psiphon",
        "psiphon://local",
        false,
        true,
    );
    let s2 = crate::storage::load_settings(dir.path()).unwrap();
    assert_eq!(s2["routeId"], "direct");
    assert_eq!(s2["managedChoice"], "psiphon");

    // Re-enabling restores managedChoice.
    native_vpn_common::ensure_managed_route(
        dir.path(),
        "psiphon",
        "Psiphon",
        "psiphon://local",
        true,
        false,
    );
    let s3 = crate::storage::load_settings(dir.path()).unwrap();
    assert_eq!(s3["routeId"], "psiphon");
    assert!(s3.get("managedChoice").is_none());

    // Strict exit isolation: unconnected VPN route fails closed (never falls back to Direct).
    let pool = ProxyPool::default();
    let settings = json!({
        "routeId": "direct",
        "routes": [
            { "id": "direct", "kind": "direct", "enabled": true },
            { "id": "psiphon", "kind": "proxy", "url": "psiphon://local", "enabled": true },
            { "id": "surfshark", "kind": "proxy", "url": "surfshark://local", "enabled": true },
            { "id": "warp", "kind": "warp", "url": "warp://local", "enabled": true }
        ]
    });
    native_psiphon::set_test_port(None);
    native_surfshark::set_test_port(None);
    native_warp::set_test_port(None);
    assert!(resolve_exit(&settings, Some("psiphon"), &pool, 1000).is_err());
    assert!(resolve_exit(&settings, Some("surfshark"), &pool, 1000).is_err());
    assert!(resolve_exit(&settings, Some("warp"), &pool, 1000).is_err());

    native_psiphon::set_test_port(Some(47105));
    let (id, ex) = resolve_exit(&settings, Some("psiphon"), &pool, 1000).unwrap();
    assert_eq!(id, "psiphon");
    assert!(matches!(ex, Exit::Proxy { url } if url == "socks5h://127.0.0.1:47105"));
    native_psiphon::set_test_port(None);
}

#[test]
fn extra_vpn_managers_match_infinite_core_contracts() {
    use super::{native_lantern, native_tor, native_urnetwork, native_vpn_clients};
    use std::collections::VecDeque;

    // --- Tor ---
    let dir = tempfile::tempdir().unwrap();
    let tor_bin_dir = dir.path().join("Tor");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&tor_bin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    let tor_exe = tor_bin_dir.join("tor.exe");
    std::fs::write(&tor_exe, b"").unwrap();
    let rc_no_geo = native_tor::build_torrc(dir.path(), 19050, 19051, &tor_exe, "DE");
    assert!(rc_no_geo.contains("SocksPort 127.0.0.1:19050"));
    assert!(rc_no_geo.contains("ControlPort 127.0.0.1:19051"));
    assert!(rc_no_geo.contains("CookieAuthentication 1"));
    assert!(!rc_no_geo.contains("ExitNodes"));

    std::fs::write(data_dir.join("geoip"), b"").unwrap();
    let rc_geo = native_tor::build_torrc(dir.path(), 19050, 19051, &tor_exe, "DE");
    assert!(rc_geo.contains("GeoIPFile "));
    assert!(rc_geo.contains("ExitNodes {de}"));
    assert!(rc_geo.contains("StrictNodes 1"));

    let mut burned = VecDeque::new();
    burned.push_back("1.2.3.4".to_owned());
    burned.push_back("5.6.7.8".to_owned());
    assert_eq!(native_tor::format_excluded_nodes(&burned), "1.2.3.4,5.6.7.8");

    let tor_url = native_tor::build_socks_url(19050, 3);
    assert_eq!(tor_url, "socks5h://pg3:x@127.0.0.1:19050");
    assert!(
        super::compatible_exit::Exit::Proxy {
            url: tor_url.clone()
        }
        .client(&reqwest::Client::new())
        .is_ok()
    );
    assert!(super::opencode_http::build_client(Some(&tor_url)).is_ok());

    // --- Lantern ---
    let parsed = native_lantern::parse_servers_output(
        "noise\nRADIANCE_SERVERS_JSON [{\"name\":\"us-1\",\"country_code\":\"us\"},{\"name\":\"de-1\",\"country_code\":\"DE\"}]\n",
    );
    assert_eq!(parsed.len(), 2);
    assert_eq!(
        native_lantern::pick_server_tag(&parsed, "DE", "us-1"),
        "de-1"
    );
    assert_eq!(
        native_lantern::pick_server_tag(&parsed, "de", "de-1"),
        ""
    );

    // --- URnetwork ---
    assert!(native_urnetwork::checked(json!({ "ok": true })).is_ok());
    assert_eq!(
        native_urnetwork::checked(json!({ "error": { "message": "quota" } })).unwrap_err(),
        "quota"
    );
    let urn_url =
        native_urnetwork::build_authenticated_proxy_url("http://proxy.example:8080/", "tok123")
            .unwrap();
    assert_eq!(urn_url, "http://tok123:x@proxy.example:8080");
    assert!(super::opencode_http::build_client(Some(&urn_url)).is_ok());
    let pub_s = super::admin_read::public_settings(&json!({
        "urnetwork": { "jwt": "secret", "seedphrase": "words", "proxyUrl": urn_url }
    }));
    assert!(pub_s.get("urnetwork").is_none());
    let st = native_urnetwork::status(&json!({
        "urnetwork": { "jwt": "secret", "seedphrase": "words", "proxyUrl": urn_url }
    }));
    assert_eq!(st["hasAccount"], true);
    assert!(st.get("jwt").is_none());
    assert!(st.get("seedphrase").is_none());
    assert!(st.get("proxyUrl").is_none());

    // --- Mullvad & Windscribe ---
    assert!(native_vpn_clients::status_says_connected("Connected to se-got-wg-001"));
    assert!(native_vpn_clients::status_says_connected("Connect state: Connected"));
    assert!(!native_vpn_clients::status_says_connected("Disconnected"));
    assert!(!native_vpn_clients::status_says_connected("Connect state: Disconnected"));
    assert_eq!(
        native_vpn_clients::pick_location(
            "mullvad",
            &["se".to_owned(), "de".to_owned()],
            Some("se")
        )
        .as_deref(),
        Some("de")
    );
    assert!(native_vpn_clients::pick_location("mullvad", &[], Some("se")).is_some());
    assert_eq!(native_vpn_clients::pick_location("windscribe", &[], None), None);
    assert!(!native_vpn_clients::is_owned(dir.path(), "mullvad"));
    native_vpn_clients::mark_owned(dir.path(), "mullvad", true);
    assert!(native_vpn_clients::is_owned(dir.path(), "mullvad"));
    native_vpn_clients::mark_owned(dir.path(), "mullvad", false);
    assert!(!native_vpn_clients::is_owned(dir.path(), "mullvad"));
}

#[test]
fn extra_vpn_routes_enforce_strict_isolation_and_resolution() {
    use super::{native_lantern, native_tor, native_urnetwork, native_vpn_clients};
    let pool = ProxyPool::default();
    let settings = json!({
        "routeId": "direct",
        "routes": [
            { "id": "direct", "kind": "direct", "enabled": true },
            { "id": "tor", "kind": "proxy", "url": "tor://local", "enabled": true },
            { "id": "lantern", "kind": "proxy", "url": "lantern://local", "enabled": true },
            { "id": "urnetwork", "kind": "proxy", "url": "urnetwork://local", "enabled": true },
            { "id": "mullvad", "kind": "proxy", "url": "mullvad://local", "enabled": true },
            { "id": "windscribe", "kind": "proxy", "url": "windscribe://local", "enabled": true }
        ]
    });

    native_tor::set_test_url(None);
    native_lantern::set_test_url(None);
    native_urnetwork::set_test_url(None);
    native_vpn_clients::set_test_connected("mullvad", Some(false));
    native_vpn_clients::set_test_connected("windscribe", Some(false));

    for id in ["tor", "lantern", "urnetwork", "mullvad", "windscribe"] {
        let err = resolve_exit(&settings, Some(id), &pool, 1000).err().unwrap();
        assert!(err.contains("not connected"), "unexpected err for {id}: {err}");
    }

    native_tor::set_test_url(Some("socks5h://pg2:x@127.0.0.1:19050".into()));
    native_lantern::set_test_url(Some("http://127.0.0.1:18127".into()));
    native_urnetwork::set_test_url(Some("http://tok:x@urn.example:8080".into()));
    native_vpn_clients::set_test_connected("mullvad", Some(true));
    native_vpn_clients::set_test_connected("windscribe", Some(true));

    assert!(matches!(
        resolve_exit(&settings, Some("tor"), &pool, 1000).unwrap(),
        (id, Exit::Proxy { url }) if id == "tor" && url == "socks5h://pg2:x@127.0.0.1:19050"
    ));
    assert!(matches!(
        resolve_exit(&settings, Some("lantern"), &pool, 1000).unwrap(),
        (id, Exit::Proxy { url }) if id == "lantern" && url == "http://127.0.0.1:18127"
    ));
    assert!(matches!(
        resolve_exit(&settings, Some("urnetwork"), &pool, 1000).unwrap(),
        (id, Exit::Proxy { url }) if id == "urnetwork" && url == "http://tok:x@urn.example:8080"
    ));
    assert!(matches!(
        resolve_exit(&settings, Some("mullvad"), &pool, 1000).unwrap(),
        (id, Exit::Direct {}) if id == "mullvad"
    ));
    assert!(matches!(
        resolve_exit(&settings, Some("windscribe"), &pool, 1000).unwrap(),
        (id, Exit::Direct {}) if id == "windscribe"
    ));

    // Disabled managed route must refuse even when live.
    let disabled = json!({
        "routes": [
            { "id": "tor", "kind": "proxy", "url": "tor://local", "enabled": false }
        ]
    });
    assert!(matches!(
        resolve_exit(&disabled, Some("tor"), &pool, 1000),
        Err(e) if e.contains("disabled")
    ));

    native_tor::set_test_url(None);
    native_lantern::set_test_url(None);
    native_urnetwork::set_test_url(None);
    native_vpn_clients::set_test_connected("mullvad", None);
    native_vpn_clients::set_test_connected("windscribe", None);
}

#[test]
fn extra_vpn_bugfix_regressions() {
    use super::{
        native_lantern, native_route_plan, native_tor, native_urnetwork, native_vpn_clients,
        native_vpn_common,
    };
    use std::sync::atomic::AtomicUsize;

    // 1. Strict isolation in planner: OpenCode Free with backups=true must NEVER leak to direct
    // when its explicit route is a disconnected managed VPN.
    native_tor::set_test_url(None);
    native_urnetwork::set_test_url(None);
    native_vpn_clients::set_test_connected("mullvad", Some(false));
    let settings = json!({
        "routeId": "direct",
        "exhaustedFailover": true,
        "allowDirect": true,
        "routes": [
            { "id": "direct", "kind": "direct", "enabled": true },
            { "id": "tor", "kind": "proxy", "url": "tor://local", "enabled": true },
            { "id": "urnetwork", "kind": "proxy", "url": "urnetwork://local", "enabled": true },
            { "id": "mullvad", "kind": "proxy", "url": "mullvad://local", "enabled": true }
        ]
    });
    let cursor = AtomicUsize::new(0);
    for rid in ["tor", "urnetwork", "mullvad"] {
        let cfg = json!({ "id": "opencode", "routes": { "ids": [rid], "backups": true } });
        let err = native_route_plan::plan(&settings, &cfg, "free", 1000, &cursor, "", false)
            .unwrap_err();
        assert!(err.contains("not connected"), "leaked backup for {rid}: {err}");
    }
    native_vpn_clients::set_test_connected("mullvad", None);

    // 2. clear_route_limits clears exhaustedUntil/cooldownUntil/used-up even when enabled=true.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("vault.key"), [0x52u8; 32]).unwrap();
    crate::storage::save_settings(
        dir.path(),
        json!({
            "enabled": true,
            "routeId": "tor",
            "providers": [],
            "routes": [
                { "id": "tor", "kind": "proxy", "url": "tor://local", "enabled": true, "exhaustedUntil": 999999, "cooldownUntil": 888888, "failures": 4, "status": "used-up" }
            ]
        }),
    )
    .unwrap();
    native_vpn_common::clear_route_limits(dir.path(), "tor");
    let after = crate::storage::load_settings(dir.path()).unwrap();
    let tor = &after["routes"][0];
    assert_eq!(tor["cooldownUntil"], 0);
    assert_eq!(tor["failures"], 0);
    assert!(tor.get("exhaustedUntil").is_none());
    assert!(tor.get("status").is_none());

    // 3. Equal ports rejected in apply_settings.
    assert!(native_tor::parse_port_pair_valid(19050, 19051));
    assert!(!native_tor::parse_port_pair_valid(19050, 19050));
    assert!(native_lantern::parse_port_pair_valid(18127, 18128));
    assert!(!native_lantern::parse_port_pair_valid(18127, 18127));

    // 4. URnetwork checked() accepts both object {error:{message}} and plain string {error:"..."}.
    assert_eq!(
        native_urnetwork::checked(json!({ "error": { "message": "obj err" } })).unwrap_err(),
        "obj err"
    );
    assert_eq!(
        native_urnetwork::checked(json!({ "error": "str err" })).unwrap_err(),
        "str err"
    );
}

#[test]
fn diagnostics_hide_both_wireguard_keys_without_profile_access() {
    let private = b64_std_32(&[0xFF; 32]);
    let public = b64_std_32(&[0x42; 32]);
    let error = format!("private={private} public={public}");
    assert_eq!(
        super::native_diagnostics::redact(&error),
        "private=[redacted] public=[redacted]"
    );
}
