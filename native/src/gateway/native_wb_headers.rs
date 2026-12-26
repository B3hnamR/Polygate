//! WorkBuddy outbound header profiles aligned with desktop clients (CN 5.13.2 / global 5.13.4).
//! Mirrors the RPC, login, billing, catalog and chat header families from the reference gateway.
#![allow(dead_code)]
use super::native_qw_wb_hubs::now_ms;
use serde_json::{Value, json};

pub(super) const WB_CN_VERSION: &str = "5.13.2";
pub(super) const WB_GLOBAL_VERSION: &str = "5.13.4";
pub(super) const WB_CLI_VERSION: &str = "2.185.0";
pub(super) const WB_SDK_VERSION: &str = "7.39.0";
pub(super) const WB_NODE_VERSION: &str = "v22.21.1";

pub(super) fn realm(site: &str) -> &'static str {
    if site == "cn" { "cn" } else { "global" }
}

pub(super) fn client_version(site: &str) -> &'static str {
    if site == "cn" {
        WB_CN_VERSION
    } else {
        WB_GLOBAL_VERSION
    }
}

pub(super) fn ua_brand(site: &str) -> &'static str {
    if site == "cn" { "WorkBuddy" } else { "workbuddy-ai" }
}

pub(super) fn client_product(site: &str) -> &'static str {
    if site == "cn" { "WorkBuddy" } else { "workbuddy-ai" }
}

/// RPC/REST + login device-code UA: `<brand>/<ver> <brand>/<ver> CLI/<cli>`.
pub(super) fn rpc_ua(site: &str) -> String {
    let v = client_version(site);
    let brand = ua_brand(site);
    format!("{brand}/{v} {brand}/{v} CLI/{WB_CLI_VERSION}")
}

/// Chat SDK UA: `WorkBuddy/<ver> <brand>/<ver> CLI/<cli>`.
pub(super) fn chat_ua(site: &str) -> String {
    let v = client_version(site);
    let brand = ua_brand(site);
    format!("WorkBuddy/{v} {brand}/{v} CLI/{WB_CLI_VERSION}")
}

pub(super) fn login_ua(site: &str) -> String {
    rpc_ua(site)
}

/// Login frontend host used for the device-code endpoints' `x-domain` header.
pub(super) fn frontend_host(site: &str) -> &'static str {
    match site {
        "cn" => "www.workbuddy.cn",
        "intl" => "www.codebuddy.ai",
        _ => "www.workbuddy.ai",
    }
}

/// Chat/X-Domain header: CN uses its desktop host, every global site uses `www.workbuddy.ai`.
pub(super) fn chat_domain(site: &str) -> &'static str {
    if site == "cn" {
        "www.workbuddy.cn"
    } else {
        "www.workbuddy.ai"
    }
}

/// Strips PolyGate's `cn:` / `global:` uid prefix for upstream identity headers.
pub(super) fn raw_uid(uid: &str) -> &str {
    uid.strip_prefix("cn:")
        .or_else(|| uid.strip_prefix("global:"))
        .unwrap_or(uid)
}

pub(super) fn trace_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub(super) fn span_id() -> String {
    trace_id()[..16].to_owned()
}

