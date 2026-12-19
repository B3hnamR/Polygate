use super::pairs::{sanitize, system};
use serde::Deserialize;
use serde_json::{Value, json};

const MIN: usize = 512;

#[derive(Deserialize)]
struct Budget {
    limit: usize,
    overhead: usize,
    costs: Vec<usize>,
    messages: Vec<Value>,
}

fn select(mut req: Budget) -> Option<(Vec<Value>, usize)> {
    let n = req.messages.len();
    let budget = req.limit.checked_sub(req.overhead + 256)?;
    if n < 2 || req.costs.len() != n || budget < 2 * MIN {
        return None;
    }
    let head = req
        .messages
        .iter()
        .position(|row| !system(row))
        .map_or(n, |i| i + 1);
    let mut used = req.costs[..head].iter().sum::<usize>();
    let mut tail = n;
    while tail > head && used + req.costs[tail - 1] <= budget {
        tail -= 1;
        used += req.costs[tail];
    }
    tail = tail.min(n - 1).max(head);
    let dropped = tail - head;
    if dropped > 0 {
        let note = format!(
            "[gateway] Earlier conversation trimmed ({dropped} messages omitted) to fit the upstream context window."
        );
        req.messages
            .splice(head..tail, [json!({"role":"user","content":note})]);
    }
    sanitize(&mut req.messages);
    Some((req.messages, dropped))
}

fn content(row: &Value) -> &str {
    row["content"].as_str().unwrap_or("")
}

fn largest(rows: &[Value]) -> Option<usize> {
    let (last, earlier) = rows.split_last()?;
    let mut best = None;
    let mut size = MIN;
    for (i, row) in earlier.iter().enumerate() {
        if !system(row) && content(row).len() > size {
            best = Some(i);
            size = content(row).len();
        }
    }
    best.or_else(|| (content(last).len() > MIN).then_some(earlier.len()))
}

// Match JS slice()'s UTF-16 offsets, including the three bytes counted for
// an unmatched leading surrogate. Never emit a partial scalar.
fn prefix(s: &str, units: usize) -> (usize, usize) {
    let mut left = units;
    for (i, c) in s.char_indices() {
        if left == 0 {
            return (i, i);
        }
        if left < c.len_utf16() {
            return (i, i + 3);
        }
        left -= c.len_utf16();
    }
    (s.len(), s.len())
}

fn shorten(s: &str, limit: usize, excess: usize) -> Option<String> {
    let target = s.len().saturating_sub(excess + 64).min(limit / 3);
    let cut = MIN.max(target.saturating_sub(48));
    if s.len() <= cut + 48 {
        return None;
    }
    let mut units = s.encode_utf16().count().min(cut);
    let end = loop {
        let (end, bytes) = prefix(s, units);
        if bytes <= cut {
            break end;
        }
        units = (units as f64 * 0.9).floor() as usize;
    };
    let next = format!(
        "{}\n...[gateway: {} bytes truncated]",
        &s[..end],
        s.len() - end
    );
    (next.len() < s.len()).then_some(next)
}

pub(crate) fn fit(input: Value) -> Option<Value> {
    let req: Budget = serde_json::from_value(input).ok()?;
    let limit = req.limit;
    let overhead = req.overhead;
    let Some((mut rows, dropped)) = select(req) else {
        return Some(json!({"changed":false}));
    };
    let mut size = overhead + serde_json::to_vec(&rows).ok()?.len() - 2;
    let mut truncated = 0;
    while size > limit && truncated < 64 {
        let Some(i) = largest(&rows) else { break };
        let Some(text) = shorten(content(&rows[i]), limit, size - limit) else {
            break;
        };
        let before = serde_json::to_vec(&rows[i]["content"]).ok()?.len();
        rows[i]["content"] = Value::String(text);
        size = size - before + serde_json::to_vec(&rows[i]["content"]).ok()?.len();
        truncated += 1;
    }
    if size > limit {
        return Some(json!({"changed":false}));
    }
    Some(json!({"changed":true,"messages":rows,"dropped":dropped,"truncated":truncated}))
}
