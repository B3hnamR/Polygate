//! Merge asynchronous provider results while the vault write lock is held.
use serde_json::Value;
use std::path::Path;

pub fn commit(root: &Path, kind: &str, before: &Value, after: &Value) -> Result<Value, ()> {
    crate::storage::update_settings(root, |s| {
        let current = &mut s[kind];
        let changed = after.as_object().ok_or(())?;
        for (field, new) in changed {
            if new == &before[field] {
                continue;
            }
            if field == "accounts" {
                let rows = current[field].as_array_mut().ok_or(())?;
                for result in new.as_array().ok_or(())? {
                    let Some(id) = result["id"].as_str().filter(|v| !v.is_empty()) else {
                        continue;
                    };
                    let Some(old) = before[field]
                        .as_array()
                        .and_then(|a| a.iter().find(|r| r["id"] == id))
                    else {
                        continue;
                    };
                    if old == result {
                        continue;
                    }
                    let Some(row) = rows.iter_mut().find(|r| r["id"] == id) else {
                        continue;
                    };
                    if ["apiKey", "accessToken", "token"]
                        .iter()
                        .any(|k| row[*k] != old[*k])
                    {
                        continue;
                    }
                    for (key, value) in result.as_object().ok_or(())? {
                        if value != &old[key] && row[key] == old[key] {
                            row[key] = value.clone();
                        }
                    }
                    if let Some(obj) = row.as_object_mut() {
                        obj.retain(|key, value| {
                            result.get(key).is_some() || old.get(key) != Some(value)
                        });
                    }
                }
            } else if current[field] == before[field] {
                current[field] = new.clone();
            } else if current[field] != *new {
                return Err(());
            }
        }
        Ok(s.clone())
    })
    .map_err(|_| ())?
}

#[test]
fn concurrent_key_and_account_edits_survive_probe() {
    use serde_json::json;
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("vault.key"), [15u8; 32]).unwrap();
    let before = json!({"accounts":[{"id":"a","name":"old"},{"id":"b"}]});
    crate::storage::save_settings(d.path(), json!({"providers":[],"keys":[],"deepai":before}))
        .unwrap();
    crate::storage::update_settings(d.path(), |v| {
        v["keys"] = json!([{"id":"new"}]);
        v["deepai"]["accounts"] = json!([{"id":"a","name":"renamed"},{"id":"c"}]);
        Ok::<(), ()>(())
    })
    .unwrap()
    .unwrap();
    let out = commit(
        d.path(),
        "deepai",
        &before,
        &json!({"accounts":[{"id":"a","name":"old","status":"ready"},{"id":"b","status":"ready"}]}),
    )
    .unwrap();
    assert_eq!(out["keys"][0]["id"], "new");
    assert_eq!(
        out["deepai"]["accounts"],
        json!([{"id":"a","name":"renamed","status":"ready"},{"id":"c"}])
    );
}
