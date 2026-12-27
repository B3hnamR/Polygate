use crate::protocol::{Format, sse::Decoder};
use axum::body::Body;
use futures_util::stream::try_unfold;

// Poll the worker only as the client drains its body. Dropping this stream also
// drops the reqwest response, which propagates disconnects to the worker.
pub(super) fn convert(upstream: reqwest::Response, model: String, format: Format) -> Body {
    let state = (upstream, Decoder::new(format), model, false);
    Body::from_stream(try_unfold(
        state,
        |(mut response, mut decoder, model, eof)| async move {
            if eof {
                return Ok::<_, reqwest::Error>(None);
            }
            let start = decoder.push(&model, &[], false);
            if !start.is_empty() {
                return Ok(Some((start, (response, decoder, model, false))));
            }
            loop {
                let chunk = match response.chunk().await {
                    Ok(chunk) => chunk,
                    Err(error) => match decoder.disconnected() {
                        Some(out) if out.is_empty() => return Ok(None),
                        Some(out) => return Ok(Some((out, (response, decoder, model, true)))),
                        None => return Err(error),
                    },
                };
                let end = chunk.is_none();
                let out = decoder.push(&model, chunk.as_deref().unwrap_or_default(), end);
                if !out.is_empty() {
                    return Ok(Some((out, (response, decoder, model, end))));
                }
                if end {
                    return Ok(None);
                }
            }
        },
    ))
}
