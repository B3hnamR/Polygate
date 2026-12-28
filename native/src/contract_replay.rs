//! Offline replay of synthetic calls checked against the former TypeScript adapters.
use super::*;
use flate2::read::GzDecoder;
use std::io::{BufRead, BufReader};

mod assertions;

fn bytes(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2));
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn adapter_contracts() {
    let source = include_bytes!("../fixtures/parity/contracts.jsonl.gz");
    // The historical recorder interpreted a count of u32 positions as bytes.
    // Supplement the captured prefix with independent reference permutations.
    let orders: Vec<Vec<u32>> =
        serde_json::from_str(include_str!("../fixtures/parity/model-order.json")).unwrap();
    let mut orders = orders.into_iter();
    let mut audit = assertions::Audit::new();
    let mut count = 0;
    let mut observed = std::collections::BTreeMap::<String, usize>::new();
    let generated_call = regex::bytes::Regex::new(r#"\"call_id\":\"call_[0-9a-f]{12}\""#).unwrap();
    let mut sessions = std::collections::HashMap::<String, String>::new();
    for (i, line) in BufReader::new(GzDecoder::new(&source[..]))
        .lines()
        .enumerate()
    {
        let line = line.unwrap();
        let (name, args, expected, capacity, output): (&str, Vec<&str>, &str, usize, &str) =
            serde_json::from_str(&line).unwrap();
        *observed.entry(name.into()).or_default() += 1;
        assert!(capacity <= 1 << 20);
        let mut out = vec![0u8; capacity];
        let mut input = bytes_if_session(name, &args);
        let opening = input
            .as_ref()
            .is_some_and(|s| s.contains(r#""action":"open""#));
        let mut args = args;
        let encoded;
        if let Some(frame) = &mut input {
            for (recorded, current) in &sessions {
                *frame = frame.replace(recorded, current);
            }
            encoded = frame
                .as_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join("");
            args[0] = &encoded;
        }
        let actual = invoke(name, &args, &mut out);
        assert_eq!(actual, expected, "{name} contract {}", i + 1);
        audit.inspect(i + 1, &args, &actual, capacity, &out);
        if name == "order" {
            let positions = orders.next().expect("unrecorded model ranking");
            let full: Vec<u8> = positions.into_iter().flat_map(u32::to_le_bytes).collect();
            assert_eq!(out, full, "model positions at contract {}", i + 1);
        }
        let mut reference = bytes(output);
        if input.is_some() && !opening {
            let mut expected = String::from_utf8(reference).unwrap();
            for (recorded, current) in &sessions {
                expected = expected.replace(recorded, current);
            }
            reference = expected.into_bytes();
        }
        if opening {
            let old: String = serde_json::from_slice(&reference).unwrap();
            let id: String = serde_json::from_slice(&out[..reference.len()]).unwrap();
            assert!(uuid::Uuid::parse_str(&id).is_ok());
            assert!(!sessions.values().any(|other| other == &id));
            sessions.insert(old, id);
        } else if name == "payload" && generated_call.is_match(&reference) {
            assert_eq!(
                generated_call.replace_all(&out[..reference.len()], b"call".as_slice()),
                generated_call.replace_all(&reference, b"call".as_slice())
            );
        } else {
            assert!(
                out.starts_with(&reference),
                "{name} output mismatch at contract {}",
                i + 1
            );
        }
        count += 1;
    }
    audit.finish();
    assert!(orders.next().is_none());
    assert_eq!(count, 13691);
    let manifest = include_str!("../fixtures/parity/binding-counts.json");
    let expected: std::collections::BTreeMap<String, usize> =
        serde_json::from_str(manifest).unwrap();
    assert_eq!(observed, expected, "adapter coverage changed");
}

fn bytes_if_session(name: &str, args: &[&str]) -> Option<String> {
    if name != "mcpBridge" {
        return None;
    }
    let s = String::from_utf8(bytes(args[0])).ok()?;
    s.contains(r#""op":"session""#).then_some(s)
}

fn invoke(name: &str, args: &[&str], out: &mut [u8]) -> String {
    if name == "chatLimit" {
        return compatible_limits::pg_compatible_limit_v1(
            args[0].parse().unwrap(),
            args[1].parse().unwrap(),
            args[2].parse().unwrap(),
        )
        .to_string();
    }
    if name == "mcpStream" {
        let op = args[0].parse().unwrap();
        let id = args[1].parse().unwrap();
        let mut data = bytes(args[2]);
        let frame = if op == 4 { out } else { &mut data };
        // SAFETY: the decoder receives one live, exclusively borrowed slice.
        return unsafe {
            mcp::stream_bridge::pg_mcp_stream_v1(op, id, frame.as_mut_ptr(), frame.len() as u64)
        }
        .to_string();
    }
    let input = bytes(args[0]);
    let (ptr, len) = (input.as_ptr(), input.len() as u64);
    let (buf, cap) = (out.as_mut_ptr(), out.len() as u64);
    // SAFETY: each length comes from its own live allocation. Output is
    // disjoint from both input slices and no function retains the pointers.
    unsafe {
        match name {
            "session" => {
                let body = bytes(args[1]);
                dashboard_session::pg_dashboard_session_v1(
                    ptr,
                    len,
                    body.as_ptr(),
                    body.len() as u64,
                    buf,
                    cap,
                )
                .to_string()
            }
            "adminPolicy" => admin_policy::pg_admin_policy_v1(ptr, len, buf, cap).to_string(),
            "gate" => dashboard_throttle::pg_dashboard_gate_v1(ptr, len).to_string(),
            "authPolicy" => {
                dashboard_auth_policy::pg_dashboard_auth_policy_v1(ptr, len, buf, cap).to_string()
            }
            "diagnosticsPolicy" => {
                diagnostics_policy::pg_diagnostics_policy_v1(ptr, len, buf, cap).to_string()
            }
            "checklistPolicy" => pg_checklist_policy_v1(ptr, len, buf, cap).to_string(),
            "checksPolicy" => checks_policy::pg_checks_policy_v1(ptr, len, buf, cap).to_string(),
            "browserPolicy" => browser_policy::pg_browser_policy_v1(ptr, len, buf, cap).to_string(),
            "logbookPolicy" => logbook_policy::pg_logbook_policy_v1(ptr, len, buf, cap).to_string(),
            "exitPolicy" => exit_policy::pg_exit_policy_v1(ptr, len, buf, cap).to_string(),
            "backupPolicy" => backup_policy::pg_backup_policy_v1(ptr, len, buf, cap).to_string(),
            "schedule" => {
                provider_schedule::pg_provider_schedule_v1(ptr, len, buf, cap).to_string()
            }
            "qwenGeneratorPolicy" => {
                qwenwork_generator_policy::pg_qwenwork_generator_policy_v1(ptr, len, buf, cap)
                    .to_string()
            }
            "qwenPolicy" => qwenwork_policy::pg_qwenwork_policy_v1(ptr, len, buf, cap).to_string(),
            "qwenQuota" => qwenwork_quota::pg_qwenwork_quota_v1(ptr, len, buf, cap).to_string(),
            "buddyBalance" => {
                workbuddy_balance::pg_workbuddy_balance_v1(ptr, len, buf, cap).to_string()
            }
            "buddyPolicy" => {
                workbuddy_policy::pg_workbuddy_policy_v1(ptr, len, buf, cap).to_string()
            }
            "zaiPolicy" => zai_policy::pg_zai_policy_v1(ptr, len, buf, cap).to_string(),
            "zaiClaimsPolicy" => {
                zai_claims_policy::pg_zai_claims_policy_v1(ptr, len, buf, cap).to_string()
            }
            "zaiGeneratorPolicy" => {
                zai_generator_policy::pg_zai_generator_policy_v1(ptr, len, buf, cap).to_string()
            }
            "zaiImportPolicy" => {
                zai_import_policy::pg_zai_import_policy_v1(ptr, len, buf, cap).to_string()
            }
            "zaiMailPolicy" => {
                zai_mail_policy::pg_zai_mail_policy_v1(ptr, len, buf, cap).to_string()
            }
            "mcpDecoder" => mcp::decode::pg_mcp_decode_v1(ptr, len, buf, cap).to_string(),
            "mcpBridge" => mcp::pg_mcp_v1(ptr, len, buf, cap).to_string(),
            "freebuffPolicy" => freebuff::pg_freebuff_policy_v1(ptr, len, buf, cap).to_string(),
            "freebuffWire" => freebuff::wire::pg_freebuff_wire_v1(ptr, len, buf, cap).to_string(),
            "kiloPolicy" => kilo_policy::pg_kilo_policy_v1(ptr, len, buf, cap).to_string(),
            "keysPolicy" => keys_policy::pg_keys_policy_v1(ptr, len, buf, cap).to_string(),
            "toolargsPolicy" => {
                toolargs_policy::pg_toolargs_policy_v1(ptr, len, buf, cap).to_string()
            }
            "planPolicy" => plan_policy::pg_plan_policy_v1(ptr, len, buf, cap).to_string(),
            "deepaiPolicy" => deepai_policy::pg_deepai_policy_v1(ptr, len, buf, cap).to_string(),
            "deepaiIdentity" => {
                deepai_identity::pg_deepai_identity_v1(ptr, len, buf, cap).to_string()
            }
            "deepaiProxyPolicy" => {
                deepai_proxy_policy::pg_deepai_proxy_policy_v1(ptr, len, buf, cap).to_string()
            }
            "deepaiReply" => {
                payload_bridge::deepai::pg_deepai_reply_v1(ptr, len, buf, cap).to_string()
            }
            "frame" => messages_bridge::pg_messages_frame_v1(ptr, len, buf, cap).to_string(),
            "payload" => payload_bridge::pg_provider_payload_v1(ptr, len, buf, cap).to_string(),
            "catalog" => catalog_bridge::pg_provider_catalog_v1(ptr, len, buf, cap).to_string(),
            "order" => order_bridge::pg_model_order_v1(ptr, len, buf, cap).to_string(),
            "eligible" => eligibility::pg_network_eligible_v1(ptr, len).to_string(),
            "edgePolicy" => edge_policy::pg_edge_policy_v1(ptr, len, buf, cap).to_string(),
            "explainPolicy" => explain_policy::pg_explain_policy_v1(ptr, len, buf, cap).to_string(),
            "pickRoute" => network_route::pg_network_route_v1(ptr, len).to_string(),
            "opencodeBridgePolicy" => {
                opencode_bridge_policy::pg_opencode_bridge_policy_v1(ptr, len, buf, cap).to_string()
            }
            "opencodeIdentityPolicy" => {
                opencode_identity_policy::pg_opencode_identity_policy_v1(ptr, len, buf, cap)
                    .to_string()
            }
            "opencodeServerPolicy" => {
                opencode_server_policy::pg_opencode_server_policy_v1(ptr, len, buf, cap).to_string()
            }
            "inspectError" => {
                compatible_error::pg_compatible_error_v1(ptr, len, buf, cap).to_string()
            }
            "classifyRefusal" => compatible_refusal::pg_compatible_refusal_v1(ptr, len).to_string(),
            "encodeChat" => compatible_chat::pg_compatible_chat_v1(ptr, len, buf, cap).to_string(),
            "locatePage" => envelope::pg_compatible_page_v1(ptr, len).to_string(),
            _ => panic!("Unknown contract {name}"),
        }
    }
}

fn policy_reply(binding: &str, request: serde_json::Value) -> serde_json::Value {
    let encoded = request
        .to_string()
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("");
    let mut buffer = [0; 512];
    let len = invoke(binding, &[&encoded], &mut buffer)
        .parse::<usize>()
        .unwrap();
    assert!(len > 0 && len <= buffer.len());
    serde_json::from_slice(&buffer[..len]).unwrap()
}

#[test]
fn external_provider_boundaries_preserve_quota_and_tool_semantics() {
    use serde_json::json;
    for (starts, remaining, resets, eligible) in [
        (31_000, 1, 2000, true),
        (31_001, 1, 2000, false),
        (0, 0, 1000, true),
        (0, 0, 1001, false),
    ] {
        let reply = policy_reply(
            "zaiPolicy",
            json!({
                "op":"model_eligible", "now":1000, "plans":[{"status":"active","startsAt":1000,"endsAt":1001}],
                "hasQuotas":true, "quota":{"startsAt":starts,"remaining":remaining,"resetsAt":resets}
            }),
        );
        assert_eq!(reply, json!({"eligible":eligible}));
    }
    for (tool, name) in [
        (json!({"function":{"name":"  read  "}}), "read"),
        (json!({"name":" lookup "}), "lookup"),
        (json!({"function":{"name":false}}), ""),
    ] {
        let reply = policy_reply(
            "opencodeServerPolicy",
            json!({"op":"get_tool_name","tool":tool}),
        );
        assert_eq!(reply, json!({"name":name}));
    }
}

#[path = "reference_inventory.rs"]
mod reference_inventory;
