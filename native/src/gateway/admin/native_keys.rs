//! Client API keys in native mode: who may call, how often, and what is left
//! of a key's token budget. Decisions come from the shared access, admission
//! and token ledger modules; this file connects them to the saved settings.
use super::access::{Access, Key, Request};
use super::admission::{Command, Queue};
use super::bounds::Bound;
use super::dashboard_auth::LoginGate;
use super::grants::{self, Permission};
use super::tokens::{Frame, Ledger, MAX_TOKENS};
use axum::http::{HeaderMap, StatusCode, header};
use ring::{hmac, rand::SystemRandom};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;

const SAVE_DELAY: Duration = Duration::from_secs(3);

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads a saved limit. Earlier v2 builds stored the dialog's text unchanged.
pub(super) fn whole(value: &Value) -> u64 {
    let number = match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    number.map_or(0, |n: f64| n.max(0.0) as u64).min(MAX_TOKENS)
}

fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub(super) fn new_secret() -> Result<String, ring::error::Unspecified> {
    let bytes: [u8; 24] = ring::rand::generate(&SystemRandom::new())?.expose();
    Ok(format!("pg_{}", hex(&bytes)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A request turned away, in the terms every client protocol can report.
#[derive(Clone, Debug)]
pub(super) struct Refusal {
    pub status: StatusCode,
    pub kind: &'static str,
    pub message: String,
    /// Seconds, sent as `Retry-After` when not zero.
    pub retry_after: u64,
}

impl Refusal {
    pub fn new(status: StatusCode, kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            kind,
            message: message.into(),
            retry_after: 0,
        }
    }

    fn limited(kind: &'static str, message: String, retry_after: u64) -> Self {
        Self {
            retry_after,
            ..Self::new(StatusCode::TOO_MANY_REQUESTS, kind, message)
        }
    }
}

/// An accepted key as it was saved when the request was checked.
#[derive(Clone)]
pub(super) struct ClientKey {
    // Only admission can attach the current in-memory identity.
    identity: Option<Arc<()>>,
    pub id: String,
    pub name: String,
    secret: String,
    limit: u64,
    rpm: u64,
    tpm: u64,
    budget: u64,
    models: Vec<String>,
    kinds: HashMap<String, String>,
}

impl ClientKey {
    pub fn read(saved: &Value) -> Self {
        let text = |field: &str| saved[field].as_str().unwrap_or_default().to_owned();
        let kinds = saved["modelGrantKinds"].as_object();
        Self {
            identity: None,
            id: text("id"),
            name: text("name"),
            secret: text("value"),
            limit: whole(&saved["limit"]),
            rpm: whole(&saved["rpm"]),
            tpm: whole(&saved["tpm"]),
            budget: whole(&saved["budget"]),
            models: saved["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(str::to_owned))
                .collect(),
            kinds: kinds
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect(),
        }
    }

    /// True when requests need a bounded output before they are sent.
    pub fn metered(&self) -> bool {
        self.budget > 0 || self.tpm > 0
    }

    pub fn may_use(&self, model: &str, upstream: &str) -> bool {
        grants::allowed(model, Some(upstream), &self.models, &self.kinds)
    }
}

#[derive(Clone, Default)]
struct Counter {
    identity: Arc<()>,
    used: u64,
    requests: u64,
    last_used: u64,
    unsaved: bool,
}

impl Counter {
    fn read(saved: &Value) -> Self {
        Self {
            identity: Arc::new(()),
            used: whole(&saved["used"]),
            requests: whole(&saved["requests"]),
            last_used: whole(&saved["lastUsed"]),
            unsaved: false,
        }
    }

    fn write(&self, saved: &mut Value) {
        saved["used"] = json!(self.used);
        saved["requests"] = json!(self.requests);
        if self.last_used > 0 {
            saved["lastUsed"] = json!(self.last_used);
        }
    }
}

struct Books {
    access: Access,
    ledger: Ledger,
    failures: LoginGate,
    /// Live totals. The vault copy trails them by a few seconds.
    counters: HashMap<String, Counter>,
}

#[derive(Default)]
struct Line {
    queue: Queue,
    waiting: HashMap<u64, oneshot::Sender<()>>,
}

impl Line {
    fn apply(&mut self, command: Command) -> Vec<(u64, bool)> {
        let decided = self.queue.apply(command);
        for (id, granted) in &decided {
            if let Some(caller) = self.waiting.remove(id)
                && *granted
            {
                let _ = caller.send(());
            }
        }
        decided
    }
}

struct Inner {
    books: Mutex<Books>,
    line: Mutex<Line>,
    tickets: AtomicU64,
    tagging: hmac::Key,
    saving: Mutex<()>,
    scheduled: AtomicBool,
}

#[derive(Clone)]
pub struct KeyGate(Arc<Inner>);

impl Default for KeyGate {
    fn default() -> Self {
        let mut seed = [0u8; 32];
        // Tags are compared only inside this process and never leave it.
        ring::rand::SecureRandom::fill(&SystemRandom::new(), &mut seed)
            .expect("the system random source is available");
        Self(Arc::new(Inner {
            books: Mutex::new(Books {
                access: Access::default(),
                ledger: Ledger::default(),
                failures: LoginGate::new(30, 300_000, 5000),
                counters: HashMap::new(),
            }),
            line: Mutex::default(),
            tickets: AtomicU64::new(1),
            tagging: hmac::Key::new(hmac::HMAC_SHA256, &seed),
            saving: Mutex::new(()),
            scheduled: AtomicBool::new(false),
        }))
    }
}

fn presented(headers: &HeaderMap) -> String {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    text(header::AUTHORIZATION.as_str())
        .and_then(|raw| {
            let (scheme, value) = raw.split_once(char::is_whitespace)?;
            scheme.eq_ignore_ascii_case("bearer").then(|| value.trim())
        })
        .filter(|value| !value.is_empty())
        .or_else(|| text("x-api-key"))
        .unwrap_or_default()
        .to_owned()
}

impl KeyGate {
    pub fn counts(&self)->(usize,usize){lock(&self.0.line).queue.counts()}
    /// Checks the caller's key. `count` is true for requests that reach a
    /// model: those use up one of the key's requests per minute.
    pub fn authorize(
        &self,
        root: &Path,
        headers: &HeaderMap,
        count: bool,
    ) -> Result<ClientKey, Refusal> {
        self.check(root, &presented(headers), count)
    }

    /// Reads the key again after a wait: it may have been changed or removed.
    pub fn renew(&self, root: &Path, key: &ClientKey) -> Result<ClientKey, Refusal> {
        self.check(root, &key.secret, false)
    }

    fn check(&self, root: &Path, secret: &str, count: bool) -> Result<ClientKey, Refusal> {
        let settings = crate::storage::load_settings(root).ok_or_else(|| {
            Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "gateway_error",
                "Polygate cannot read its settings",
            )
        })?;
        self.check_saved(root, &settings, secret, count)
    }

    pub(super) fn renew_saved(&self, root: &Path, settings: &Value, key: &ClientKey) -> Result<ClientKey, Refusal> {
        let original = key.identity.as_ref().ok_or_else(forbidden)?;
        let renewed = self.check_saved(root, settings, &key.secret, false)?;
        if !renewed.identity.as_ref().is_some_and(|id| Arc::ptr_eq(id, original)) {
            return Err(forbidden());
        }
        Ok(renewed)
    }

    fn check_saved(&self, root: &Path, settings: &Value, secret: &str, count: bool) -> Result<ClientKey, Refusal> {
        let saved: Vec<&Value> = settings["keys"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|k| k["value"].as_str().is_some_and(|v| !v.is_empty()))
            .collect();
        let tag = |value: &str| hex(hmac::sign(&self.0.tagging, value.as_bytes()).as_ref());
        let now = now_ms();
        let mut guard = lock(&self.0.books);
        let books = &mut *guard;
        let keys = saved
            .iter()
            .map(|k| {
                let id = k["id"].as_str().unwrap_or_default();
                let counter = books
                    .counters
                    .entry(id.to_owned())
                    .or_insert_with(|| Counter::read(k));
                Key {
                    id: id.to_owned(),
                    tag: tag(k["value"].as_str().unwrap_or_default()),
                    enabled: k["enabled"].as_bool().unwrap_or(true),
                    expires: whole(&k["expiresAt"]),
                    budget: whole(&k["budget"]),
                    used: counter.used,
                    rpm: whole(&k["rpm"]),
                    tpm: whole(&k["tpm"]),
                }
            })
            .collect();
        let request = Request {
            #[cfg(test)]
            id: 0,
            now,
            count,
            presented: tag(secret),
            keys,
        };
        let decision = books.access.decide(request, &mut books.ledger);
        let found = decision
            .split_once(':')
            .and_then(|(index, status)| Some((saved.get(index.parse::<usize>().ok()?)?, status)));
        let Some((entry, status)) = found else {
            let wait = books.failures.retry_after_secs(&super::client_address::current(), now);
            if wait > 0 {
                return Err(Refusal::limited(
                    "rate_limited",
                    "Too many invalid API keys from this address. Try again later.".into(),
                    wait,
                ));
            }
            books.failures.fail(&super::client_address::current(), now);
            return Err(Refusal::new(
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "Invalid gateway API key",
            ));
        };
        books.failures.clear(&super::client_address::current());
        let mut key = ClientKey::read(entry);
        key.identity = books.counters.get(&key.id).map(|c| c.identity.clone());
        let denied = |kind, message: String| Refusal::new(StatusCode::FORBIDDEN, kind, message);
        match status.split_once(':').unwrap_or((status, "")) {
            ("ok", _) => {}
            ("disabled", _) => {
                return Err(denied(
                    "permission_error",
                    "This API key is disabled".into(),
                ));
            }
            ("expired", _) => {
                return Err(denied(
                    "key_expired",
                    format!(
                        "This API key expired on {}",
                        super::native_zai_maint::local_date_parts(whole(&entry["expiresAt"]), 0.0)
                            .0
                    ),
                ));
            }
            ("budget", _) => {
                return Err(Refusal::limited(
                    "insufficient_quota",
                    format!(
                        "Token budget of {} reached for this key",
                        grouped(key.budget)
                    ),
                    0,
                ));
            }
            ("rpm", wait) => {
                return Err(Refusal::limited(
                    "rate_limit_error",
                    format!("Request rate limit of {}/min reached for this key", key.rpm),
                    wait.parse().unwrap_or(1),
                ));
            }
            ("rate", wait) => return Err(token_rate(&key, wait)),
            _ => {
                return Err(denied(
                    "permission_error",
                    "Client key access denied".into(),
                ));
            }
        }
        if count && let Some(counter) = books.counters.get_mut(&key.id) {
            counter.requests = (counter.requests + 1).min(MAX_TOKENS);
            counter.last_used = now;
            counter.unsaved = true;
            drop(guard);
            self.save_soon(root);
        }
        Ok(key)
    }

    /// Waits for a free slot under the gateway's and the key's own limit.
    pub async fn admit(
        &self,
        key: &ClientKey,
        settings: &Value,
        deadline: Duration,
    ) -> Result<Permit, Refusal> {
        let id = self.0.tickets.fetch_add(1, Ordering::Relaxed);
        let ready = {
            let mut line = lock(&self.0.line);
            let decided = line.apply(Command::Acquire {
                id,
                key: key.id.clone(),
                limit: key.limit,
                max: whole(&settings["maxConcurrent"]),
                capacity: settings["maxQueue"]
                    .as_null()
                    .map_or_else(|| whole(&settings["maxQueue"]), |()| 32),
            });
            match decided.first() {
                Some((_, true)) => None,
                Some((_, false)) => {
                    return Err(Refusal::limited(
                        "queue_full",
                        "Gateway queue is full. Retry shortly.".into(),
                        3,
                    ));
                }
                None => {
                    let (caller, ready) = oneshot::channel();
                    line.waiting.insert(id, caller);
                    Some(ready)
                }
            }
        };
        // Held from here on, so a caller that gives up also leaves the queue.
        let permit = Permit {
            gate: self.clone(),
            id,
        };
        if let Some(ready) = ready {
            let patience = Duration::from_millis(whole(&settings["queueWaitMs"]));
            let bounded = !patience.is_zero() && patience < deadline;
            let limit = if bounded { patience } else { deadline };
            if !matches!(tokio::time::timeout(limit, ready).await, Ok(Ok(()))) {
                return Err(if bounded {
                    Refusal::limited(
                        "queue_timeout",
                        "The gateway is busy; the request waited too long in the queue.".into(),
                        3,
                    )
                } else {
                    Refusal::new(
                        StatusCode::REQUEST_TIMEOUT,
                        "gateway_error",
                        "Request expired while queued",
                    )
                });
            }
        }
        Ok(permit)
    }

    /// Applies a changed gateway limit to requests already waiting.
    pub fn resize(&self, settings: &Value) {
        let max = whole(&settings["maxConcurrent"]);
        lock(&self.0.line).apply(Command::Configure { max });
    }

    /// Checks the token rate again after a wait, without counting a request.
    pub fn check_rate(&self, key: &ClientKey) -> Result<(), Refusal> {
        let frame = Frame::Check {
            id: 0,
            key: key.id.clone(),
            now: now_ms(),
            tpm: key.tpm,
        };
        match lock(&self.0.books).ledger.apply(frame) {
            Some((_, status)) if status == "ok" => Ok(()),
            Some((_, status)) => Err(token_rate(
                key,
                status.split_once(':').map_or("", |(_, wait)| wait),
            )),
            None => Err(unavailable()),
        }
    }

    /// Sets aside the most an attempt can use, before anything is sent.
    /// `bound` is given for metered keys and already includes `estimate`.
    pub fn reserve(
        &self,
        root: &Path,
        key: &ClientKey,
        model: (&str, &str),
        estimate: u64,
        bound: Option<Bound>,
    ) -> Result<Hold, Refusal> {
        let amount = match &bound {
            Some(bound) => bound.amount().ok_or_else(unbounded)?,
            None => 0,
        };
        let id = self.0.tickets.fetch_add(1, Ordering::Relaxed);
        let decision = {
            let mut guard = lock(&self.0.books);
            let books = &mut *guard;
            // A restore may have invalidated this authorization before dispatch.
            let used = books.counters.get(&key.id).ok_or_else(unavailable)?.used;
            books.ledger.apply(Frame::Reserve {
                id,
                key: key.id.clone(),
                now: now_ms(),
                permission: Permission {
                    model: model.0.to_owned(),
                    upstream: Some(model.1.to_owned()),
                    grants: key.models.clone(),
                    kinds: key.kinds.clone(),
                },
                amount,
                bound,
                used,
                budget: key.budget,
                tpm: key.tpm,
            })
        };
        let status = decision.map(|(_, status)| status).unwrap_or_default();
        let needs = format!(
            "This request needs a {} token allowance, exceeding this key's",
            grouped(amount)
        );
        match status.split_once(':').unwrap_or((&status, "")) {
            ("ok", _) => Ok(Hold {
                gate: self.clone(),
                root: root.to_owned(),
                key: key.id.clone(),
                id,
                estimate,
                allowance: key.metered().then_some(amount),
                settled: false,
            }),
            ("forbidden", _) => Err(forbidden()),
            ("invalid", _) => Err(unbounded()),
            ("budget", _) => {
                let label = if key.name.is_empty() {
                    key.id.as_str()
                } else {
                    key.name.as_str()
                };
                super::native_notifications::record_notice(
                    root,
                    "Token budget used up",
                    &format!("API key \"{label}\" has reached its token budget."),
                    "warning",
                    &format!("budget|{}", key.id),
                    600_000,
                    now_ms(),
                );
                Err(Refusal::limited(
                    "insufficient_quota",
                    format!(
                        "{needs} remaining token budget. Lower max_completion_tokens/max_tokens or increase the key budget."
                    ),
                    0,
                ))
            }
            ("rate", wait) => Err(token_rate(key, wait)),
            ("allowance", wait) => Err(Refusal::limited(
                "rate_limit_error",
                format!(
                    "{needs} {}/min token rate limit. Lower max_completion_tokens/max_tokens or wait for capacity.",
                    grouped(key.tpm)
                ),
                wait.parse().unwrap_or(1),
            )),
            _ => Err(unavailable()),
        }
    }

    fn settle(&self, root: &Path, key: &str, id: u64, tokens: u64) {
        let tokens = tokens.min(MAX_TOKENS);
        {
            let mut guard = lock(&self.0.books);
            guard.ledger.apply(Frame::Settle {
                id,
                now: now_ms(),
                tokens: Some(tokens),
                evidence: None,
            });
            if tokens == 0 {
                return;
            }
            let Some(counter) = guard.counters.get_mut(key) else {
                return;
            };
            counter.used = (counter.used + tokens).min(MAX_TOKENS);
            counter.unsaved = true;
        }
        self.save_soon(root);
    }

    /// Shows live totals in a settings copy that is about to be displayed.
    pub fn overlay(&self, settings: &mut Value) {
        let books = lock(&self.0.books);
        for saved in settings["keys"].as_array_mut().into_iter().flatten() {
            let id = saved["id"].as_str().unwrap_or_default();
            if let Some(counter) = books.counters.get(id) {
                counter.write(saved);
            }
        }
    }

    pub fn reset(&self, root: &Path, id: &str) {
        let _saving = lock(&self.0.saving);
        let zero = Counter {
            unsaved: true,
            ..Counter::default()
        };
        lock(&self.0.books).counters.insert(id.to_owned(), zero);
        self.save_soon(root);
    }

    pub(super) fn invalidate_identity(&self, id: &str) {
        if let Some(counter) = lock(&self.0.books).counters.get_mut(id) {
            counter.identity = Arc::new(());
        }
    }

    pub fn forget(&self, id: &str) {
        let _saving = lock(&self.0.saving);
        lock(&self.0.books).counters.remove(id);
    }

    /// Runs a restore. The totals in the restored settings replace the live ones.
    pub fn replacing(
        &self,
        restore: impl FnOnce() -> axum::response::Response,
    ) -> axum::response::Response {
        let _saving = lock(&self.0.saving);
        // Serialize admission with the restore so no hold can appear between
        // checking for in-flight work and installing the replacement totals.
        let mut books = lock(&self.0.books);
        if books.ledger.has_holds() {
            return super::direct::json_response(
                StatusCode::CONFLICT,
                json!({"error":{"message":"Wait for active requests to finish before restoring a backup.","type":"conflict"}}),
            );
        }
        let out = restore();
        if out.status().is_success() {
            books.counters.clear();
        }
        out
    }

    fn save_soon(&self, root: &Path) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.0.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let (gate, root) = (self.clone(), root.to_owned());
        runtime.spawn(async move {
            tokio::time::sleep(SAVE_DELAY).await;
            gate.0.scheduled.store(false, Ordering::Release);
            let _ = tokio::task::spawn_blocking(move || gate.save(&root)).await;
        });
    }

    /// Writes unsaved totals. They stay unsaved when the write fails, and go
    /// out with the next one.
    pub fn save(&self, root: &Path) {
        let _saving = lock(&self.0.saving);
        let changed: HashMap<String, Counter> = lock(&self.0.books)
            .counters
            .iter_mut()
            .filter_map(|(id, c)| std::mem::take(&mut c.unsaved).then(|| (id.clone(), c.clone())))
            .collect();
        if changed.is_empty() {
            return;
        }
        let saved = crate::storage::update_settings(root, |settings| {
            for key in settings["keys"].as_array_mut().into_iter().flatten() {
                if let Some(counter) = changed.get(key["id"].as_str().unwrap_or_default()) {
                    counter.write(key);
                }
            }
            Ok::<_, std::convert::Infallible>(())
        });
        if let Err(error) = saved {
            eprintln!("Could not save API key usage: {error}");
            let mut books = lock(&self.0.books);
            for id in changed.keys() {
                if let Some(counter) = books.counters.get_mut(id) {
                    counter.unsaved = true;
                }
            }
        }
    }
}

fn token_rate(key: &ClientKey, wait: &str) -> Refusal {
    Refusal::limited(
        "rate_limit_error",
        format!("Token rate limit of {}/min reached for this key", key.tpm),
        wait.parse().unwrap_or(1),
    )
}

pub(super) fn forbidden() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "permission_error",
        "This API key is not allowed to use that model",
    )
}

