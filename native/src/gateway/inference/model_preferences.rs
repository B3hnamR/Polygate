//! Serialize preference publication without holding the model map across disk I/O.
use super::ModelRegistry;
use serde_json::{Map, Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Default)]
pub(super) struct Store {
    root: Option<PathBuf>,
    writer: Mutex<()>,
}

impl ModelRegistry {
    pub(in crate::gateway) fn with_preferences(root: &Path) -> Self {
        Self {
            preferences: Store {
                root: Some(root.to_owned()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub(in crate::gateway) fn apply_preferences(&self, snapshot: &Value) {
        let _lock = self
            .preferences
            .writer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // A catalog fetch can span multiple edits. Never replay a pre-fetch
        // snapshot in a vault-backed gateway, even when reloading fails.
        if let Some(root) = &self.preferences.root {
            if let Some(current) = crate::storage::load_settings(root) {
                self.publish_preferences(&current);
            }
        } else {
            self.publish_preferences(snapshot);
        }
    }

    pub(in crate::gateway) fn save_preferences(
        &self,
        root: &Path,
        id: &str,
        patch: Map<String, Value>,
    ) -> Result<(), ()> {
        let _lock = self.preferences.writer.lock().map_err(|_| ())?;
        let saved = crate::storage::update_settings(root, |settings| {
            let prefs = settings
                .as_object_mut()
                .ok_or(())?
                .entry("modelPreferences")
                .or_insert_with(|| json!({}));
            if prefs.is_null() {
                *prefs = json!({});
            }
            let row = prefs
                .as_object_mut()
                .ok_or(())?
                .entry(id)
                .or_insert_with(|| json!({}));
            if row.is_null() {
                *row = json!({});
            }
            row.as_object_mut().ok_or(())?.extend(patch);
            Ok::<_, ()>(json!({"modelPreferences":{(id):row}}))
        })
        .map_err(|_| ())??;
        self.publish_preferences(&saved);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gateway::{model_registry::ModelRecord, native_core_ui_routes, native_mcp_http},
        storage::{load_settings, save_settings},
    };
    use axum::{body::Body, http::Method};

    #[tokio::test]
    async fn model_edits_survive_stale_catalog_and_failed_preference_writes() {
        let (dir, mut state, _, _) = native_mcp_http::tests::fixture().await;
        let root = dir.path();
        state.models = std::sync::Arc::new(ModelRegistry::with_preferences(root));
        let reg = &state.models;
        reg.upsert(ModelRecord {
            id: "demo/a".into(),
            provider_id: "demo".into(),
            priority: 10,
            ..Default::default()
        });
        let mut snapshot = load_settings(root).unwrap();
        snapshot["modelPreferences"] = json!({"demo/a":{"priority":10,"score":15}});
        save_settings(root, snapshot.clone()).unwrap();
        let edit = |patch: Value| {
            native_core_ui_routes::try_handle(
                &state,
                &Method::POST,
                "/admin/model",
                Body::from(patch.to_string()),
            )
        };
        std::thread::scope(|scope| {
            for (field, val) in [("priority", 40), ("score", 80)] {
                scope.spawn(move || {
                    reg.save_preferences(
                        root,
                        "demo/a",
                        Map::from_iter([(field.into(), json!(val))]),
                    )
                    .unwrap()
                });
            }
        });
        reg.apply_preferences(&snapshot);
        let current = reg.get("demo/a").unwrap();
        assert_eq!((current.priority, current.score), (40, 80));
        let saved = load_settings(root).unwrap();
        assert_eq!(
            saved["modelPreferences"]["demo/a"],
            json!({"priority":40,"score":80})
        );
        assert_eq!(reg.pause_provider("demo", 9000., "rest"), 1);
        let mut malformed = saved.clone();
        malformed["modelPreferences"] = json!([]);
        save_settings(root, malformed.clone()).unwrap();
        assert_eq!(
            edit(json!({"id":"demo/a","priority":11,"resetCooldown":true}))
                .await
                .unwrap()
                .status(),
            400
        );
        assert_eq!(load_settings(root).unwrap(), malformed);
        assert_eq!(reg.get("demo/a").unwrap().priority, 40);
        assert_eq!(reg.get("demo/a").unwrap().cooldown_until, 9000.);
        save_settings(root, saved).unwrap();
        assert_eq!(
            edit(json!({"id":"demo/a","priority":12}))
                .await
                .unwrap()
                .status(),
            200
        );
        let after = reg.get("demo/a").unwrap();
        assert_eq!((after.priority, after.score), (12, 80));
        assert_eq!(
            load_settings(root).unwrap()["modelPreferences"]["demo/a"]["priority"],
            12
        );
    }
}