/// Stable conversation id (UUID-v7-shaped) derived from a session key.
pub(super) fn stable_conversation_id(key: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    let b = digest.as_ref();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&b[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn b64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = ((chunk[0] as u32) << 16)
            | ((*chunk.get(1).unwrap_or(&0) as u32) << 8)
            | (*chunk.get(2).unwrap_or(&0) as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(super) fn userinfo_header(uid: &str) -> String {
    let raw = raw_uid(uid);
    let payload = json!({ "uin": raw, "token_source": "bearer" });
    b64(payload.to_string().as_bytes())
}

type Headers = Vec<(String, String)>;

fn set(h: &mut Headers, k: &str, v: impl Into<String>) {
    h.push((k.to_owned(), v.into()));
}

fn apply(h: Headers, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    for (k, v) in h {
        req = req.header(k, v);
    }
    req
}

pub(super) fn apply_login_headers(
    req: reqwest::RequestBuilder,
    site: &str,
    endpoint: LoginEndpoint,
    access_token: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut h = login_common_headers(site);
    match endpoint {
        LoginEndpoint::State => {
            set(&mut h, "content-type", "application/json");
            set(&mut h, "x-domain", frontend_host(site));
            set(&mut h, "x-custom-channel-id", "unknown");
            for k in [
                "x-no-user-id",
                "x-no-enterprise-id",
                "x-no-department-info",
                "x-no-authorization",
            ] {
                set(&mut h, k, "true");
            }
        }
        LoginEndpoint::Token => {
            for k in [
                "x-no-user-id",
                "x-no-enterprise-id",
                "x-no-department-info",
                "x-no-authorization",
            ] {
                set(&mut h, k, "true");
            }
        }
        LoginEndpoint::Account => {
            set(&mut h, "x-domain", frontend_host(site));
            for k in ["x-no-user-id", "x-no-enterprise-id", "x-no-department-info"] {
                set(&mut h, k, "true");
            }
            if let Some(token) = access_token.filter(|t| !t.is_empty()) {
                set(&mut h, "authorization", format!("Bearer {token}"));
            }
        }
    }
    apply(h, req)
}

pub(super) enum LoginEndpoint {
    State,
    Token,
    Account,
}

fn login_common_headers(site: &str) -> Headers {
    let mut h = Headers::new();
    set(&mut h, "accept", "application/json, text/plain, */*");
    set(&mut h, "user-agent", login_ua(site));
    set(&mut h, "x-product", "SaaS");
    set(&mut h, "x-request-id", trace_id());
    h
}

fn client_identity_headers(h: &mut Headers, site: &str) {
    set(h, "x-client-version", client_version(site));
    set(h, "x-client-platform", "windows");
    set(h, "x-client-product", client_product(site));
}

fn maybe_device(h: &mut Headers, token: Option<&str>) {
    if let Some(t) = token.map(str::trim).filter(|t| !t.is_empty()) {
        set(h, "x-device-token", t);
    }
}

/// Reads the optional per-account Turing device token.
pub(super) fn account_device_token(acct: &Value) -> Option<&str> {
    acct.get("deviceToken")
        .or_else(|| acct.get("device_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

pub(super) fn apply_refresh_headers(
    req: reqwest::RequestBuilder,
    site: &str,
    uid: &str,
    access_token: &str,
    refresh_token: &str,
    device_token: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut h = Headers::new();
    set(&mut h, "accept", "application/json, text/plain, */*");
    set(&mut h, "content-type", "application/json");
    set(&mut h, "user-agent", rpc_ua(site));
    set(&mut h, "x-product", "SaaS");
    set(&mut h, "x-request-id", trace_id());
    set(&mut h, "x-domain", frontend_host(site));
    set(&mut h, "x-refresh-token", refresh_token);
    set(&mut h, "x-auth-refresh-source", "plugin");
    if !access_token.is_empty() {
        set(&mut h, "authorization", format!("Bearer {access_token}"));
    }
    if !uid.is_empty() {
        set(&mut h, "x-user-id", raw_uid(uid));
    }
    maybe_device(&mut h, device_token);
    client_identity_headers(&mut h, site);
    apply(h, req)
}

pub(super) fn apply_billing_headers(
    req: reqwest::RequestBuilder,
    site: &str,
    uid: &str,
    access_token: &str,
    backend_envelope: bool,
    device_token: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut h = Headers::new();
    set(&mut h, "authorization", format!("Bearer {access_token}"));
    set(&mut h, "accept", "application/json");
    set(&mut h, "content-type", "application/json");
    set(&mut h, "user-agent", "axios/1.16.1");
    set(&mut h, "x-request-id", trace_id());
    if backend_envelope {
        set(
            &mut h,
            "accept-language",
            if realm(site) == "cn" { "zh" } else { "en" },
        );
        set(&mut h, "x-domain", chat_domain(site));
    } else {
        set(&mut h, "x-domain", frontend_host(site));
    }
    if !uid.is_empty() {
        set(&mut h, "x-user-id", raw_uid(uid));
    }
    maybe_device(&mut h, device_token);
    client_identity_headers(&mut h, site);
    apply(h, req)
}

pub(super) fn apply_catalog_headers(
    req: reqwest::RequestBuilder,
    site: &str,
    uid: &str,
    access_token: &str,
    device_token: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut h = Headers::new();
    set(&mut h, "accept", "application/json, text/plain, */*");
    set(&mut h, "user-agent", rpc_ua(site));
    set(&mut h, "x-product", "SaaS");
    set(&mut h, "x-request-id", trace_id());
    set(&mut h, "x-domain", chat_domain(site));
    set(&mut h, "x-requested-with", "XMLHttpRequest");
    set(&mut h, "authorization", format!("Bearer {access_token}"));
    if !uid.is_empty() {
        set(&mut h, "x-user-id", raw_uid(uid));
    }
    maybe_device(&mut h, device_token);
    client_identity_headers(&mut h, site);
    apply(h, req)
}

pub(super) struct ChatIds {
    pub(super) conversation_id: String,
    pub(super) conversation_request_id: String,
    pub(super) message_id: String,
    pub(super) trace_id: String,
    pub(super) span_id: String,
    pub(super) parent_span_id: String,
}

impl ChatIds {
    pub(super) fn new(conversation_hint: Option<&str>, affinity: Option<&str>) -> Self {
        let conversation_id = conversation_hint
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                affinity
                    .filter(|s| !s.trim().is_empty())
                    .map(stable_conversation_id)
            })
            .unwrap_or_else(|| stable_conversation_id(&trace_id()));
        let parent_span_id = span_id();
        Self {
            conversation_id,
            conversation_request_id: trace_id(),
            message_id: trace_id(),
            trace_id: trace_id(),
            span_id: span_id(),
            parent_span_id,
        }
    }
}

pub(super) fn apply_chat_headers(
    req: reqwest::RequestBuilder,
    site: &str,
    uid: &str,
    access_token: &str,
    ids: &ChatIds,
    device_token: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut h = Headers::new();
    set(&mut h, "accept", "application/json");
    set(&mut h, "content-type", "application/json");
    set(&mut h, "authorization", format!("Bearer {access_token}"));
    set(&mut h, "user-agent", chat_ua(site));
    set(&mut h, "x-product", "SaaS");
    set(&mut h, "x-agent-purpose", "conversation");
    set(&mut h, "x-ide-name", "WorkBuddy");
    set(&mut h, "x-ide-type", "WorkBuddy");
    set(&mut h, "x-ide-version", client_version(site));
    set(
        &mut h,
        "x-private-data",
        if realm(site) == "cn" { "false" } else { "true" },
    );
    set(&mut h, "x-domain", chat_domain(site));
    if !uid.is_empty() {
        set(&mut h, "x-user-id", raw_uid(uid));
    }
    set(&mut h, "x-auth-method", "bearer");
    set(&mut h, "x-userinfo", userinfo_header(uid));
    maybe_device(&mut h, device_token);

    set(&mut h, "x-conversation-id", ids.conversation_id.clone());
    set(
        &mut h,
        "x-conversation-request-id",
        ids.conversation_request_id.clone(),
    );
    set(&mut h, "x-conversation-message-id", ids.message_id.clone());
    set(&mut h, "x-request-id", ids.message_id.clone());
    set(&mut h, "x-root-request-id", ids.conversation_request_id.clone());
    set(&mut h, "x-trace-id", ids.trace_id.clone());

    set(&mut h, "x-agent-type", "main");
    set(&mut h, "x-agent-intent", "craft");
    set(&mut h, "x-agent-core", "agent-cli");
    set(&mut h, "x-feature-module", "local-task");
    set(&mut h, "x-agent-runtime", "local-agent");
    set(&mut h, "x-stainless-lang", "js");
    set(&mut h, "x-stainless-package-version", WB_SDK_VERSION);
    set(&mut h, "x-stainless-os", "Windows");
    set(&mut h, "x-stainless-arch", "x64");
    set(&mut h, "x-stainless-runtime", "node");
    set(&mut h, "x-stainless-runtime-version", WB_NODE_VERSION);
    set(&mut h, "x-stainless-retry-count", "0");

    set(&mut h, "x-b3-traceid", ids.trace_id.clone());
    set(&mut h, "x-b3-spanid", ids.span_id.clone());
    set(&mut h, "x-b3-parentspanid", ids.parent_span_id.clone());
    set(&mut h, "x-b3-sampled", "1");
    set(
        &mut h,
        "b3",
        format!(
            "{}-{}-1-{}",
            ids.trace_id, ids.span_id, ids.parent_span_id
        ),
    );
    set(
        &mut h,
        "traceparent",
        format!("00-{}-{}-01", ids.trace_id, ids.span_id),
    );
    set(
        &mut h,
        "baggage",
        format!(
            "buddyId=,buddyName=,workbuddy.prompt_request_id={},workbuddy.client_send_time={},codebuddy.session_id={},workbuddy.client_platform=pc,codebuddy.conversation_request_id={},x-agent-intent=craft",
            ids.trace_id, now_ms(), ids.conversation_id, ids.conversation_request_id
        ),
    );

    client_identity_headers(&mut h, site);
    apply(h, req)
}

/// Maps an upstream origin/domain pair back to a WorkBuddy site id.
pub(super) fn site_for_hosts(origin: &str, domain: &str) -> &'static str {
    if origin.contains("workbuddy.cn")
        || domain.contains("workbuddy.cn")
        || origin.contains("codebuddy.cn")
        || domain.contains("codebuddy.cn")
    {
        "cn"
    } else if origin.contains("codebuddy.ai") || domain.contains("codebuddy.ai") {
        "intl"
    } else {
        "workbuddy"
    }
}

fn reasoning_requested(body: &Value) -> bool {
    if let Some(th) = body.get("thinking").and_then(Value::as_object) {
        match th.get("type").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "disabled" => return false,
            "enabled" => return true,
            _ => {}
        }
    }
    for key in ["reasoning_effort", "reasoningEffort"] {
        if let Some(v) = body.get(key).and_then(Value::as_str)
            && !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "none" | "off" | "disabled" | "disable")
        {
            return true;
        }
    }
    body.get("reasoning")
        .and_then(|r| r.get("effort"))
        .and_then(Value::as_str)
        .is_some_and(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "none" | "off" | "disabled" | "disable"))
}

