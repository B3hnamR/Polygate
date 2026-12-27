//! Bound both wire bytes and expanded bytes. Dropping the owned stream on
//! failure cancels the HTTP read before any partial list reaches the parser.
use super::MAX_LIST_BYTES;
use flate2::write::MultiGzDecoder;
use futures_util::{Stream, StreamExt};
use std::io::{self, Write};

const TOO_LARGE: &str = "Refused: proxy list exceeds 8,000,000 decoded bytes";

#[derive(Default)]
struct Limited(Vec<u8>);
impl Write for Limited {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_LIST_BYTES - self.0.len() {
            return Err(io::Error::other(TOO_LARGE));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) async fn read<S, B, E>(stream: S, encoding: &str) -> Result<Vec<u8>, String>
where
    S: Stream<Item = Result<B, E>>,
    B: AsRef<[u8]>,
{
    let mut plain = Limited::default();
    let mut compressed = match encoding.trim().to_ascii_lowercase().as_str() {
        "" | "identity" => None,
        "gzip" | "x-gzip" => Some(MultiGzDecoder::new(Limited::default())),
        _ => return Err("Unsupported proxy list encoding".into()),
    };
    futures_util::pin_mut!(stream);
    let mut remaining = MAX_LIST_BYTES;
    while let Some(part) = stream.next().await {
        let part = part.map_err(|_| "Proxy list download interrupted")?;
        let data = part.as_ref();
        remaining = remaining
            .checked_sub(data.len())
            .ok_or(if compressed.is_some() {
                "Compressed proxy list exceeds 8,000,000 bytes"
            } else {
                TOO_LARGE
            })?;
        match &mut compressed {
            Some(gzip) => gzip.write_all(data),
            None => plain.write_all(data),
        }
        .map_err(|e| e.to_string())?;
    }
    if let Some(gzip) = compressed {
        plain = gzip.finish().map_err(|e| e.to_string())?;
    }
    Ok(plain.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use std::{cell::Cell, rc::Rc};

    #[tokio::test]
    async fn decoded_ceiling_is_inclusive_and_failure_drops_the_source() {
        let first = b"8.8.8.8:80\n".to_vec();
        let data = vec![first.clone(), vec![b' '; MAX_LIST_BYTES - first.len()]];
        let exact = read(stream::iter(data.into_iter().map(Ok::<_, ()>)), "")
            .await
            .unwrap();
        assert_eq!(exact.len(), MAX_LIST_BYTES);
        assert_eq!(
            super::super::parse_proxy_text(std::str::from_utf8(&exact).unwrap(), "http", true)
                .0
                .len(),
            1
        );
        let polls = Rc::new(Cell::new(0));
        let counter = polls.clone();
        let input = stream::iter([
            Ok::<_, ()>(first),
            Ok(vec![0; MAX_LIST_BYTES - 11]),
            Ok(vec![0]),
            Ok(vec![0]),
        ])
        .inspect(move |_| counter.set(counter.get() + 1));
        assert_eq!(read(input, "identity").await.unwrap_err(), TOO_LARGE);
        assert_eq!(polls.get(), 3);
        assert_eq!(Rc::strong_count(&polls), 1);
    }
    #[tokio::test]
    async fn interrupted_body_never_returns_prior_records() {
        let input = stream::iter([
            Ok(b"8.8.8.8:80\n".to_vec()),
            Err("private URL"),
            Ok(vec![0]),
        ]);
        assert_eq!(
            read(input, "").await.unwrap_err(),
            "Proxy list download interrupted"
        );
    }
    #[tokio::test]
    async fn split_credentials_survive_while_tls_warnings_omit_login() {
        let source = "http://user:päss@8.8.8.8:80\nhttps://alice:secret@9.9.9.9:443";
        let bytes = read(
            stream::iter(source.as_bytes().chunks(1).map(Ok::<_, ()>)),
            "",
        )
        .await
        .unwrap();
        let (found, warn) =
            super::super::parse_proxy_text(std::str::from_utf8(&bytes).unwrap(), "https", true);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].proxy, "http://user:p%C3%A4ss@8.8.8.8:80");
        let warn = warn.unwrap();
        assert!(warn.contains("TLS-to-proxy") && !warn.contains("secret"));
    }
    #[tokio::test]
    async fn gzip_limit_counts_expanded_bytes_and_requires_complete_frames() {
        let zip = |size| {
            let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            writer.write_all(&vec![b' '; size]).unwrap();
            writer.finish().unwrap()
        };
        let large = zip(MAX_LIST_BYTES + 1);
        assert!(large.len() < 100_000);
        let input = stream::iter(large.chunks(29).map(Ok::<_, ()>));
        assert_eq!(read(input, "gzip").await.unwrap_err(), TOO_LARGE);
        let mut small = zip(21);
        assert_eq!(
            read(stream::iter([Ok::<_, ()>(small.clone())]), "gzip")
                .await
                .unwrap()
                .len(),
            21
        );
        small.pop();
        assert!(
            read(stream::iter([Ok::<_, ()>(small)]), "gzip")
                .await
                .is_err()
        );
    }
}
