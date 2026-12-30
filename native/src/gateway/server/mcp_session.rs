//! An HTTP RPC owns one negotiated upstream session, including all catalog pages.
//! Retire it on completion, rejection, cancellation or loss of the caller.
use super::*;
use tokio::sync::oneshot;

pub(super) struct Session {
    pub id: String,
    close: Option<reqwest::RequestBuilder>,
}

impl Session {
    pub fn expired(&mut self) {
        self.close = None;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(close) = self.close.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                let _ = close.send().await;
            });
        }
    }
}

pub(super) async fn initialize(
    client: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
    timeout: Duration,
    payload: Value,
) -> Option<(Option<Session>, Value)> {
    let request = with_headers(client.post(url).timeout(timeout), headers)
        .header("accept", "application/json, text/event-stream")
        .json(&payload);
    let close = with_headers(client.delete(url).timeout(Duration::from_secs(2)), headers);
    // If disabled before the server delivers headers, give just this existing
    // handshake a bounded grace period to return its ID. Never dispatch a tool.
    let (mut tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        if tx.is_closed() {
            return;
        }
        let send = request.send();
        tokio::pin!(send);
        let response = tokio::select! {
            result=&mut send=>result,
            _=tx.closed()=> match tokio::time::timeout(Duration::from_secs(2), &mut send).await {
                Ok(result)=>result,
                Err(_)=>return,
            }
        };
        let Ok(response) = response else { return };
        if !response.status().is_success() {
            return;
        }
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.trim().is_empty())
            .map(|s| Session {
                id: s.into(),
                close: Some(close.header("mcp-session-id", s)),
            });
        let _ = tx.send((session, response));
    });
    let (session, response) = rx.await.ok()?;
    let doc = read_response(response, &payload["id"]).await.ok()?;
    if doc.get("error").is_some() {
        return None;
    }
    Some((session, doc))
}

#[cfg(test)]
#[path = "mcp_session_tests.rs"]
mod tests;
