use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

#[test]
fn busy_port_is_skipped_without_touching_its_listener() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = server.local_addr().unwrap().port();
    // Reserve all other candidates. The OS may have reserved the entire
    // adjacent range, so no assertion depends on a second free socket.
    let others = (busy..=busy.saturating_add(299)).skip(1).collect();
    assert!(free_port(busy, &others).is_err());
    let mut client = TcpStream::connect(server.local_addr().unwrap()).unwrap();
    server.accept().unwrap().0.write_all(b"theirs").unwrap();
    let mut answer = [0; 6];
    client.read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"theirs");
}

#[test]
fn warp_pool_uses_requested_port_unless_reserved_and_never_wraps() {
    use crate::gateway::native_vpn_common::select_port;
    let empty = HashSet::new();
    assert_eq!(select_port(40000, &empty, |_| true).unwrap(), 40000);
    assert_eq!(
        select_port(40000, &HashSet::from([40000]), |_| true).unwrap(),
        40001
    );
    assert_eq!(select_port(40000, &empty, |p| p == 40299).unwrap(), 40299);
    assert!(select_port(40000, &empty, |p| p == 40300).is_err());
    assert_eq!(select_port(0, &empty, |_| true).unwrap(), 1);
    assert!(select_port(u16::MAX, &HashSet::from([u16::MAX]), |_| true).is_err());
}

#[test]
fn inspecting_warp_readiness_does_not_consume_a_pool_turn() {
    let mut state = WarpState::default();
    for port in [40102, 40101] {
        state.tunnels.insert(
            port,
            WarpTunnel {
                port,
                index: 0,
                endpoint: String::new(),
                split: false,
                egress: None,
                started_at: 1,
                child: None,
            },
        );
    }
    for expected in [40101, 40102, 40101] {
        for _ in 0..5 {
            assert_eq!(state.select_port(&Value::Null, false), Some(expected));
        }
        assert_eq!(
            state.select_port(&json!({"warp":{"engine":"disabled"}}), true),
            None
        );
        assert_eq!(state.select_port(&Value::Null, true), Some(expected));
    }
}

#[test]
fn automatic_warp_split_remembers_success_and_obeys_forced_modes() {
    for mode in ["", "auto"] {
        assert_eq!(split_order(mode, None), ["", "64:2:2048"]);
        assert_eq!(split_order(mode, Some(false)), ["", "64:2:2048"]);
        assert_eq!(split_order(mode, Some(true)), ["64:2:2048", ""]);
    }
    assert_eq!(split_order("on", Some(false)), ["64:2:2048"]);
    assert_eq!(split_order("off", Some(true)), [""]);
}

#[test]
fn warp_stop_clears_stale_status_only_on_the_managed_tunnel() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [20; 32]).unwrap();
    let peer = json!({"id":"other","enabled":true,"exhaustedUntil":99000,"status":"limited"});
    let settings = json!({"providers":[],"routeId":"direct","routes":[
        {"id":"warp","enabled":true,"managed":true,"exhaustedUntil":99000,"status":"Daily Free allowance used"},
        peer
    ]});
    crate::storage::save_settings(root, settings).unwrap();
    ensure_managed_route(
        root,
        ROUTE_ID,
        "Cloudflare WARP",
        "socks5://127.0.0.1:40000",
        false,
        true,
    );
    let after = crate::storage::load_settings(root).unwrap();
    assert_eq!(after["routes"][0]["exhaustedUntil"], 0);
    assert_eq!(after["routes"][0]["status"], "");
    assert_eq!(after["routes"][0]["enabled"], false);
    assert_eq!(after["routes"][1], peer);
}
