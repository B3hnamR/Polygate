//! Protect the live-tested OpenCode Free bridge against accidental edits.
//! See AGENTS.md at the repository root before changing the baseline.
use ring::digest::{SHA256, digest};
use std::path::Path;

const BASELINE: &str = include_str!("opencode-bridge.sha256");

fn checksum(text: &str) -> String {
    use std::fmt::Write;
    let normalized = text.replace("\r\n", "\n");
    let mut hex = String::with_capacity(64);
    for byte in digest(&SHA256, normalized.as_bytes()).as_ref() {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

pub fn verify(root: &Path) -> Result<(), String> {
    let mut problems = Vec::new();
    if BASELINE.trim().is_empty() {
        return Err("Missing OpenCode bridge checksums".into());
    }
    for line in BASELINE.lines() {
        let (expected, name) = line
            .split_once("  ")
            .ok_or("Malformed OpenCode bridge checksum")?;
        let path = root.join(name);
        match std::fs::read_to_string(&path) {
            Ok(source) if checksum(&source) == expected => {}
            Ok(_) => problems.push(format!("changed: {}", path.display())),
            Err(err) => problems.push(format!("{}: {err}", path.display())),
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

pub fn enforce() {
    println!("cargo:rerun-if-changed=opencode-bridge.sha256");
    for line in BASELINE.lines() {
        if let Some((_, name)) = line.split_once("  ") {
            println!("cargo:rerun-if-changed=src/gateway/{name}");
        }
    }
    if let Err(message) = verify(Path::new("src/gateway")) {
        panic!(
            "OpenCode Free bridge lock failed.\n{message}\nReview the diff against the verified baseline a46cd21. See AGENTS.md before changing the lock."
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn verified_bridge_matches_lock() {
        super::enforce();
    }

    #[test]
    fn rejects_an_edited_or_missing_bridge_but_accepts_windows_line_endings() {
        let scratch = tempfile::tempdir().unwrap();
        for line in include_str!("opencode-bridge.sha256").lines() {
            let (_, name) = line.split_once("  ").unwrap();
            let source =
                std::fs::read_to_string(std::path::Path::new("src/gateway").join(name)).unwrap();
            std::fs::write(
                scratch.path().join(name),
                source.replace("\r\n", "\n").replace('\n', "\r\n"),
            )
            .unwrap();
        }
        super::verify(scratch.path()).unwrap();
        let service = scratch.path().join("opencode_service.rs");
        std::fs::write(&service, "// accidental request change").unwrap();
        let error = super::verify(scratch.path()).unwrap_err();
        assert!(error.contains("changed:") && error.contains("opencode_service.rs"));
        std::fs::remove_file(service).unwrap();
        assert!(
            super::verify(scratch.path())
                .unwrap_err()
                .contains("opencode_service.rs")
        );
    }
}
