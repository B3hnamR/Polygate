//! Local-only mode, entered before Tauri startup. The first stdin line is
//! configuration. Remaining bytes are the server's own JSON-RPC stream.
#[path = "process_tree.rs"]
mod tree;

use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env,
    io::{self, BufRead, Read},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const MAX_CONFIG: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Program {
    command: String,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    env: BTreeMap<String, String>,
}

fn invalid() -> io::Error {
    io::Error::other("Invalid local MCP configuration")
}

fn parse(input: &mut impl BufRead) -> io::Result<Program> {
    let mut bytes = Vec::new();
    input.take(MAX_CONFIG + 1).read_until(b'\n', &mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG || bytes.last() != Some(&b'\n') {
        return Err(invalid());
    }
    let config: Program = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if config.command.trim().is_empty()
        || config.command.contains('\0')
        || config.args.len() > 100
        || config.args.iter().any(|a| a.contains('\0'))
        || config
            .env
            .iter()
            .any(|(k, v)| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0'))
    {
        return Err(invalid());
    }
    Ok(config)
}

fn program(config: Program) -> io::Result<Command> {
    let mut cmd = Command::new(resolve(&config)?);
    if let Some(cwd) = config.cwd {
        cmd.current_dir(cwd);
    }
    cmd.env_clear();
    for (name, value) in env::vars_os() {
        if !name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("POLYGATE_")
        {
            cmd.env(name, value);
        }
    }
    cmd.envs(config.env)
        .args(config.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    Ok(cmd)
}

fn resolve(config: &Program) -> io::Result<PathBuf> {
    let path = PathBuf::from(&config.command);
    let absolute = if path.is_absolute() {
        path
    } else if path.components().count() > 1 {
        env::current_dir()?
            .join(config.cwd.as_deref().unwrap_or(std::path::Path::new("")))
            .join(path)
    } else {
        let search = config
            .env
            .iter()
            .find(|(k, _)| {
                if cfg!(windows) {
                    k.eq_ignore_ascii_case("PATH")
                } else {
                    k.as_str() == "PATH"
                }
            })
            .map(|(_, value)| std::ffi::OsString::from(value.as_str()))
            .or_else(|| env::var_os("PATH"))
            .ok_or_else(invalid)?;
        return env::split_paths(&search)
            .filter(|dir| dir.is_absolute())
            .find_map(|dir| candidate(dir.join(&path)))
            .ok_or_else(|| io::Error::other("Local MCP program not found"));
    };
    candidate(absolute).ok_or_else(|| io::Error::other("Local MCP program not found"))
}

fn candidate(path: PathBuf) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if path.extension().is_none() {
            for ext in ["exe", "com", "cmd", "bat"] {
                let file = path.with_extension(ext);
                if file.is_file() {
                    return Some(file);
                }
            }
            return None;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.metadata().ok()?.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    path.is_file().then_some(path)
}

pub fn run() -> io::Result<()> {
    let mut input = io::BufReader::new(io::stdin());
    let mut cmd = program(parse(&mut input)?)?;
    tree::prepare(&mut cmd)?;
    let mut child = cmd
        .spawn()
        .map_err(|_| io::Error::other("Could not start local MCP server"))?;
    let mut writer = child.stdin.take().ok_or_else(invalid)?;
    let forward = thread::spawn(move || io::copy(&mut input, &mut writer));
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                break if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other("Local MCP server exited with an error"))
                };
            }
            Err(e) => break Err(e),
            Ok(None) if tree::interrupted() || forward.is_finished() => break Ok(()),
            Ok(None) => thread::sleep(Duration::from_millis(50)),
        }
    };
    tree::stop(&mut child);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configuration_cannot_consume_the_first_message() {
        let mut bytes = br#"{"command":"server","args":["a b"],"env":{"EXAMPLE":"a\nb"}}
{"jsonrpc":"2.0"}
"#
        .as_slice();
        let program = parse(&mut bytes).unwrap();
        assert_eq!(program.args, vec!["a b"]);
        assert_eq!(program.env["EXAMPLE"], "a\nb");
        assert_eq!(bytes, b"{\"jsonrpc\":\"2.0\"}\n");
    }
    #[test]
    fn program_preserves_literal_arguments_and_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let args = ["literal %PATH%", "a & b", "工具"];
        let command = program(Program {
            command: env::current_exe().unwrap().to_string_lossy().into_owned(),
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: Some(dir.path().into()),
            env: BTreeMap::from([("FIXTURE".into(), "test".into())]),
        }).unwrap();
        assert_eq!(command.get_current_dir(), Some(dir.path()));
        assert!(command.get_args().eq(args));
        assert!(command.get_envs().any(|(k, v)| k == "FIXTURE" && v == Some("test".as_ref())));
        assert!(command.get_envs().all(|(k, _)| !k.to_string_lossy().to_ascii_uppercase().starts_with("POLYGATE_")));
    }

    #[test]
    fn invalid_or_truncated_config_is_rejected() {
        for value in [
            r#"{"command":"app","args":[],"env":{}}"#,
            "{}\n",
            "{\"command\":\" \",\"args\":[],\"env\":{}}\n",
            "{\"command\":\"x\",\"args\":[],\"env\":{\"x=y\":\"1\"}}\n",
        ] {
            assert!(parse(&mut value.as_bytes()).is_err());
        }
    }
}

#[cfg(test)]
#[path = "supervisor_test.rs"]
mod supervisor_test;
