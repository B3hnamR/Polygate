//! Extra assertions made by the retired test wrappers, beyond result equality.
//! Verifier comparison counts are cross-checked by check-retired-contracts.mjs.
use serde_json::Value;
use std::collections::{HashMap, HashSet};

type Range = (String, String, usize, usize, Option<usize>);
#[derive(Default)]
pub(super) struct Audit {
    ranges: Vec<Range>,
    retries: HashMap<String, usize>,
    slots: HashSet<String>,
    pending: HashSet<String>,
    streams: HashSet<String>,
}

impl Audit {
    pub fn new() -> Self {
        let ranges: Vec<Range> =
            serde_json::from_str(include_str!("../../fixtures/parity/verifiers.json")).unwrap();
        let mut next = 1;
        for (_, _, start, end, _) in &ranges {
            assert_eq!(*start, next);
            assert!(end >= start);
            next = end + 1;
        }
        assert_eq!(next, 13692);
        Self {
            ranges,
            ..Self::default()
        }
    }

    pub fn inspect(
        &mut self,
        row: usize,
        args: &[&str],
        result: &str,
        capacity: usize,
        out: &[u8],
    ) {
        let i = self.ranges.partition_point(|r| r.3 < row);
        let verifier = self.ranges[i].0.as_str();
        if matches!(
            verifier,
            "verifyMcpBatches" | "verifyFreebuff" | "verifyProviderCatalog" | "verifyZaiRequests"
        ) && result.starts_with('-')
        {
            assert!(result[1..].parse::<usize>().unwrap() > capacity);
            *self.retries.entry(verifier.to_owned()).or_default() += 1;
        }
        let raw = || String::from_utf8(super::bytes(args[0])).unwrap();
        let json = || serde_json::from_str::<Value>(&raw()).unwrap();
        match verifier {
            "verifyMcpStreams" => match args[0] {
                "1" | "2" => assert!(self.streams.insert(result.to_owned())),
                "5" => assert!(self.streams.remove(args[1])),
                _ => assert!(self.streams.contains(args[1])),
            },
            "verifyMcpPending" => {
                let v = json();
                let c = &v["command"];
                let id = c["connection"].to_string();
                match c["kind"].as_str().unwrap() {
                    "open" => assert!(self.pending.insert(
                        String::from_utf8(out[..result.parse().unwrap()].to_vec()).unwrap()
                    )),
                    "close" => assert!(self.pending.remove(&id)),
                    _ => assert!(self.pending.contains(&id)),
                }
            }
            "verifyMcpDispatch" => assert!(!raw().contains("private")),
            "verifyMcpNames" | "verifyMcpRoutes" => assert!(!raw().contains("excluded")),
            "verifyFreebuff" => assert!(!raw().contains("private-handle")),
            "verifyFreebuffCatalog" => {
                let v = json();
                assert_eq!(v["op"], "catalog");
                let slot = v["slot"].as_str().unwrap();
                if v["command"]["action"] == "remove" {
                    assert!(self.slots.remove(slot));
                } else {
                    self.slots.insert(slot.to_owned());
                }
            }
            "verifyFreebuffSession" => excludes(
                &json()["row"],
                &["instanceId", "instance_id", "error", "message"],
            ),
            "verifyFreebuffProbe" => {
                let v = json();
                assert_eq!(v["op"], "probe");
                excludes(
                    &v["snapshot"],
                    &[
                        "token",
                        "cookie",
                        "instanceId",
                        "instance_id",
                        "fingerprintId",
                        "fingerprintHash",
                        "email",
                        "userId",
                        "name",
                        "countryBlockReason",
                        "message",
                        "error",
                    ],
                );
            }
            "verifyZaiMessages" => assert_eq!(json()["kind"], "zai-blocks"),
            "verifyZaiAnnotations" => assert_eq!(json()["kind"], "zai-annotate"),
            "verifyZaiRequests" => assert_eq!(json()["kind"], "zai"),
            "verifyDeepaiRequests" => assert_eq!(json()["kind"], "deepai"),
            "verifyCompaction" => assert_eq!(json()["kind"], "deepai-compact"),
            _ => {}
        }
    }

    pub fn finish(self) {
        assert!(self.slots.is_empty() && self.streams.is_empty() && self.pending.is_empty());
        assert_eq!(self.retries["verifyMcpBatches"], 1);
        for name in [
            "verifyFreebuff",
            "verifyProviderCatalog",
            "verifyZaiRequests",
        ] {
            assert!(self.retries[name] > 0);
        }
        for (name, expected) in [
            ("QwenQuota", 68),
            ("BuddyBalance", 48),
            ("McpDispatch", 80),
            ("McpBuiltins", 72),
            ("McpAccess", 840),
            ("McpClient", 32),
            ("McpRoutes", 280),
            ("McpEvents", 14),
            ("McpBatches", 83),
            ("McpProtocol", 15),
            ("McpNames", 422),
            ("ProviderCatalog", 31),
            ("ProviderPayload", 48),
            ("FreebuffCatalog", 208),
            ("FreebuffProbe", 18),
            ("FreebuffSession", 12),
            ("Economy", 24),
            ("DeepaiRequests", 26),
            ("ZaiRequests", 264),
            ("ZaiMessages", 26),
            ("ZaiAnnotations", 14),
            ("Compaction", 75),
            ("MessageStreams", 54),
            ("OpencodeIdentityPolicy", 39),
            ("OpencodeServerPolicy", 31),
            ("McpStreams", 105),
            ("Freebuff", 113),
        ] {
            let key = format!("verify{name}");
            let r = self.ranges.iter().find(|r| r.0 == key).unwrap();
            assert_eq!(r.4, Some(expected), "{key}");
            if matches!(name, "ZaiMessages" | "Compaction") {
                assert_eq!(r.3 - r.2 + 1, expected);
            }
        }
    }
}

fn excludes(value: &Value, fields: &[&str]) {
    let object = value.as_object().unwrap();
    for field in fields {
        assert!(!object.contains_key(*field), "unexpected field {field}");
    }
}
