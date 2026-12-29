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

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{
        Compression,
        write::{GzEncoder, ZlibEncoder},
    };

    #[test]
    fn fragmented_encodings_produce_the_same_completion() {
        let plain = b"data: {\"type\":\"delta\",\"text\":\"word\"}\n\n";
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(plain).unwrap();
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(plain).unwrap();
        // Node brotliCompressSync(plain)
        let br = vec![
            139, 18, 128, 100, 97, 116, 97, 58, 32, 123, 34, 116, 121, 112, 101, 34, 58, 34, 100,
            101, 108, 116, 97, 34, 44, 34, 116, 101, 120, 116, 34, 58, 34, 119, 111, 114, 100, 34,
            125, 10, 10, 3,
        ];
        let mut expected = None;
        for (encoding, bytes) in [
            ("identity", plain.to_vec()),
            ("gzip", gz.finish().unwrap()),
            ("deflate", zlib.finish().unwrap()),
            ("br", br),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_ENCODING, encoding.parse().unwrap());
            let mut decoder = Decoder::new(&headers).unwrap();
            let mut output = String::new();
            for byte in bytes.chunks(1) {
                let (part, end) = decoder.push(Some(byte)).unwrap();
                assert!(!end);
                output.push_str(&part);
            }
            let (tail, end) = decoder.push(None).unwrap();
            output.push_str(&tail);
            assert!(end && output.contains("word") && output.contains("[DONE]"));
            if let Some(first) = &expected {
                assert_eq!(first, &output);
            } else {
                expected = Some(output);
            }
        }
    }
}

#[cfg(test)]
#[path = "web_reader_tests.rs"]
mod web_reader_tests;
