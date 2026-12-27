//! Explicit integration check for the local MCP supervisor. Requires Node and
//! the absolute path of a matching debug host. Never run on a normal test pass.
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

#[tokio::test]
#[ignore = "starts the MCP supervisor and a synthetic child process tree"]
async fn supervisor_pipe_environment_and_tree() {
    let host = PathBuf::from(std::env::var_os("PG_MCP_TEST_HOST").expect("set PG_MCP_TEST_HOST"));
    assert!(host.is_absolute() && host.is_file());
    let dir = tempfile::Builder::new()
        .prefix("pg mcp ")
        .tempdir()
        .unwrap();
    // The grandchild holds stdout open for 15 seconds. EOF within two seconds
    // of closing stdin proves the pipe did not outlive the supervisor tree.
    let script = r#"
const child = require('node:child_process').spawn(process.execPath,
  ['-e', 'console.log("descendant"); setTimeout(()=>{},15000)'],
  {stdio:['ignore','inherit','inherit']});
require('node:readline').createInterface({input:process.stdin}).once('line', line =>
  console.log(JSON.stringify({msg:JSON.parse(line),args:process.argv.slice(2),
    test:process.env.EXAMPLE,cwd:process.cwd(),
    private:Object.keys(process.env).some(k=>/^polygate_/i.test(k))})));
"#;
    std::fs::write(dir.path().join("echo.cjs"), script).unwrap();
    let args = ["literal %PATH%", "a & b", "工具"];
    let config = serde_json::json!({"command":"node","cwd":dir.path(),
        "args":["echo.cjs",args[0],args[1],args[2]],"env":{"EXAMPLE":"fixture"}});
    let message = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    let mut child = Command::new(host)
        .arg("--mcp-stdio")
        .env("POLYGATE_SECRET_TEST", "sentinel")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    timeout(Duration::from_secs(10), async {
        input
            .write_all(format!("{config}\n{message}\n").as_bytes())
            .await
            .unwrap();
        let mut lines = [String::new(), String::new()];
        for line in &mut lines {
            assert_ne!(output.read_line(line).await.unwrap(), 0);
        }
        if lines[1].trim() == "descendant" {
            lines.swap(0, 1);
        }
        assert_eq!(lines[0].trim(), "descendant");
        let value: serde_json::Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(value["msg"], message);
        assert_eq!(value["args"], serde_json::json!(args));
        assert_eq!(value["private"], false);
        assert_eq!(value["test"], "fixture");
        assert_eq!(
            std::fs::canonicalize(value["cwd"].as_str().unwrap()).unwrap(),
            dir.path().canonicalize().unwrap()
        );
    })
    .await
    .expect("fixture handshake timed out");
    drop(input);
    timeout(Duration::from_secs(2), async {
        assert!(child.wait().await.unwrap().success());
        assert_eq!(output.read_to_end(&mut Vec::new()).await.unwrap(), 0);
    })
    .await
    .expect("supervisor or descendant still holds the pipe");
}
