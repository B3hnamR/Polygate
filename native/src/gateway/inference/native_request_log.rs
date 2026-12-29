//! Flush once after the final attempt or after a streamed response is dropped.
use super::{
    native_diagnostics::{LogEvent, redact},
    native_metrics::RequestRecord,
    native_server::StandaloneState,
};
use serde_json::{Value, json};
use std::time::Instant;

pub struct RequestLog {
    state: StandaloneState,
    row: RequestRecord,
    attempts: Vec<Value>,
    started: Instant,
    skipped: Vec<String>,
    chain: Option<String>,
}
impl RequestLog {
    pub fn new(state: &StandaloneState, chain: Option<String>) -> Self {
        Self {
            state: state.clone(),
            row: RequestRecord::default(),
            attempts: vec![],
            started: Instant::now(),
            skipped: vec![],
            chain,
        }
    }
    pub fn skip(&mut self, model: &str, status: u16, message: &str) {
        self.skipped.push(model.into());
        self.row.status = status;
        self.row.error = redact(message);
    }
    pub fn relay_limit(&mut self, first: bool) {
        if let Some(attempt) = self.attempts.last_mut()
            && attempt["relay"] == true {
            attempt["newLimit"] = json!(first);
        }
    }

    pub fn record(&mut self, mut row: RequestRecord) {
        row.error = redact(&row.error);
        let mut attempt = row.detail.as_mut().and_then(|d| d.get_mut("outbound"))
            .map(Value::take).filter(Value::is_object).unwrap_or_else(||json!({}));
        let region = row.detail.as_ref().and_then(|d| d.pointer("/route/region"));
        let info = json!({"model":row.model,"accountId":row.account_id,"route":row.route,"region":region,"ms":row.ms,"error":row.error,"response":{"status":row.status},"input":row.input_tokens,"output":row.output_tokens});
        attempt.as_object_mut().unwrap().extend(info.as_object().unwrap().clone());
        if let Some(headers) = attempt.as_object_mut().unwrap().remove("responseHeaders") {
            attempt["response"]["headers"] = headers;
        }
        if let Some(route) = row.detail.as_ref().and_then(|d| d.get("route"))
            && route["kind"] == "relay" {
            attempt["relay"] = json!(true);
            if let Some(status) = route.get("platformStatus") {
                attempt["platformStatus"] = status.clone();
            }
        }
        self.attempts.push(attempt);
        row.input_tokens = row.input_tokens.saturating_add(self.row.input_tokens);
        row.output_tokens = row.output_tokens.saturating_add(self.row.output_tokens);
        if self.row.time != 0 {
            row.time = self.row.time
        }
        self.row = row;
    }
}
impl Drop for RequestLog {
    fn drop(&mut self) {
        if self.attempts.is_empty() {
            return;
        }
        let mut row = std::mem::take(&mut self.row);
        row.ms = self.started.elapsed().as_millis() as u64;
        let mut message = String::new();
        if let Some(chain) = &self.chain {
            message.push_str(&format!("{chain} → "));
        }
        message.push_str(&format!("{} via {}", row.model, row.route));
        if let Some(d) = row.detail.as_mut() {
            if let Some(region) = d.pointer("/route/region").and_then(Value::as_str) {
                message.push_str(&format!(" ({region})"))
            }
            d["model"] = json!(row.model);
            d["status"] = json!(row.status);
            d["attempts"] = Value::Array(std::mem::take(&mut self.attempts));
            d["skipped"] = json!(self.skipped);
            d["chain"] = json!(self.chain);
        }
        message.push_str(&format!(" → HTTP {} ({} ms)", row.status, row.ms));
        if !row.error.is_empty() {
            message.push_str(&format!(" · {}", row.error))
        }
        if !self.skipped.is_empty() {
            message.push_str(&format!(" · skipped {}", self.skipped.join(", ")))
        }
        self.state.events.push(LogEvent {
            id: 0,
            ts_ms: super::native_keys::now_ms(),
            level: match row.status {
                500.. => "error",
                400.. => "warn",
                _ => "info",
            }
            .into(),
            tag: "requests".into(),
            message,
            status: Some(row.status),
            provider: Some(row.provider.clone()),
        });
        self.state.metrics.record(row);
    }
}
