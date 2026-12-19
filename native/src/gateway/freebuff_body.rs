//! Decode upstream bytes on demand. A dropped response drops the upstream socket.
use super::freebuff_events::Events;
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
};
use brotli_decompressor::DecompressorWriter;
use flate2::write::{MultiGzDecoder, ZlibDecoder};
use futures_util::stream::try_unfold;
use std::io::{self, Write};

enum Decoder {
    Plain(Events),
    Gzip(Box<MultiGzDecoder<Events>>),
    Deflate(Box<ZlibDecoder<Events>>),
    Brotli(Box<DecompressorWriter<Events>>),
}
impl Decoder {
    fn new(headers: &HeaderMap) -> Result<Self, StatusCode> {
        let encodings = headers.get_all(header::CONTENT_ENCODING);
        let mut fields = encodings.iter();
        let encoding = fields
            .next()
            .map(|h| h.to_str())
            .transpose()
            .map_err(|_| StatusCode::BAD_GATEWAY)?
            .unwrap_or("identity");
        if fields.next().is_some() {
            return Err(StatusCode::BAD_GATEWAY);
        }
        let events = Events::default();
        match encoding.trim().to_ascii_lowercase().as_str() {
            "identity" | "" => Ok(Self::Plain(events)),
            "gzip" => Ok(Self::Gzip(Box::new(MultiGzDecoder::new(events)))),
            "deflate" => Ok(Self::Deflate(Box::new(ZlibDecoder::new(events)))),
            "br" => Ok(Self::Brotli(Box::new(DecompressorWriter::new(
                events, 8192,
            )))),
            _ => Err(StatusCode::BAD_GATEWAY),
        }
    }

    fn push(&mut self, chunk: Option<&[u8]>) -> io::Result<(String, bool)> {
        let events = match self {
            Self::Plain(events) => {
                if let Some(bytes) = chunk {
                    events.write_all(bytes)?;
                }
                events
            }
            Self::Gzip(d) => {
                if let Some(bytes) = chunk {
                    d.write_all(bytes)?;
                    d.flush()?;
                } else {
                    d.try_finish()?;
                }
                d.get_mut()
            }
            Self::Deflate(d) => {
                if let Some(bytes) = chunk {
                    d.write_all(bytes)?;
                    d.flush()?;
                } else {
                    d.try_finish()?;
                }
                d.get_mut()
            }
            Self::Brotli(d) => {
                if let Some(bytes) = chunk {
                    d.write_all(bytes)?;
                    d.flush()?;
                } else {
                    d.close()?;
                }
                d.get_mut()
            }
        };
        events.take(chunk.is_none())
    }
}

pub(super) fn convert(reply: reqwest::Response) -> Result<Body, StatusCode> {
    let decoder = Decoder::new(reply.headers())?;
    let stream = try_unfold(Some((reply, decoder)), |state| async move {
        let Some((mut reply, mut decoder)) = state else {
            return Ok::<_, io::Error>(None);
        };
        loop {
            let chunk = reply
                .chunk()
                .await
                .map_err(|_| io::Error::other("Freebuff stream interrupted"))?;
            let (output, end) = decoder.push(chunk.as_deref())?;
            if !output.is_empty() {
                let next = if end { None } else { Some((reply, decoder)) };
                return Ok(Some((output.into_bytes(), next)));
            }
            if end {
                return Ok(None);
            }
        }
    });
    Ok(Body::from_stream(stream))
}
