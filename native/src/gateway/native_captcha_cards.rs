//! In-memory Z.ai slider captcha card hub for manual/autogen dashboard solving.
//! Mirrors `backend/providers/zai/captcha-cards.ts`: data-URL validation, size limits,
//! stale pruning, worker superseding, distance clamping, image serving, and async long-poll.
#![allow(dead_code)]
use super::deepai_http::decode_base64;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const STALE_CARD_MS: u64 = 10 * 60 * 1000;
const MIN_WAIT_MS: u64 = 1_000;
const MAX_WAIT_MS: u64 = 30_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone, Debug)]
struct WorkerMeta {
    kind: String,
    ip_source: String,
    proxy_used: String,
}

#[derive(Clone, Debug)]
pub struct CaptchaCardGeometry {
    pub bg_css_width: f64,
    pub bg_css_height: f64,
    pub puzzle_css_width: f64,
    pub puzzle_css_height: f64,
    pub puzzle_left_css: f64,
    pub puzzle_top_css: f64,
    pub max_distance: f64,
}

struct InternalCard {
    id: String,
    worker_id: String,
    kind: String,
    ip_source: String,
    proxy_used: String,
    email: String,
    attempt: u64,
    status: String,
    created_at: u64,
    updated_at: u64,
    geometry: CaptchaCardGeometry,
    bg_buf: Vec<u8>,
    bg_mime: String,
    piece_buf: Vec<u8>,
    piece_mime: String,
    pending_action: Option<Value>,
    notify: Arc<Notify>,
}

impl InternalCard {
    fn public_view(&self) -> Value {
        json!({
            "id": self.id,
            "workerId": self.worker_id,
            "kind": self.kind,
            "ipSource": self.ip_source,
            "proxyUsed": self.proxy_used,
            "email": self.email,
            "attempt": self.attempt,
            "status": self.status,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "geometry": {
                "bgCssWidth": self.geometry.bg_css_width,
                "bgCssHeight": self.geometry.bg_css_height,
                "puzzleCssWidth": self.geometry.puzzle_css_width,
                "puzzleCssHeight": self.geometry.puzzle_css_height,
                "puzzleLeftCss": self.geometry.puzzle_left_css,
                "puzzleTopCss": self.geometry.puzzle_top_css,
                "maxDistance": self.geometry.max_distance,
            },
        })
    }
}

#[derive(Default)]
struct HubInner {
    worker_meta: HashMap<String, WorkerMeta>,
    cards: HashMap<String, InternalCard>,
}

#[derive(Clone, Default)]
pub struct CaptchaCardHub {
    inner: Arc<Mutex<HubInner>>,
}

fn validate_data_url(raw: &str, label: &str) -> Result<(Vec<u8>, String), String> {
    let trimmed = raw.trim();
    if trimmed.len() < 11 || !trimmed[..11].eq_ignore_ascii_case("data:image/") {
        return Err(format!("Invalid {label} image data URL"));
    }
    let rest = &trimmed[11..];
    let Some(pos) = rest.find(';').filter(|&i| {
        rest.len() >= i + 8 && rest[i..i + 8].eq_ignore_ascii_case(";base64,")
    }) else {
        return Err(format!("Invalid {label} image data URL"));
    };
    let mime_part = &rest[..pos];
    let b64 = &rest[pos + 8..];
    let mime = match mime_part.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpeg" | "jpg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return Err(format!("Unsupported {label} image MIME type")),
    };
    let bytes = decode_base64(b64).map_err(|_| format!("Invalid {label} image base64 payload"))?;
    if bytes.is_empty() {
        return Err(format!("Empty {label} image payload"));
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!("{label} image exceeds 2 MiB limit"));
    }
    Ok((bytes, mime.to_owned()))
}

fn positive_finite(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
}

