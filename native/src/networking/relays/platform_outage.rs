//! Classify only platform-generated responses. Never copy a platform page,
//! deployment identifier, URL, or user content into saved route diagnostics.
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outage {
    Disabled,
    Gone,
    Daily,
    SitePaused,
}

impl Outage {
    pub fn message(self) -> &'static str {
        match self {
            Self::Disabled => {
                "Vercel has switched off this relay deployment. Check its project status."
            }
            Self::Gone => {
                "Vercel no longer has this deployment. Check the public URL or update the relay."
            }
            Self::Daily => {
                "Cloudflare has stopped this relay for today (error 1027). Try again after 00:00 UTC."
            }
            Self::SitePaused => {
                "Netlify has paused this relay after reaching a usage limit. Check its site status."
            }
        }
    }

    pub fn until(self, now: u64) -> u64 {
        const DAY: u64 = 86_400_000;
        now.saturating_add(if self == Self::Daily {
            DAY - now % DAY
        } else {
            DAY / 4
        })
    }

    pub fn vercel(code: &str) -> Option<Self> {
        match code {
            "DEPLOYMENT_DISABLED" | "DEPLOYMENT_PAUSED" | "DEPLOYMENT_BLOCKED" => {
                Some(Self::Disabled)
            }
            "DEPLOYMENT_NOT_FOUND" | "DEPLOYMENT_DELETED" => Some(Self::Gone),
            _ => None,
        }
    }

    pub fn page(server: &str, text: &str) -> Option<Self> {
        static DAILY: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)\berror code:?\s*1027\b").unwrap());
        static PAUSED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)(paused|suspended)[^.]{0,80}usage limit|usage limit[^.]{0,80}(paused|suspended)").unwrap()
        });
        let prefix: String = text.chars().take(2000).collect();
        if let Some(code) = prefix
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .find_map(Self::vercel)
        {
            return Some(code);
        }
        if DAILY.is_match(&prefix) {
            return Some(Self::Daily);
        }
        if (server.to_ascii_lowercase().contains("netlify")
            || prefix.to_ascii_lowercase().contains("netlify"))
            && PAUSED.is_match(&prefix)
        {
            return Some(Self::SitePaused);
        }
        None
    }
}

impl Outage {
    // Only rest a selected relay while a permitted standby can take over.
    // Re-read the route identity under the settings writer lock. A response
    // from an old deployment must never disable its replacement.
    pub fn rest(
        self,
        root: &std::path::Path,
        snapshot: &serde_json::Value,
        id: &str,
        standby: &str,
        now: u64,
    ) {
        let Some(old) = snapshot["routes"]
            .as_array()
            .and_then(|a| a.iter().find(|r| r["id"] == id && r["kind"] == "relay"))
        else {
            return;
        };
        let _ = crate::storage::update_settings(root, |settings| {
            let routes = settings["routes"].as_array_mut().ok_or(())?;
            if !routes.iter().any(|r| {
                r["id"] == standby
                    && r["id"] != id
                    && r["enabled"] != false
                    && r["paused"] != true
                    && r["cooldownUntil"].as_u64().unwrap_or_default() <= now
            }) {
                return Err(());
            }
            let row = routes.iter_mut().find(|r| r["id"] == id).ok_or(())?;
            if ["kind", "url", "token", "enabled"]
                .iter()
                .any(|k| row[*k] != old[*k])
            {
                return Err(());
            }
            let until = self.until(now);
            if row["cooldownUntil"].as_u64().unwrap_or_default() >= until {
                return Err(());
            }
            row["cooldownUntil"] = until.into();
            row["status"] = self.message().into();
            Ok(())
        });
    }
}

#[test]
fn old_outage_cannot_pause_a_replacement_or_shorten_an_existing_wait() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("vault.key"), [48u8; 32]).unwrap();
    let snapshot = json!({"providers":[],"routes":[{"id":"one","kind":"relay","url":"https://old.invalid/","token":"old","enabled":true},{"id":"two","kind":"relay","enabled":true}]});
    for (index, key, value) in [
        (0, "url", json!("https://replacement.invalid/")),
        (0, "token", json!("new")),
        (0, "cooldownUntil", json!(100_000_000)),
        (1, "enabled", json!(false)),
        (1, "cooldownUntil", json!(10000)),
    ] {
        let mut current = snapshot.clone();
        current["routes"][index][key] = value;
        crate::storage::save_settings(root, current.clone()).unwrap();
        Outage::Disabled.rest(root, &snapshot, "one", "two", 1000);
        let saved = crate::storage::load_settings(root).unwrap();
        assert_eq!(saved["routes"], current["routes"]);
    }
}
