//! A zero decision leaves the original request or refusal untouched.
#[unsafe(no_mangle)]
pub extern "C" fn pg_compatible_limit_v1(requested: f64, ceiling: f64, retry: i32) -> f64 {
    if !requested.is_finite() || requested <= 0.0 || !ceiling.is_finite() || ceiling < 0.0 {
        return 0.0;
    }
    let lower = ceiling > 0.0 && ceiling < requested;
    match retry {
        0 if lower => ceiling,
        1 => {
            let next = if lower {
                ceiling
            } else {
                8192.0_f64.min(requested - 1.0)
            };
            if next >= 256.0 && next < requested {
                next
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::pg_compatible_limit_v1 as limit;
    #[test]
    fn only_reduce_the_requested_size() {
        assert_eq!(limit(32.0, 16.0, 0), 16.0);
        assert_eq!(limit(32.0, 0.0, 0), 0.0);
        assert_eq!(limit(256.0, 0.0, 1), 0.0);
        assert_eq!(limit(257.0, 0.0, 1), 256.0);
        assert_eq!(limit(32000.0, 16384.0, 1), 16384.0);
        assert_eq!(limit(32000.0, 0.0, 1), 8192.0);
        assert_eq!(limit(4096.0, 4096.0, 1), 4095.0);
        assert_eq!(limit(f64::NAN, 0.0, 1), 0.0);
    }
}
