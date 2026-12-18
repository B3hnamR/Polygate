use crate::storage::{
    activity::Entry,
    models::{self, Batch},
};

use std::{io, path::Path};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::mpsc,
};

enum Write {
    Models(Batch),
    Request(History),
    Invalid(&'static str, u64),
}

#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum History {
    Append(Box<Entry>),
    Clear { id: u64 },
}

// Keep SQLite lock waits off the admission and settlement loop. The worker
// waits for the matching acknowledgement before submitting another batch.
pub(super) struct Writer {
    send: mpsc::Sender<Write>,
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
        let (send, mut batches) = mpsc::channel::<Write>(2);
        let (results, replies) = mpsc::channel(2);
        tokio::spawn(async move {
            let mut last_prune = 0;
            while let Some(write) = batches.recv().await {
                let (prefix, id, commit) = match write {
                    Write::Invalid(prefix, id) => {
                        if results
                            .send(format!("{prefix}{id} failed\n"))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    Write::Models(batch) => ("M", batch.id, batch.commit(&mut db).await),
                    Write::Request(History::Clear { id }) => (
                        "W",
                        id,
                        sqlx::query("DELETE FROM requests")
                            .execute(&mut db)
                            .await
                            .map(|_| ()),
                    ),
                    Write::Request(History::Append(entry)) => {
                        ("W", entry.id, entry.commit(&mut db, &mut last_prune).await)
                    }
                };
                let status = if commit.is_ok() { "ok" } else { "failed" };
                if results
                    .send(format!("{prefix}{id} {status}\n"))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(Self { send, replies })
    }

    pub fn submit(&self, frame: &str, request: bool) -> io::Result<()> {
        let write = if request {
            serde_json::from_str(frame).map(Write::Request)
        } else {
            serde_json::from_str(frame).map(Write::Models)
        }
        .or_else(|_| {
            // Reject invalid payloads individually without taking down admission.
            #[derive(serde::Deserialize)]
            struct Ticket {
                id: u64,
            }
            let ticket: Ticket = serde_json::from_str(frame)
                .map_err(|_| io::Error::other("Invalid database write ticket"))?;
            Ok::<_, io::Error>(Write::Invalid(if request { "W" } else { "M" }, ticket.id))
        })?;
        self.send
            .try_send(write)
            .map_err(|_| io::Error::other("Database writer unavailable"))
    }
}
