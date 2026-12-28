//! Compatible endpoints get one smaller retry. Re-enter normal accounting
//! before sending it, including on an otherwise unrestricted key.
use super::{compatible_error, compatible_limits, kilo_service};
use serde_json::Value;

const ALIASES: [&str; 3] = ["max_tokens", "max_completion_tokens", "max_output_tokens"];

pub(super) fn clamp(chat: &mut Value, limit: u64) {
    if limit == 0 {
        return;
    }
    for key in ALIASES {
        if chat[key].as_f64().is_some_and(|n| n > limit as f64) {
            chat[key] = limit.into();
        }
    }
}

pub(super) fn reduced(kind: &str, chat: &Value, raw: &str) -> Option<u64> {
    match kind {
        "kilo" => (!kilo_service::clamp_keys(chat).is_empty())
            .then_some(kilo_service::KILO_CLAMPED_TOKENS),
        "openai" => {
            let requested = ALIASES
                .iter()
                .filter_map(|k| chat[*k].as_f64())
                .reduce(f64::max)?;
            let ceiling = compatible_error::inspect(raw).ceiling;
            let next = compatible_limits::pg_compatible_limit_v1(requested, ceiling.into(), 1);
            (next >= 256.0 && next < requested).then_some(next as u64)
        }
        _ => None,
    }
}
