use crate::storage::models::{self, Batch};
use std::{io, path::Path};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::mpsc,
};

// Keep SQLite lock waits off the admission and settlement loop. The worker
// waits for the matching acknowledgement before submitting another batch.
pub(super) struct Writer {
    send: mpsc::Sender<Batch>,
    pub replies: mpsc::Receiver<String>,
}

impl Writer {
    pub async fn start(root: &Path, pipe: &mut (impl AsyncWrite + Unpin)) -> io::Result<Self> {
        let mut db = models::open(root).await.map_err(io::Error::other)?;
        let rows = models::snapshot(&mut db).await.map_err(io::Error::other)?;
        let count = rows.len();
        for row in rows {
            let encoded = serde_json::to_string(&row).map_err(io::Error::other)?;
            pipe.write_all(format!("I row {encoded}\n").as_bytes())
                .await?;
        }
        pipe.write_all(format!("I ok {count}\n").as_bytes()).await?;
        let (send, mut batches) = mpsc::channel::<Batch>(1);
        let (results, replies) = mpsc::channel(1);
        tokio::spawn(async move {
            while let Some(batch) = batches.recv().await {
                let id = batch.id;
                let status = if batch.commit(&mut db).await.is_ok() {
                    "ok"
                } else {
                    "failed"
                };
                if results.send(format!("M{id} {status}\n")).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self { send, replies })
    }

    pub fn submit(&self, frame: &str) -> io::Result<()> {
        let batch = serde_json::from_str(frame)
            .map_err(|_| io::Error::other("Invalid model write frame"))?;
        self.send
            .try_send(batch)
            .map_err(|_| io::Error::other("Model writer unavailable"))
    }
}
