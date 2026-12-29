//! Return -1 to pass a refusal through, 0 for an unnamed ceiling, or a token count.
use regex::Regex;
use serde::Deserialize;
use std::sync::LazyLock;

#[derive(Deserialize)]
struct Rules<T> {
    output: T,
    named: T,
    oversized: T,
    exclude: T,
}

static RULES: LazyLock<Rules<Regex>> = LazyLock::new(|| {
    let patterns: Rules<String> = serde_json::from_str(include_str!(
        "../../../../shared/providers/openai/refusal-patterns.json"
    ))
    .expect("invalid compatible refusal rules");
    let compile =
        |pattern: String| Regex::new(&format!("(?i){pattern}")).expect("invalid refusal pattern");
    Rules {
        output: compile(patterns.output),
        named: compile(patterns.named),
        oversized: compile(patterns.oversized),
        exclude: compile(patterns.exclude),
    }
});

pub(super) fn classify(message: &str) -> i32 {
    if !RULES.output.is_match(message) || RULES.exclude.is_match(message) {
        return -1;
    }
    if let Some(captures) = RULES.named.captures(message) {
        return captures[1]
            .replace(',', "")
            .parse::<i32>()
            .ok()
            .filter(|n| *n > 0 && *n <= 9_999_999)
            .unwrap_or(-1);
    }
    if RULES.oversized.is_match(message) {
        0
    } else {
        -1
    }
}

/// # Safety
/// Caller keeps the input readable and immutable for this call. No data is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_compatible_refusal_v1(ptr: *const u8, len: u64) -> i32 {
    if ptr.is_null() || len == 0 || len > isize::MAX as u64 {
        return -1;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: the caller supplies the live slice described above.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        std::str::from_utf8(bytes).map(classify).unwrap_or(-1)
    })
    .unwrap_or(-1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn named_output_limit_wordings_match_the_legacy_extractor() {
        for (msg, expected) in [
            (
                "max_tokens is too large: 32000. This model supports at most 16384 completion tokens, whereas you provided 32000.",
                16384,
            ),
            (
                "max_tokens: 32000 > 8192, which is the maximum allowed number of output tokens",
                0,
            ),
            ("Invalid max_output_tokens: maximum value is 65536", 65536),
            (
                "The requested output must be less than or equal to 4096 tokens",
                4096,
            ),
        ] {
            let digits = RULES
                .named
                .captures(msg)
                .map(|cap| cap[1].parse::<i32>().unwrap())
                .unwrap_or_default();
            assert_eq!(digits, expected);
        }
    }

    #[test]
    fn distinguishes_oversized_from_unrelated_parameters() {
        assert_eq!(classify("max_output_tokens maximum is 4096"), 4096);
        assert_eq!(classify("Max tokens too high"), 0);
        assert_eq!(classify("Unsupported parameter: max_tokens"), -1);
        assert_eq!(
            classify("maximum context length exceeded by max_tokens"),
            -1
        );
        assert_eq!(classify("max_tokens minimum is 256"), -1);
    }
}
