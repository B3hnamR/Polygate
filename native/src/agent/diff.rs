//! Render the Agent's single-hunk patch with bounded LCS and preview memory.
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Change {
    file: String,
    before: String,
    after: String,
}

fn table(a: &[&str], b: &[&str]) -> Option<Vec<u32>> {
    let cols = b.len() + 1;
    let size = (a.len() + 1).checked_mul(cols)?;
    if size > 1_000_000 {
        return None;
    }
    let mut lcs = vec![0; size];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            let k = i * cols + j;
            lcs[k] = if a[i] == b[j] {
                1 + lcs[k + cols + 1]
            } else {
                lcs[k + 1].max(lcs[k + cols])
            };
        }
    }
    Some(lcs)
}

// 200k UTF-16 code units fit in at most 600k UTF-8 bytes. The worker
// performs the exact code-unit cut, even at a surrogate pair boundary.
fn line(patch: &mut String, prefix: char, text: &str) {
    if patch.len() >= 600_000 {
        return;
    }
    patch.push(prefix);
    patch.push_str(text);
    if !text.ends_with('\n') {
        patch.push_str("\n\\ No newline at end of file\n")
    }
}

fn render(change: Change) -> Value {
    let Change {
        file,
        before,
        after,
    } = change;
    if before == after {
        return json!({"patch":"","additions":0,"deletions":0});
    }
    let a: Vec<_> = before.split_inclusive('\n').collect();
    let b: Vec<_> = after.split_inclusive('\n').collect();
    let start = a.iter().zip(&b).take_while(|(l, r)| l == r).count();
    let end = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(l, r)| l == r)
        .count();
    let x = &a[start..a.len() - end];
    let y = &b[start..b.len() - end];
    let context = start.min(3) + end.min(3);
    let from = start.saturating_sub(3);
    let range = |n: usize| if n + context == 0 { 0 } else { from + 1 };
    let mut patch = format!(
        "--- a/{file}\n+++ b/{file}\n@@ -{},{} +{},{} @@\n",
        range(x.len()),
        x.len() + context,
        range(y.len()),
        y.len() + context
    );
    for text in &a[from..start] {
        line(&mut patch, ' ', text)
    }
    let lcs = table(x, y);
    let cols = y.len() + 1;
    let (mut i, mut j, mut additions, mut deletions) = (0, 0, 0, 0);
    while i < x.len() || j < y.len() {
        if i < x.len() && j < y.len() && x[i] == y[j] {
            line(&mut patch, ' ', x[i]);
            i += 1;
            j += 1;
        } else if j < y.len()
            && (i == x.len()
                || lcs
                    .as_ref()
                    .is_some_and(|t| t[i * cols + j + 1] > t[(i + 1) * cols + j]))
        {
            line(&mut patch, '+', y[j]);
            j += 1;
            additions += 1;
        } else {
            line(&mut patch, '-', x[i]);
            i += 1;
            deletions += 1;
        }
    }
    for text in a[a.len() - end..].iter().take(3) {
        line(&mut patch, ' ', text)
    }
    if patch.len() > 200_000 {
        let mut units = 0;
        let mut cut = patch.len();
        for (index, c) in patch.char_indices() {
            if units >= 200_000 {
                cut = index;
                break;
            }
            units += c.len_utf16();
        }
        patch.truncate(cut);
    }
    json!({"patch":patch,"additions":additions,"deletions":deletions})
}

fn convert(input: &[u8]) -> Option<Vec<u8>> {
    let change: Change = serde_json::from_slice(input).ok()?;
    serde_json::to_vec(&render(change)).ok()
}

/// # Safety
/// Caller retains separate readable input and writable output until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_agent_diff_v1(
    input: *const u8,
    len: u64,
    out: *mut u8,
    capacity: u64,
) -> i32 {
    // SAFETY: disjoint buffers as required by the caller contract.
    unsafe { crate::provider_bridge::transform(convert, input, len, out, capacity) }
}
