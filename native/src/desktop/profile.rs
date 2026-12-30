//! Production Windows builds opt in explicitly. Debug, fixture and preview
//! commands must never inherit an Electron user's writable profile.
use super::Prefs;
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) fn production(smoke: bool) -> bool {
    cfg!(all(
        windows,
        feature = "production-profile",
        not(debug_assertions),
        not(test)
    )) && !smoke
}

pub(super) fn location(root: &Path, production: bool) -> io::Result<PathBuf> {
    if production {
        let roaming = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("Cannot locate the Polygate roaming profile"))?;
        return Ok(roaming.join("Polygate"));
    }
    Ok(std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_STATE_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(".state"))
        .join("PolyGate-v2"))
}

pub(super) fn address(production: bool, smoke: bool, prefs: &Prefs) -> String {
    if smoke {
        return "127.0.0.1:14318".into();
    }
    if !production {
        return crate::gateway::ADDRESS.into();
    }
    let port = prefs
        .extra
        .get("port")
        .and_then(|v| v.as_u64())
        .filter(|p| (1024..=65535).contains(p))
        .unwrap_or(4317);
    format!("127.0.0.1:{port}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn production_uses_saved_port_and_preserves_old_desktop_fields() {
        let mut prefs: Prefs = serde_json::from_value(
            json!({"port":5342,"closeToTray":false,"fullBounds":{"x":23},"pinned":false}),
        )
        .unwrap();
        assert!(!prefs.close && !prefs.pinned);
        assert_eq!(address(true, false, &prefs), "127.0.0.1:5342");
        assert_eq!(address(false, false, &prefs), "127.0.0.1:14317");
        assert_eq!(address(true, true, &prefs), "127.0.0.1:14318");
        prefs.compact = true;
        let saved = serde_json::to_value(&prefs).unwrap();
        assert_eq!(saved["fullBounds"]["x"], 23);
        assert_eq!(saved["port"], 5342);
        assert_eq!(saved["closeToTray"], false);
        let old: Prefs = serde_json::from_value(json!({"close":false})).unwrap();
        assert!(!old.close);
        assert_eq!(address(true, false, &old), "127.0.0.1:4317");
        for bad in [json!(0), json!(65536), json!(-1), json!("invalid")] {
            let prefs: Prefs = serde_json::from_value(json!({"port":bad})).unwrap();
            assert_eq!(address(true, false, &prefs), "127.0.0.1:4317");
        }
    }
}