fn message_initiator(body: &Value) -> &'static str {
    if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
        for msg in msgs.iter().rev() {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
            if role == "system" {
                continue;
            }
            if role == "tool" || role == "assistant" {
                return "agent";
            }
            if let Some(parts) = msg.get("content").and_then(Value::as_array)
                && parts.iter().any(|p| {
                    p.get("type").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase()
                        == "tool_result"
                })
            {
                return "agent";
            }
            return "user";
        }
    }
    "user"
}

/// Aligns an outbound chat body with desktop 5.13.x: drops client-only hints and
/// fills `cache_retention`, `reasoning_summary` and `extra_vars` when absent.
pub(super) fn inject_body_extras(body: &mut Value, conversation_id: &str) {
    let reasoning = reasoning_requested(body);
    let initiator = message_initiator(body);
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    for key in [
        "metadata",
        "conversation_id",
        "conversationId",
        "previous_response_id",
        "store",
        "prompt_cache_retention",
    ] {
        obj.remove(key);
    }
    if !obj.contains_key("cache_retention") {
        obj.insert("cache_retention".into(), json!("long"));
    }
    if !obj.contains_key("reasoning_summary") && reasoning {
        obj.insert("reasoning_summary".into(), json!("auto"));
    }
    if !obj.contains_key("extra_vars") {
        let harness = json!({
            "schemaVersion": 1,
            "harnessVersion": WB_CLI_VERSION,
            "stepIndex": 0,
            "contextWindowId": stable_conversation_id(conversation_id),
            "agent": { "depth": 0 }
        });
        obj.insert(
            "extra_vars".into(),
            json!({
                "initiator": initiator,
                "interactionType": "chat",
                "harnessMetadata": harness.to_string(),
            }),
        );
    }
}

