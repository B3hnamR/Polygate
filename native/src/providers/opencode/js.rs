//! JavaScript string and numeric rules shared by the OpenCode adapters.
pub(super) fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

// JSON.stringify uses fixed notation from 1e-6 up to (but excluding) 1e21.
// Keep the shortest round-tripping digits from serde_json.
pub(super) fn number(n: f64) -> String {
    if n == 0.0 {
        return "0".into();
    }
    let repr = serde_json::Value::from(n).to_string();
    let Some((mantissa, exponent)) = repr.split_once('e') else {
        return repr.strip_suffix(".0").unwrap_or(&repr).into();
    };
    let exp = exponent.parse::<i32>().expect("finite JSON exponent");
    if !(-6..21).contains(&exp) {
        return format!("{mantissa}e{exp:+}");
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let digits = mantissa.trim_start_matches('-').replace('.', "");
    if exp < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize));
    }
    let point = exp as usize + 1;
    if point >= digits.len() {
        return format!("{sign}{digits}{}", "0".repeat(point - digits.len()));
    }
    format!("{sign}{}.{}", &digits[..point], &digits[point..])
}

pub(super) fn numeric_string(s: &str) -> Option<f64> {
    let s = trim(s);
    for (prefix, radix) in [("0x", 16), ("0b", 2), ("0o", 8)] {
        if s.get(..2).is_some_and(|p| p.eq_ignore_ascii_case(prefix)) {
            let digits = &s[2..];
            if digits.is_empty() {
                return None;
            }
            return digits.chars().try_fold(0.0, |v, c| {
                Some(v * f64::from(radix) + f64::from(c.to_digit(radix)?))
            });
        }
    }
    s.parse().ok()
}
