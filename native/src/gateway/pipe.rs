use super::admission::{Command, Queue};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::oneshot,
};

pub(super) async fn serve(
    stdout: impl tokio::io::AsyncRead + Unpin,
    mut stdin: impl tokio::io::AsyncWrite + Unpin,
    secret: String,
    ready: oneshot::Sender<std::io::Result<u16>>,
    state_dir: std::path::PathBuf,
    mut shutdown: oneshot::Receiver<()>,
) -> std::io::Result<()> {
    let mut lines = BufReader::new(stdout).lines();
    let mut ready = Some(ready);
    let mut queue = Queue::default();
    let mut access = super::access::Access::default();
    let auth = format!("PGA {secret} ");
    let mut ledger = super::tokens::Ledger::default();
    let tokens = format!("PGT {secret} ");
    let init = format!("PGI {secret} {{}}");
    let mut prepared = false;
    let mut stopping = false;
    let pool = format!("PGF {secret} ");
    let compatible = format!("PGC {secret} ");
    let catalog = format!("PGL {secret} ");
    let exact = format!("PGX {secret} ");
    let routing = format!("PGR {secret} ");
    let health = format!("PGH {secret} ");
    let attempt = format!("PGD {secret} ");
    let prefix = format!("PGQ {secret} ");
    let history = format!("PGW {secret} ");
    let models = format!("PGM {secret} ");
    let mut writer: Option<super::storage_writer::Writer> = None;
    loop {
        let line = tokio::select! {
            signal = &mut shutdown, if !stopping => {
                stopping = true;
                if signal.is_ok() {
                    stdin.write_all(b"S stop\n").await?;
                }
                continue;
            }
            line = lines.next_line() => match line? {
                Some(line) => line,
                None => break,
            },
            reply = async { writer.as_mut().unwrap().replies.recv().await }, if writer.is_some() => {
                let reply = reply.ok_or_else(|| std::io::Error::other("Database writer stopped"))?;
                stdin.write_all(reply.as_bytes()).await?;
                continue;
            }
        };
        if !prepared && line == init {
            if let Err(e) = crate::storage::prepare(&state_dir).await {
                if let Some(sender) = ready.take() {
                    let _ = sender.send(Err(std::io::Error::other(format!(
                        "Cannot initialize activity database: {e}"
                    ))));
                }
                return Ok(());
            }
            writer = Some(super::storage_writer::Writer::start(&state_dir, &mut stdin).await?);
            prepared = true;
        } else if let Some(frame) = line
            .strip_prefix(&models)
            .or_else(|| line.strip_prefix(&history))
        {
            writer
                .as_ref()
                .ok_or_else(|| std::io::Error::other("Database not initialized"))?
                .submit(frame, line.starts_with(&history))?;
        } else if let Some(frame) = line.strip_prefix(&health) {
            let reply = super::health::reply(frame)?;
            stdin.write_all(reply.as_bytes()).await?;
        } else if let Some(frame) = line.strip_prefix(&attempt) {
            let req: super::attempt::Failure = serde_json::from_str(frame)
                .map_err(|_| std::io::Error::other("Invalid failure decision frame"))?;
            stdin
                .write_all(format!("D{} {}\n", req.id, req.decide()).as_bytes())
                .await?;
        } else if let Some(frame) = line.strip_prefix(&pool) {
            let reply = crate::providers::pool::reply(frame)?;
            stdin.write_all(reply.as_bytes()).await?;
        } else if let Some(frame) = line.strip_prefix(&compatible) {
            let reply = crate::providers::openai::reply(frame)?;
            stdin.write_all(reply.as_bytes()).await?;
        } else if let Some(frame) = line.strip_prefix(&catalog) {
            let req: crate::routing::reconcile::Refresh = serde_json::from_str(frame)
                .map_err(|_| std::io::Error::other("Invalid catalog frame"))?;
            let reply = serde_json::to_string(&req.plan()).map_err(std::io::Error::other)?;
            stdin
                .write_all(format!("L{} {reply}\n", req.id).as_bytes())
                .await?;
        } else if let Some(frame) = line.strip_prefix(&exact) {
            let req: crate::routing::exact::Lookup = serde_json::from_str(frame)
                .map_err(|_| std::io::Error::other("Invalid model lookup frame"))?;
            let reply = serde_json::to_string(&req.resolve()).map_err(std::io::Error::other)?;
            stdin
                .write_all(format!("X{} {reply}\n", req.id).as_bytes())
                .await?;
        } else if let Some(frame) = line.strip_prefix(&routing) {
            let req: crate::routing::Request = serde_json::from_str(frame)
                .map_err(|_| std::io::Error::other("Invalid model selection frame"))?;
            let reply = serde_json::to_string(&req.select()).map_err(std::io::Error::other)?;
            stdin
                .write_all(format!("R{} {reply}\n", req.id).as_bytes())
                .await?;
        } else if let Some(frame) = line.strip_prefix(&auth) {
            let req: super::access::Request = serde_json::from_str(frame)
                .map_err(|_| std::io::Error::other("Invalid access frame"))?;
            let id = req.id;
            let decision = access.decide(req, &mut ledger);
            stdin
                .write_all(format!("A{id} {decision}\n").as_bytes())
                .await?;
        } else if let Some(frame) = line.strip_prefix(&tokens) {
            let frame = serde_json::from_str(frame)
                .map_err(|_| std::io::Error::other("Invalid token frame"))?;
            if let Some((id, decision)) = ledger.apply(frame) {
                stdin
                    .write_all(format!("T{id} {decision}\n").as_bytes())
                    .await?;
            }
        } else if let Some(frame) = line.strip_prefix(&prefix) {
            let command: Command = serde_json::from_str(frame)
                .map_err(|_| std::io::Error::other("Invalid admission frame"))?;
            let acquisition = match &command {
                Command::Acquire { id, .. } => Some(*id),
                _ => None,
            };
            let replies = queue.apply(command);
            if let Some(id) = acquisition
                && replies.is_empty()
            {
                stdin
                    .write_all(format!("{id} waiting\n").as_bytes())
                    .await?;
            }
            for (id, ok) in replies {
                stdin.write_all(format!("{id} {ok}\n").as_bytes()).await?;
            }
        } else if prepared
            && ready.is_some()
            && let Ok(v) = serde_json::from_str::<Value>(&line)
            && v["polygateReady"] == true
            && v["host"] == "127.0.0.1"
            && v["https"] == false
            && let Some(port) = v["port"].as_u64().filter(|n| (1..=65535).contains(n))
            && let Some(sender) = ready.take()
        {
            let _ = sender.send(Ok(port as u16));
        }
    }
    Ok(())
}
