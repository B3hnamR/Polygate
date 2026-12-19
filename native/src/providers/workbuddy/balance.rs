//! Provider credit aggregation accepts only projected capacity fields.
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    cn: bool,
    previous: Option<f64>,
    rows: Vec<[Option<f64>; 4]>,
}

fn project(request: Request) -> Value {
    if request.rows.is_empty() {
        return json!({"error":"missing"});
    }
    let mut credits = 0.0;
    let mut total = 0.0;
    for [cycle, remaining, size, available] in request.rows {
        let pair = if request.cn && !cycle.is_some_and(|n| n > 0.0) {
            (size, available)
        } else {
            (cycle, remaining)
        };
        let (Some(limit), Some(left)) = pair else {
            return json!({"error":"invalid"});
        };
        credits += left;
        total += limit;
    }
    let delta = request
        .previous
        .filter(|&old| old != credits)
        .map(|old| credits - old);
    if !credits.is_finite() || !total.is_finite() || delta.is_some_and(|d| !d.is_finite()) {
        return json!({"error":"invalid"});
    }
    json!({"credits":credits,"total":total,"delta":delta})
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    serde_json::to_vec(&project(serde_json::from_slice(input).ok()?)).ok()
}

/// # Safety
/// Caller retains disjoint readable input and writable output for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_workbuddy_balance_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: caller provides the required disjoint live buffers.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sums_cn_packages_and_skips_unchanged_history() {
        let req = Request {
            cn: true,
            previous: Some(6.0),
            rows: vec![
                [Some(10.), Some(2.), Some(50.), Some(7.)],
                [Some(0.), None, Some(12.), Some(4.)],
            ],
        };
        assert_eq!(
            project(req),
            json!({"credits":6.0,"total":22.0,"delta":null})
        );
    }
    #[test]
    fn does_not_invent_zero_for_an_invalid_credit_report() {
        let req = Request {
            cn: false,
            previous: None,
            rows: vec![[Some(20.), None, None, None]],
        };
        assert_eq!(project(req)["error"], "invalid");
    }
}
