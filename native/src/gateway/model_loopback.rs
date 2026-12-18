use std::{process::Stdio, time::Duration};
use tokio::{process::Command, sync::oneshot, time::timeout};

#[tokio::test]
#[ignore = "runs the isolated Bun store against the native SQLx writer"]
async fn model_loopback() {
    let root = tempfile::tempdir().unwrap();
    let mut cmd = Command::new("bun");
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("POLYGATE_")
        {
            cmd.env_remove(key);
        }
    }
    let mut worker = cmd
        .current_dir("..")
        .args([
            "--preload",
            "./tests/setup.ts",
            "./scripts/model-pipe.fixture.mjs",
        ])
        .env("POLYGATE_HARNESS", "1")
        .env("PG_V2_SMOKE", "1")
        .env("POLYGATE_STATE", root.path())
        .env("POLYGATE_V2_QUEUE", "synthetic")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (ready, _port) = oneshot::channel();
    let (_shutdown, stopping) = oneshot::channel();
    let pipe = super::pipe::serve(
        worker.stdout.take().unwrap(),
        worker.stdin.take().unwrap(),
        "synthetic".into(),
        ready,
        root.path().to_owned(),
        stopping,
    );
    let (served, status) = timeout(Duration::from_secs(30), async {
        tokio::join!(pipe, worker.wait())
    })
    .await
    .unwrap();
    served.unwrap();
    assert!(status.unwrap().success());
}