/// Extracts a client-declared conversation id from the outbound chat body.
pub(super) fn body_conversation_id(body: &Value) -> Option<String> {
    ["conversation_id", "conversationId"]
        .iter()
        .find_map(|k| body.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Appends the desktop client's login-page parameters: `version` for every site and
/// `loginSessionId` for the CN platform (`platform=workbuddy`).
pub(super) fn decorate_auth_url(raw: &str, site: &str, session_id: &str) -> String {
    let Ok(mut url) = url::Url::parse(raw) else {
        return raw.to_owned();
    };
    let has_version = url.query_pairs().any(|(k, _)| k == "version");
    let has_session = url.query_pairs().any(|(k, _)| k == "loginSessionId");
    {
        let mut q = url.query_pairs_mut();
        if !has_version {
            q.append_pair("version", client_version(site));
        }
        if site == "cn" && !session_id.is_empty() && !has_session {
            q.append_pair("loginSessionId", session_id);
        }
    }
    url.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_names(site: &str, uid: &str, token: &str) -> Vec<(String, String)> {
        let ids = ChatIds::new(Some("conv-1"), None);
        let req = apply_chat_headers(
            reqwest::Client::new().post("http://127.0.0.1/"),
            site,
            uid,
            token,
            &ids,
            None,
        );
        req.build().unwrap().headers().iter().map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_owned())).collect()
    }

    #[test]
    fn chat_headers_cn_match_513x_contract() {
        let h = header_names("cn", "cn:u1", "tok");
        let get = |k: &str| h.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("user-agent"), Some("WorkBuddy/5.13.2 WorkBuddy/5.13.2 CLI/2.185.0"));
        assert_eq!(get("accept"), Some("application/json"));
        assert_eq!(get("x-domain"), Some("www.workbuddy.cn"));
        assert_eq!(get("x-product"), Some("SaaS"));
        assert_eq!(get("x-private-data"), Some("false"));
        assert_eq!(get("x-auth-method"), Some("bearer"));
        assert_eq!(get("x-agent-core"), Some("agent-cli"));
        assert_eq!(get("x-feature-module"), Some("local-task"));
        assert_eq!(get("x-client-product"), Some("WorkBuddy"));
        assert_eq!(get("x-client-version"), Some("5.13.2"));
        assert_eq!(get("x-user-id"), Some("u1"));
        assert!(get("x-userinfo").is_some());
        assert!(get("baggage").unwrap().contains("codebuddy.session_id=conv-1"));
    }

    #[test]
    fn chat_headers_global_match_513x_contract() {
        let h = header_names("intl", "global:u2", "tok");
        let get = |k: &str| h.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("user-agent"), Some("WorkBuddy/5.13.4 workbuddy-ai/5.13.4 CLI/2.185.0"));
        assert_eq!(get("x-domain"), Some("www.workbuddy.ai"));
        assert_eq!(get("x-private-data"), Some("true"));
        assert_eq!(get("x-client-product"), Some("workbuddy-ai"));
        assert_eq!(get("x-client-version"), Some("5.13.4"));
    }

    #[test]
    fn body_extras_align_with_513x() {
        let mut body = json!({
            "model": "glm-5",
            "store": true,
            "metadata": { "k": "v" },
            "reasoning_effort": "high",
            "messages": [{ "role": "user", "content": "hi" }]
        });
        inject_body_extras(&mut body, "conv-1");
        assert_eq!(body["cache_retention"], "long");
        assert_eq!(body["reasoning_summary"], "auto");
        assert!(body.get("store").is_none());
        assert!(body.get("metadata").is_none());
        assert_eq!(body["extra_vars"]["initiator"], "user");
        assert_eq!(body["extra_vars"]["interactionType"], "chat");
        let meta: Value = serde_json::from_str(
            body["extra_vars"]["harnessMetadata"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(meta["harnessVersion"], "2.185.0");
        assert_eq!(meta["stepIndex"], 0);
    }

    #[test]
    fn body_extras_skip_reasoning_summary_when_disabled() {
        let mut body = json!({
            "thinking": { "type": "disabled" },
            "messages": [{ "role": "user", "content": "hi" }]
        });
        inject_body_extras(&mut body, "conv-2");
        assert!(body.get("reasoning_summary").is_none());
        assert_eq!(body["extra_vars"]["initiator"], "user");
    }

    #[test]
    fn chat_headers_include_device_token_when_configured() {
        let ids = ChatIds::new(Some("conv-1"), None);
        let req = apply_chat_headers(
            reqwest::Client::new().post("http://127.0.0.1/"),
            "cn",
            "cn:u1",
            "tok",
            &ids,
            Some("dev-token-1"),
        );
        let req = req.build().unwrap();
        assert_eq!(req.headers()["x-device-token"], "dev-token-1");
    }

    #[test]
    fn login_state_headers_include_sentinels() {
        let req = apply_login_headers(
            reqwest::Client::new().post("http://127.0.0.1/"),
            "cn",
            LoginEndpoint::State,
            None,
        );
        let req = req.build().unwrap();
        assert_eq!(req.headers()["x-domain"], "www.workbuddy.cn");
        assert_eq!(req.headers()["x-custom-channel-id"], "unknown");
        assert_eq!(req.headers()["x-no-authorization"], "true");
        assert_eq!(req.headers()["x-product"], "SaaS");
        assert!(req.headers()["x-request-id"].len() == 32);
        assert!(req.headers().get("user-agent").unwrap().to_str().unwrap().starts_with("WorkBuddy/5.13.2"));
    }

    #[test]
    fn login_token_headers_have_no_domain_or_content_type() {
        let req = apply_login_headers(
            reqwest::Client::new().get("http://127.0.0.1/"),
            "intl",
            LoginEndpoint::Token,
            None,
        );
        let req = req.build().unwrap();
        assert!(req.headers().get("x-domain").is_none());
        assert!(req.headers().get("content-type").is_none());
        assert_eq!(req.headers()["x-no-user-id"], "true");
    }

    #[test]
    fn refresh_headers_include_plugin_source_and_domain() {
        let req = apply_refresh_headers(
            reqwest::Client::new().post("http://127.0.0.1/"),
            "cn",
            "cn:u1",
            "old",
            "rt",
            None,
        );
        let req = req.build().unwrap();
        assert_eq!(req.headers()["x-auth-refresh-source"], "plugin");
        assert_eq!(req.headers()["x-domain"], "www.workbuddy.cn");
        assert_eq!(req.headers()["x-user-id"], "u1");
        assert_eq!(req.headers()["authorization"], "Bearer old");
        assert_eq!(req.headers()["x-refresh-token"], "rt");
        assert!(req.headers().get("x-requested-with").is_none());
    }

    #[test]
    fn catalog_headers_include_xhr_and_identity() {
        let req = apply_catalog_headers(
            reqwest::Client::new().get("http://127.0.0.1/"),
            "cn",
            "cn:u1",
            "tok",
            None,
        );
        let req = req.build().unwrap();
        assert_eq!(req.headers()["x-requested-with"], "XMLHttpRequest");
        assert_eq!(req.headers()["x-client-version"], "5.13.2");
        assert_eq!(req.headers()["x-user-id"], "u1");
        assert_eq!(req.headers()["x-request-id"].len(), 32);
    }

    #[test]
    fn site_for_hosts_detects_codebuddy_and_workbuddy_cn() {
        assert_eq!(site_for_hosts("https://www.workbuddy.cn", ""), "cn");
        assert_eq!(site_for_hosts("", "www.codebuddy.cn"), "cn");
        assert_eq!(site_for_hosts("https://www.codebuddy.cn", "example.com"), "cn");
        assert_eq!(site_for_hosts("https://www.codebuddy.ai", ""), "intl");
        assert_eq!(site_for_hosts("https://www.workbuddy.ai", ""), "workbuddy");
    }
}
