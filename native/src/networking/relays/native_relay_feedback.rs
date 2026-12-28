//! Evidence belongs to one HTTP response. Never attribute it to a later ping.
use super::platform_outage::Outage;
use axum::http::HeaderMap;
use std::net::IpAddr;

#[derive(Default, Debug)]
pub(super) struct Feedback {
    pub outage: Option<Outage>,
    pub platform_status: Option<u16>,
    pub confirmed: bool,
    pub runtime: bool,
    pub instance: Option<String>,
    pub egress: Option<IpAddr>,
    pub recycle: bool,
}

impl Feedback {
    pub fn read(headers: &HeaderMap) -> Self {
        let field = |key: &str| {
            headers
                .get(key)?
                .to_str()
                .ok()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let runtime = field("x-relay-runtime");
        let supported = matches!(
            runtime.and_then(|s| s.split_whitespace().next()),
            Some("bun" | "node-bun-ciphers")
        );
        Self {
            outage: None,
            platform_status: None,
            confirmed: false,
            runtime: runtime.is_some(),
            instance: field("x-relay-instance")
                .filter(|s| supported && s.len() <= 128)
                .map(str::to_owned),
            egress: field("x-relay-egress").and_then(|s| s.parse().ok()),
            recycle: field("x-relay-rotate") == Some("1"),
        }
    }

    pub fn capture(&mut self, headers: &HeaderMap, status: u16, url: &str) -> Result<(), String> {
        *self = Self::read(headers);
        if !self.runtime && status >= 400 {
            let code = headers.get("x-vercel-error").and_then(|h| h.to_str().ok());
            if let Some(outage) = code.and_then(Outage::vercel) {
                self.outage = Some(outage);
                self.platform_status = Some(status);
                return Err(outage.message().into());
            }
        }
        if !self.runtime
            && status == 200
            && headers
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.to_ascii_lowercase().starts_with("text/html"))
        {
            self.platform_status = Some(502);
            return Err(
                "Relay returned an HTML page. Check its public URL and deployment protection."
                    .into(),
            );
        }
        if let Some(reason) = self.platform_error(status, url) {
            self.platform_status = Some(status);
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = headers.get("location").and_then(|h| h.to_str().ok())
            {
                // Keep credentials, query tokens and fragments out of the dashboard.
                let destination = if location.starts_with('/') && !location.starts_with("//") {
                    "a path on the same address".to_string()
                } else if let Ok(to) = url::Url::parse(location)
                    && matches!(to.scheme(), "https" | "http")
                    && let Some(host) = to.host_str()
                {
                    format!("{host}{}", to.path()).chars().take(200).collect()
                } else {
                    return Err(reason);
                };
                return Err(format!(
                    "The site sent the request to {destination} (HTTP {status}) instead of answering it. The relay may be blocked. {reason}"
                ));
            }
            return Err(reason);
        }
        Ok(())
    }

    pub fn inspect_page(&mut self, status: u16, server: &str, text: &str) -> Result<(), String> {
        if status >= 400
            && !self.runtime
            && let Some(outage) = Outage::page(server, text)
        {
            self.outage = Some(outage);
            self.platform_status = Some(status);
            return Err(outage.message().into());
        }
        Ok(())
    }

    pub fn same_exit(&self, check: &Self) -> bool {
        let (Some(original), Some(probe)) = (&self.instance, &check.instance) else {
            return false;
        };
        original == probe
            && match (self.egress, check.egress) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }

    pub fn local_conflict(&self, status: u16) -> bool {
        status == 409 && self.instance.is_some() && self.recycle
    }

    pub fn should_rotate(&self, kind: &str, status: u16, raw: &str) -> bool {
        self.instance.is_some()
            && (self.local_conflict(status)
                || (status == 429
                    && (self.confirmed || super::native_routing::address_limit(kind, status, raw))))
    }