fn random_hex_id() -> String {
    let mut buf = [0u8; 12];
    let _ = SystemRandom::new().fill(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn prune_stale(inner: &mut HubInner, now: u64) {
    let stale: Vec<String> = inner
        .cards
        .iter()
        .filter(|(_, c)| now.saturating_sub(c.updated_at) > STALE_CARD_MS)
        .map(|(k, _)| k.clone())
        .collect();
    for id in stale {
        if let Some(mut card) = inner.cards.remove(&id) {
            card.pending_action = Some(json!({ "action": "abandon" }));
            card.notify.notify_waiters();
        }
    }
}

fn dispatch_action(card: &mut InternalCard, action: Value) {
    card.pending_action = Some(action);
    card.notify.notify_waiters();
}

impl CaptchaCardHub {
    pub fn register_worker(&self, worker_id: &str, kind: &str, ip_source: &str, proxy_used: &str) {
        let id = worker_id.trim();
        if id.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.worker_meta.insert(
            id.to_owned(),
            WorkerMeta {
                kind: if kind == "autogen" {
                    "autogen".to_owned()
                } else {
                    "manual".to_owned()
                },
                ip_source: if ip_source.is_empty() {
                    "direct".to_owned()
                } else {
                    ip_source.to_owned()
                },
                proxy_used: proxy_used.to_owned(),
            },
        );
    }

    pub fn clear_worker(&self, worker_id: &str) {
        let id = worker_id.trim();
        if id.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.worker_meta.remove(id);
        let card_ids: Vec<String> = inner
            .cards
            .iter()
            .filter(|(_, c)| c.worker_id == id)
            .map(|(k, _)| k.clone())
            .collect();
        for cid in card_ids {
            if let Some(mut card) = inner.cards.remove(&cid) {
                dispatch_action(&mut card, json!({ "action": "abandon" }));
            }
        }
    }

    pub fn publish(&self, input: &Value) -> Result<String, (u16, String)> {
        self.publish_at(input, now_ms())
    }

    pub fn publish_at(&self, input: &Value, now: u64) -> Result<String, (u16, String)> {
        let worker_id = input
            .get("workerId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if worker_id.is_empty() {
            return Err((400, "workerId is required".to_owned()));
        }
        let bg_raw = input.get("bgDataUrl").and_then(Value::as_str).unwrap_or("");
        let piece_raw = input
            .get("pieceDataUrl")
            .and_then(Value::as_str)
            .unwrap_or("");
        let (bg_buf, bg_mime) = validate_data_url(bg_raw, "background").map_err(|e| (400, e))?;
        let (piece_buf, piece_mime) =
            validate_data_url(piece_raw, "piece").map_err(|e| (400, e))?;

        let (Some(bg_w), Some(bg_h), Some(pz_w), Some(pz_h)) = (
            positive_finite(input.get("bgCssWidth")),
            positive_finite(input.get("bgCssHeight")),
            positive_finite(input.get("puzzleCssWidth")),
            positive_finite(input.get("puzzleCssHeight")),
        ) else {
            return Err((400, "Positive CSS dimensions are required".to_owned()));
        };
        let left = input
            .get("puzzleLeftCss")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .unwrap_or(0.0);
        let top = input
            .get("puzzleTopCss")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .unwrap_or(0.0);
        let max_distance = (bg_w - pz_w - left.max(0.0)).max(1.0);
        let attempt = input
            .get("attempt")
            .and_then(Value::as_u64)
            .filter(|&a| a >= 1)
            .unwrap_or(1);
        let email = input
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();

        let id = random_hex_id();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_stale(&mut inner, now);

        let superseded: Vec<String> = inner
            .cards
            .iter()
            .filter(|(_, c)| c.worker_id == worker_id)
            .map(|(k, _)| k.clone())
            .collect();
        for old_id in superseded {
            if let Some(mut old) = inner.cards.remove(&old_id) {
                dispatch_action(&mut old, json!({ "action": "superseded" }));
            }
        }
        let meta = inner.worker_meta.get(worker_id).cloned();
        inner.cards.insert(
            id.clone(),
            InternalCard {
                id: id.clone(),
                worker_id: worker_id.to_owned(),
                kind: meta
                    .as_ref()
                    .map_or_else(|| "manual".to_owned(), |m| m.kind.clone()),
                ip_source: meta
                    .as_ref()
                    .map_or_else(|| "direct".to_owned(), |m| m.ip_source.clone()),
                proxy_used: meta
                    .as_ref()
                    .map_or_else(String::new, |m| m.proxy_used.clone()),
                email,
                attempt,
                status: "waiting".to_owned(),
                created_at: now,
                updated_at: now,
                geometry: CaptchaCardGeometry {
                    bg_css_width: bg_w,
                    bg_css_height: bg_h,
                    puzzle_css_width: pz_w,
                    puzzle_css_height: pz_h,
                    puzzle_left_css: left,
                    puzzle_top_css: top,
                    max_distance,
                },
                bg_buf,
                bg_mime,
                piece_buf,
                piece_mime,
                pending_action: None,
                notify: Arc::new(Notify::new()),
            },
        );
        Ok(id)
    }

    pub fn list(&self, kind_filter: Option<&str>) -> Value {
        self.list_at(kind_filter, now_ms())
    }

    pub fn list_at(&self, kind_filter: Option<&str>, now: u64) -> Value {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        prune_stale(&mut inner, now);
        let mut all: Vec<&InternalCard> = inner.cards.values().collect();
        all.sort_by_key(|c| c.created_at);
        let mut manual = 0usize;
        let mut autogen = 0usize;
        let mut visible = Vec::new();
        for card in all {
            if card.kind == "autogen" {
                autogen += 1;
            } else {
                manual += 1;
            }
            if kind_filter.is_none_or(|k| k == card.kind) {
                visible.push(card.public_view());
            }
        }
        json!({
            "cards": visible,
            "count": visible.len(),
            "counts": { "manual": manual, "autogen": autogen },
        })
    }

    pub fn solve(&self, id: &str, distance: Option<f64>) -> Result<Value, (u16, String)> {
        let Some(raw) = distance.filter(|n| n.is_finite()) else {
            return Err((400, "Distance must be a finite number".to_owned()));
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(card) = inner.cards.get_mut(id) else {
            return Err((404, "Captcha card no longer exists".to_owned()));
        };
        let clamped = raw.clamp(1.0, card.geometry.max_distance);
        card.status = "solving".to_owned();
        card.updated_at = now_ms();
        dispatch_action(card, json!({ "action": "solve", "distance": clamped }));
        Ok(json!({ "ok": true, "id": id, "distance": clamped }))
    }

    pub fn refresh(&self, id: &str) -> Result<Value, (u16, String)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(card) = inner.cards.get_mut(id) else {
            return Err((404, "Captcha card no longer exists".to_owned()));
        };
        card.status = "refreshing".to_owned();
        card.updated_at = now_ms();
        dispatch_action(card, json!({ "action": "refresh" }));
        Ok(json!({ "ok": true, "id": id }))
    }

    pub fn abandon(&self, id: &str) -> Result<Value, (u16, String)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut card) = inner.cards.remove(id) else {
            return Err((404, "Captcha card no longer exists".to_owned()));
        };
        dispatch_action(&mut card, json!({ "action": "abandon" }));
        Ok(json!({ "ok": true, "id": id }))
    }

    pub fn resolve(&self, id: &str, _outcome: &str) -> Value {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut card) = inner.cards.remove(id) {
            dispatch_action(&mut card, json!({ "action": "superseded" }));
        }
        json!({ "ok": true })
    }

    pub fn image(&self, id: &str, which: &str) -> Result<(Vec<u8>, String), (u16, String)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(card) = inner.cards.get(id) else {
            return Err((404, "Captcha card no longer exists".to_owned()));
        };
        match which {
            "bg" => Ok((card.bg_buf.clone(), card.bg_mime.clone())),
            "piece" => Ok((card.piece_buf.clone(), card.piece_mime.clone())),
            _ => Err((404, "Invalid image kind".to_owned())),
        }
    }

    pub async fn wait(&self, id: &str, timeout_ms: u64) -> Value {
        self.wait_duration(
            id,
            Duration::from_millis(timeout_ms.clamp(MIN_WAIT_MS, MAX_WAIT_MS)),
        )
        .await
    }

    async fn wait_duration(&self, id: &str, wait_dur: Duration) -> Value {
        let (notify, already) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(card) = inner.cards.get_mut(id) else {
                return json!({ "action": "abandon" });
            };
            (card.notify.clone(), card.pending_action.take())
        };
        if let Some(action) = already {
            return action;
        }
        // Register the waiter before checking state again to eliminate lost wakeups.
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match inner.cards.get_mut(id) {
                Some(card) => {
                    if let Some(action) = card.pending_action.take() {
                        return action;
                    }
                }
                None => return json!({ "action": "superseded" }),
            }
        }
        let _ = tokio::time::timeout(wait_dur, notified).await;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.cards.get_mut(id) {
            Some(card) => card
                .pending_action
                .take()
                .unwrap_or_else(|| json!({ "pending": true })),
            None => json!({ "action": "superseded" }),
        }
    }

    pub fn parse_image_path(path: &str) -> Option<(&str, &str)> {
        let rest = path.strip_prefix("/admin/zai/captcha-cards/")?;
        let (id, which) = rest.split_once("/img/")?;
        if id.len() < 12
            || id.len() > 64
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || !matches!(which, "bg" | "piece")
        {
            return None;
        }
        Some((id, which))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_publish(worker_id: &str) -> Value {
        json!({
            "workerId": worker_id,
            "bgDataUrl": "data:image/png;base64,iVBORw0KGgo=",
            "pieceDataUrl": "data:image/webp;base64,UklGRg==",
            "bgCssWidth": 300.0,
            "bgCssHeight": 150.0,
            "puzzleCssWidth": 50.0,
            "puzzleCssHeight": 50.0,
            "puzzleLeftCss": 10.0,
            "puzzleTopCss": 20.0,
            "email": "test@example.com",
            "attempt": 2,
        })
    }

    #[tokio::test]
    async fn lifecycle_publish_list_img_solve_wait_refresh_abandon() {
        let hub = CaptchaCardHub::default();
        hub.register_worker("w1", "autogen", "proxy", "http://127.0.0.1:8080");
        let id = hub.publish_at(&sample_publish("w1"), 1_000).unwrap();
        assert_eq!(id.len(), 24);
        assert_eq!(
            CaptchaCardHub::parse_image_path(&format!("/admin/zai/captcha-cards/{id}/img/bg")),
            Some((id.as_str(), "bg"))
        );

        let listed = hub.list_at(Some("autogen"), 1_000);
        assert_eq!(listed["count"], 1);
        assert_eq!(listed["counts"]["autogen"], 1);
        assert_eq!(listed["cards"][0]["geometry"]["maxDistance"], 240.0);

        let (bg, bg_mime) = hub.image(&id, "bg").unwrap();
        assert!(!bg.is_empty());
        assert_eq!(bg_mime, "image/png");
        let (_, pz_mime) = hub.image(&id, "piece").unwrap();
        assert_eq!(pz_mime, "image/webp");

        // Solve clamps to maxDistance and wakes waiter immediately.
        let solved = hub.solve(&id, Some(999.0)).unwrap();
        assert_eq!(solved["distance"], 240.0);
        assert_eq!(
            hub.wait_duration(&id, Duration::from_millis(50)).await,
            json!({ "action": "solve", "distance": 240.0 })
        );

        // Concurrent wait wakes up when refresh is triggered.
        let hub2 = hub.clone();
        let id2 = id.clone();
        let waiter =
            tokio::spawn(async move { hub2.wait_duration(&id2, Duration::from_secs(2)).await });
        tokio::time::sleep(Duration::from_millis(15)).await;
        hub.refresh(&id).unwrap();
        assert_eq!(waiter.await.unwrap(), json!({ "action": "refresh" }));

        // Superseding old card replaces it and returns "superseded" to waiters.
        let hub3 = hub.clone();
        let old_id = id.clone();
        let old_id_wait = hub.publish_at(&sample_publish("w1"), 1_500).unwrap();
        let wait_old = tokio::spawn({
            let h = hub3.clone();
            let oid = old_id_wait.clone();
            async move { h.wait_duration(&oid, Duration::from_secs(2)).await }
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        let new_id = hub.publish_at(&sample_publish("w1"), 2_000).unwrap();
        assert_ne!(old_id, new_id);
        assert_eq!(wait_old.await.unwrap(), json!({ "action": "superseded" }));
        assert!(hub.image(&old_id_wait, "bg").is_err());

        // clear_worker removes cards and metadata for that worker.
        hub.clear_worker("w1");
        assert_eq!(hub.list_at(None, 2_000)["count"], 0);

        // Stale pruning drops expired cards.
        let _ = hub.publish_at(&sample_publish("w1"), 2_000).unwrap();
        let after = hub.list_at(None, 2_000 + STALE_CARD_MS + 1);
        assert_eq!(after["count"], 0);

        // Invalid data URL rejected with 400.
        let mut bad = sample_publish("w2");
        bad["bgDataUrl"] = json!("https://example.com/x.png");
        assert_eq!(hub.publish(&bad).unwrap_err().0, 400);
    }
}
