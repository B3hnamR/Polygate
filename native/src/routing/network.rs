//! Synchronous route policy. The worker keeps identities, readiness probes and cursors.
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Ordered,
    Rotate,
    Fastest,
    Preferred,
    Standby,
}

#[derive(Deserialize)]
struct Row {
    available: bool,
    excluded: bool,
    latency: Option<f64>,
    #[serde(default)]
    preferred: bool,
    #[serde(default)]
    warp: bool,
    #[serde(default)]
    direct: bool,
}

#[derive(Deserialize)]
struct Choice {
    mode: Mode,
    cursor: u64,
    rows: Vec<Row>,
}

impl Choice {
    fn pick(&self) -> Option<usize> {
        let mut eligible = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.available && !r.excluded);
        let picked = match self.mode {
            Mode::Ordered => eligible.next(),
            Mode::Rotate => {
                let count = eligible.clone().count() as u64;
                eligible.nth(self.cursor.checked_rem(count)? as usize)
            }
            Mode::Fastest => eligible.min_by(|(_, a), (_, b)| {
                // A missing measurement wins. On ties retain the original order.
                a.latency
                    .partial_cmp(&b.latency)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            Mode::Standby => eligible.min_by_key(|(_, r)| (!r.warp, r.direct)),
            Mode::Preferred => eligible.min_by_key(|(_, r)| !r.preferred),
        };
        picked.map(|(i, _)| i)
    }
}

fn decide(bytes: &[u8]) -> i32 {
    match serde_json::from_slice::<Choice>(bytes) {
        Ok(choice) => choice.pick().map_or(-1, |i| i as i32),
        Err(_) => -2,
    }
}

/// # Safety
/// Caller keeps the buffer readable and immutable for this call.
/// Returns an input position, -1 if unavailable, or -2 for invalid input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_network_route_v1(ptr: *const u8, len: u64) -> i32 {
    if ptr.is_null() || len == 0 || len > i32::MAX as u64 {
        return -2;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: the caller owns this bounded slice for the duration of the call.
        decide(unsafe { std::slice::from_raw_parts(ptr, len as usize) })
    })
    .unwrap_or(-2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn network_policy_keeps_standby_order_and_large_cursor_precision() {
        let mut rows = json!([
            {"available":true,"excluded":false,"direct":true,"latency":0},
            {"available":true,"excluded":false,"preferred":true,"latency":22},
            {"available":true,"excluded":false,"warp":true}
        ]);
        let pick = |rows: &serde_json::Value, mode: &str, cursor: u64| {
            let input = json!({"rows":rows,"mode":mode,"cursor":cursor});
            decide(input.to_string().as_bytes())
        };
        assert_eq!(pick(&rows, "ordered", 0), 0);
        assert_eq!(pick(&rows, "preferred", 0), 1);
        assert_eq!(pick(&rows, "standby", 0), 2);
        assert_eq!(pick(&rows, "fastest", 0), 2);
        assert_eq!(pick(&rows, "rotate", 4_294_967_297), 2);
        rows[2]["latency"] = json!(0);
        assert_eq!(pick(&rows, "fastest", 0), 0);
        rows[2]["excluded"] = json!(true);
        assert_eq!(pick(&rows, "standby", 0), 1);
    }

    #[test]
    fn unavailable_and_tried_rows_do_not_take_turns() {
        let mut request = json!({"mode":"rotate","cursor":3,"rows":[
            {"available":false,"excluded":false},
            {"available":true,"excluded":false,"latency":5},
            {"available":true,"excluded":true},
            {"available":true,"excluded":false}
        ]});
        let pick = |v: &serde_json::Value| decide(v.to_string().as_bytes());
        assert_eq!(pick(&request), 3);
        request["mode"] = json!("fastest");
        assert_eq!(pick(&request), 3);
        request["rows"][3]["latency"] = json!(5);
        assert_eq!(pick(&request), 1);
        request["mode"] = json!("preferred");
        request["rows"][3]["preferred"] = json!(true);
        assert_eq!(pick(&request), 3);
        request["mode"] = json!("ordered");
        assert_eq!(pick(&request), 1);
        request["mode"] = json!("rotate");
        request["rows"] = json!([]);
        assert_eq!(pick(&request), -1);
        assert_eq!(decide(b"{}"), -2);
    }
}