fn unbounded() -> Refusal {
    Refusal::new(
        StatusCode::BAD_REQUEST,
        "invalid_request_error",
        "Cannot establish a safe token allowance for this request",
    )
}

fn unavailable() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "gateway_error",
        "Token accounting unavailable",
    )
}

/// A running request's place. Dropping it lets the next one start.
pub(super) struct Permit {
    gate: KeyGate,
    id: u64,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut line = lock(&self.gate.0.line);
        line.waiting.remove(&self.id);
        line.apply(Command::Release { id: self.id });
    }
}

/// Tokens set aside for one attempt. Dropped without a result, for example when
/// the client leaves, it charges the estimated input.
pub(super) struct Hold {
    gate: KeyGate,
    root: PathBuf,
    key: String,
    id: u64,
    pub estimate: u64,
    /// The most this attempt may use, for a metered key.
    pub allowance: Option<u64>,
    settled: bool,
}

impl Hold {
    pub fn settle(mut self, tokens: u64) {
        // A malformed usage total must not turn into a maximum-size debit.
        self.close(if tokens > MAX_TOKENS {
            self.allowance.unwrap_or(self.estimate)
        } else {
            tokens
        });
    }

    fn close(&mut self, tokens: u64) {
        if !std::mem::replace(&mut self.settled, true) {
            self.gate.settle(&self.root, &self.key, self.id, tokens);
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.close(self.estimate);
    }
}

/// Every profile has at least one client key, as a call without one is refused.
/// Also lifts the old default limit of 4, once, as the original app does.
pub(super) fn prepare(root: &Path) -> std::io::Result<()> {
    let Some(settings) = crate::storage::load_settings(root) else {
        return Ok(());
    };
    let keyless = settings["keys"].as_array().is_none_or(Vec::is_empty);
    if !keyless && settings["noLimitDefaults"] == true {
        return Ok(());
    }
    let secret = new_secret().map_err(|_| std::io::Error::other("Cannot create a client key"))?;
    let edited = crate::storage::update_settings(root, |settings| {
        if settings["noLimitDefaults"] != true {
            settings["noLimitDefaults"] = json!(true);
            if settings["maxConcurrent"] == 4 {
                settings["maxConcurrent"] = json!(0);
            }
            for key in settings["keys"].as_array_mut().into_iter().flatten() {
                if key["limit"] == 4 {
                    key["limit"] = json!(0);
                }
            }
        }
        if keyless {
            settings["keys"] = json!([{ "id": uuid::Uuid::new_v4().to_string(),
                "name": "Local client", "value": secret, "enabled": true, "limit": 0 }]);
        }
        Ok::<_, std::convert::Infallible>(())
    })?;
    let Ok(()) = edited;
    Ok(())
}
