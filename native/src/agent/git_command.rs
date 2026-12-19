use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

const FAILED: &str =
    "Git inspection failed. Check folder access and repository configuration in your Git client.";
const LIMIT: u64 = 2 * 1024 * 1024;

async fn read(stream: impl AsyncRead + Unpin) -> Result<String, &'static str> {
    let mut bytes = Vec::new();
    stream
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| FAILED)?;
    if bytes.len() as u64 > LIMIT {
        return Err(
            "Git output exceeded 2 MiB. Inspect a smaller set of changes in your Git client.",
        );
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) struct Git<'a> {
    pub(super) exe: PathBuf,
    pub(super) folder: &'a Path,
}

impl Git<'_> {
    pub(super) async fn run(&self, args: &[&str]) -> Result<Option<String>, &'static str> {
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let mut cmd = Command::new(&self.exe);
        cmd.current_dir(self.folder).env_clear();
        for (k, v) in env::vars_os() {
            let name = k.to_string_lossy().to_ascii_uppercase();
            if ["GIT_", "POLYGATE_", "OPENCODE_"]
                .iter()
                .any(|prefix| name.starts_with(*prefix))
                || ["TOKEN", "PASSWORD", "SECRET", "API_KEY"]
                    .iter()
                    .any(|word| name.contains(*word))
            {
                continue;
            }
            cmd.env(k, v);
        }
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null)
            .env("GIT_PAGER", "cat")
            .args([
                "--no-pager",
                "--literal-pathspecs",
                "-c",
                "core.fsmonitor=false",
                "-c",
            ])
            .arg(format!("core.hooksPath={null}"))
            .args([
                "-c",
                "core.pager=cat",
                "-c",
                "diff.external=",
                "-c",
                "interactive.diffFilter=",
                "-c",
                "log.showSignature=false",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let mut child = cmd.spawn().map_err(|_| FAILED)?;
        let stdout = child.stdout.take().ok_or(FAILED)?;
        let stderr = child.stderr.take().ok_or(FAILED)?;
        let (status, out, err) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::try_join!(
                async { child.wait().await.map_err(|_| FAILED) },
                read(stdout),
                read(stderr)
            )
        })
        .await
        .map_err(|_| "Git inspection timed out after 15 seconds.")??;
        if status.success() {
            return Ok(Some(out));
        }
        if err.contains("not a git repository") {
            return Ok(None);
        }
        if args.first() == Some(&"log")
            && [
                "does not have any commits",
                "bad default revision",
                "unknown revision",
            ]
            .iter()
            .any(|s| err.to_ascii_lowercase().contains(*s))
        {
            return Ok(Some(String::new()));
        }
        Err(FAILED)
    }
}
