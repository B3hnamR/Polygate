//! Retry helpers for transient OpenCode Free exit failures in the native Agent loop.
use super::native_server::StandaloneState;

pub(super) fn requires_backoff(status: u16, wait: u64) -> bool {
    status == 429 || wait > 0
}

pub(super) fn is_stream_cut(error: &str) -> bool {
    error
        .to_ascii_lowercase()
        .contains("upstream stream ended before a terminal event")
}

pub(super) fn rotate_away(state: &StandaloneState, region: Option<&str>, reason: &str) {
    let Some(region) = region.filter(|r| !r.is_empty()) else {
        return;
    };
    super::surfshark_opencode_pool::record_stream_failure(state, region, reason);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limits_stop_dispatch_even_without_a_wait_hint() {
        assert!(requires_backoff(429, 0));
        assert!(requires_backoff(429, 4343));
        assert!(requires_backoff(503, 60));
        assert!(!requires_backoff(503, 0));
    }

    #[test]
    fn detects_terminal_stream_cut_errors() {
        assert!(is_stream_cut(
            "Upstream stream ended before a terminal event"
        ));
        assert!(is_stream_cut(
            "upstream stream ended before a terminal event (retry)"
        ));
        assert!(!is_stream_cut("OpenCode Free refused this request (HTTP 429)"));
        assert!(!is_stream_cut("Gateway is paused."));
    }
}
