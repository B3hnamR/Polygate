//! Literal host classification only. DNS resolution and redirect policy belong to the caller.
use std::net::IpAddr;

pub(super) fn is_local(host: &str) -> bool {
    let name = host.trim().trim_end_matches('.').trim_matches(['[', ']']);
    if let Ok(ip) = name.parse::<IpAddr>() {
        return match ip.to_canonical() {
            IpAddr::V4(ip) => {
                let [a, b, _, _] = ip.octets();
                ip.is_private()
                    || ip.is_loopback()
                    || ip.is_link_local()
                    || ip.is_multicast()
                    || a == 0
                    || (a == 100 && (64..=127).contains(&b))
            }
            IpAddr::V6(ip) => {
                ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
            }
        };
    }
    let lower = name.to_ascii_lowercase();
    !lower.contains('.')
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mapped_and_native_local_hosts_have_the_same_policy() {
        for (ip, local) in [
            ("172.16.0.1", true),
            ("172.32.0.1", false),
            ("169.254.0.2", true),
            ("100.64.0.1", true),
            ("100.127.0.1", true),
            ("100.128.0.1", false),
            ("0.0.0.1", true),
            ("203.0.113.2", false),
            ("127.0.0.1", true),
        ] {
            let mapped = format!("::ffff:{ip}");
            let parsed = url::Url::parse(&format!("http://[{mapped}]/")).unwrap();
            for host in [ip, &mapped, parsed.host_str().unwrap()] {
                assert_eq!(is_local(host), local, "{host}");
            }
        }
        for host in [
            "::1",
            "::",
            "fc00::1",
            "fdff::2",
            "fe80::1",
            "febf::1",
            "[::1]",
            "NAS.LAN.",
            "box",
            "printer.home.arpa",
        ] {
            assert!(is_local(host), "{host}");
        }
        for host in ["2001:db8::1", "api.example.org", "notlocal.example.com."] {
            assert!(!is_local(host), "{host}");
        }
    }
}