    pub fn platform_error(&self, status: u16, url: &str) -> Option<String> {
        // Only a relay runtime marker proves the request reached our relay code.
        // A Retry-After on an edge error (no x-relay-runtime) must not hide a
        // platform/SSO failure from failover.
        if self.runtime {
            return None;
        }
        match status {
            301 | 302 | 303 | 307 | 308 | 401 | 403
                if url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.domain().map(|d| d.ends_with(".vercel.app")))
                    .unwrap_or(false) =>
            {
                Some(format!(
                    "Relay access failed (HTTP {status}). Check the public deployment URL, access token and deployment protection. Use Update for an old Vercel alias."
                ))
            }
            301 | 302 | 303 | 307 | 308 => Some(format!(
                "Relay returned an unexpected redirect (HTTP {status}). Check its public URL."
            )),
            500..=599 => Some(format!(
                "Relay platform failed (HTTP {status}) before the relay answered."
            )),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_platform_sso_from_instance_conflict_and_provider_wait() {
        let mut h = HeaderMap::new();
        let platform = Feedback::read(&h);
        let mut html = HeaderMap::new();
        html.insert("content-type", "text/html; charset=utf-8".parse().unwrap());
        let mut feedback = Feedback::default();
        assert!(
            feedback
                .capture(&html, 200, "https://demo.vercel.app")
                .is_err()
        );
        assert_eq!(feedback.platform_status, Some(502));
        assert!(
            platform
                .platform_error(302, "https://demo.vercel.app")
                .unwrap()
                .contains("Update")
        );
        assert!(
            platform
                .platform_error(401, "https://demo.vercel.app")
                .is_some()
        );
        assert!(
            platform
                .platform_error(429, "https://demo.vercel.app")
                .is_none()
        );
        h.insert("x-relay-rotate", "1".parse().unwrap());
        h.insert("x-relay-instance", "abc".parse().unwrap());
        h.insert("x-relay-egress", "bad,1.2.3.4".parse().unwrap());
        assert!(!Feedback::read(&h).local_conflict(409));
        h.insert("x-relay-runtime", "bun 1.4".parse().unwrap());
        let reply = Feedback::read(&h);
        assert!(reply.local_conflict(409));
        assert!(reply.same_exit(&Feedback::read(&h)));
        h.insert("x-relay-instance", "another".parse().unwrap());
        assert!(!reply.same_exit(&Feedback::read(&h)));
        assert!(!reply.local_conflict(429));
        assert_eq!(reply.egress, None);
        assert!(
            platform
                .platform_error(401, "https://custom.example")
                .is_none()
        );
        assert!(!reply.should_rotate("openai", 429, "ip_blocked"));
        assert!(!reply.should_rotate("free", 429, "Free usage limit reached"));
        assert!(reply.should_rotate("free", 429, "ip_blocked"));
        h.insert("retry-after", "300".parse().unwrap());
        assert!(Feedback::read(&h).should_rotate("free", 429, "ip_blocked"));
        let mut confirmed = Feedback::read(&h);
        confirmed.confirmed = true;
        assert!(confirmed.should_rotate("free", 429, "Free usage limit reached"));
        h.insert("x-relay-runtime", "bun 1.4".parse().unwrap());
        let mut runtime_wait = Feedback::read(&h);
        runtime_wait.confirmed = true;
        assert!(
            runtime_wait
                .platform_error(503, "https://demo.vercel.app")
                .is_none()
        );
        let mut edge_wait = HeaderMap::new();
        edge_wait.insert("retry-after", "60".parse().unwrap());
        let edge = Feedback::read(&edge_wait);
        assert!(
            edge.platform_error(503, "https://demo.vercel.app")
                .is_some()
        );
        assert!(
            edge.platform_error(302, "https://demo.vercel.app")
                .is_some()
        );
        assert!(
            reply
                .platform_error(403, "https://demo.vercel.app")
                .is_none()
        );
    }
}

#[test]
fn relay_redirect_messages_strip_sensitive_components() {
    let mut feedback = Feedback::default();
    let mut headers = HeaderMap::new();
    let url = "https://demo.vercel.app";
    for status in [200, 429, 304] {
        assert!(feedback.capture(&headers, status, url).is_ok());
    }
    headers.insert(
        "location",
        "https://private:secret@blocked.example.net/denied?token=private#secret"
            .parse()
            .unwrap(),
    );
    let message = feedback.capture(&headers, 302, url).unwrap_err();
    assert!(message.contains("blocked.example.net/denied (HTTP 302)"));
    assert!(!message.contains("private") && !message.contains("secret"));
    headers.insert("location", "/elsewhere?secret".parse().unwrap());
    let message = feedback.capture(&headers, 308, url).unwrap_err();
    assert!(message.contains("a path on the same address (HTTP 308)"));
    assert!(!message.contains("secret"));
}

#[test]
fn deployment_codes_require_edge_evidence() {
    let mut headers = HeaderMap::new();
    let mut feedback = Feedback::default();
    let url = "https://example.vercel.app";
    for (status, code, hint) in [
        (402, "DEPLOYMENT_DISABLED", "switched off"),
        (404, "DEPLOYMENT_NOT_FOUND", "no longer has"),
    ] {
        headers.insert("x-vercel-error", code.parse().unwrap());
        assert!(
            feedback
                .capture(&headers, status, url)
                .unwrap_err()
                .contains(hint)
        );
        assert_eq!(feedback.platform_status, Some(status));
        assert!(feedback.capture(&headers, 200, url).is_ok());
        headers.insert("x-relay-runtime", "vercel-bun".parse().unwrap());
        assert!(feedback.capture(&headers, status, url).is_ok());
        assert!(feedback.platform_status.is_none());
        headers.remove("x-relay-runtime");
    }
}

#[test]
fn platform_pages_respect_runtime_evidence_and_expiry() {
    let now = 86_400_000 + 12345;
    for (status, server, page, expected) in [
        (
            402,
            "",
            "Payment required\nDEPLOYMENT_DISABLED\nfra1::private",
            Some(Outage::Disabled),
        ),
        (404, "", "DEPLOYMENT_DELETED", Some(Outage::Gone)),
        (429, "", "error code: 1027", Some(Outage::Daily)),
        (
            503,
            "Netlify",
            "<h1>Site not available</h1><p>This site was paused as it reached its usage limits.</p>",
            Some(Outage::SitePaused),
        ),
        (503, "", "Usage limits reached. Unrelated site paused", None),
        (429, "", "error code: 10270", None),
        (402, "", "NOT_DEPLOYMENT_DISABLED", None),
        (429, "", "rate limited", None),
        (200, "", "DEPLOYMENT_DISABLED", None),
    ] {
        for runtime in [false, true] {
            let mut feedback = Feedback {
                runtime,
                ..Default::default()
            };
            let result = feedback.inspect_page(status, server, page);
            assert_eq!(feedback.outage, expected.filter(|_| !runtime));
            if let Some(outage) = feedback.outage {
                let reason = result.unwrap_err();
                assert!(!reason.contains("private"));
                assert_eq!(
                    outage.until(now),
                    if outage == Outage::Daily {
                        172_800_000
                    } else {
                        now + 21_600_000
                    }
                );
            } else {
                assert!(result.is_ok());
            }
        }
    }
    assert_eq!(Outage::Daily.until(86_400_000), 172_800_000);
    let mut feedback = Feedback::default();
    for code in [
        "DEPLOYMENT_PAUSED",
        "DEPLOYMENT_BLOCKED",
        "DEPLOYMENT_DELETED",
        "FUNCTION_INVOCATION_FAILED",
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("x-vercel-error", code.parse().unwrap());
        let _ = feedback.capture(&headers, 500, "https://relay.invalid");
        assert_eq!(
            feedback.outage.is_some(),
            code != "FUNCTION_INVOCATION_FAILED"
        );
    }
}
