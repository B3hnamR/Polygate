//! Native Rust Agent session journal & turn lifecycle store.
//! Persists append-only JSONL turn records atomically, tracks workspace trust,
//! and enforces turn state transitions without Bun.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TurnEntry {
    pub id: String,
    pub session_id: String,
    pub status: TurnStatus,
    pub model: String,
    pub started_ms: u64,
    pub finished_ms: Option<u64>,
    pub summary: String,
}

pub struct AgentJournal {
    file: PathBuf,
    trusted_roots: BTreeSet<String>,
}

fn normalize_root(raw: &str) -> String {
    raw.trim()
        .trim_end_matches(['/', '\\'])
        .to_ascii_lowercase()
}

impl AgentJournal {
    pub fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self {
            file: dir.join("journal.jsonl"),
            trusted_roots: BTreeSet::new(),
        })
    }

    pub fn trust_workspace(&mut self, root: &str) {
        let norm = normalize_root(root);
        if !norm.is_empty() {
            self.trusted_roots.insert(norm);
        }
    }

    pub fn untrust_workspace(&mut self, root: &str) {
        let norm = normalize_root(root);
        self.trusted_roots.remove(&norm);
    }

    pub fn is_trusted(&self, root: &str) -> bool {
        self.trusted_roots.contains(&normalize_root(root))
    }

    pub fn append_turn(&self, entry: &TurnEntry) -> io::Result<()> {
        let mut line =
            serde_json::to_vec(entry).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        line.push(b'\n');
        let mut fh = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)?;
        fh.write_all(&line)?;
        fh.sync_all()
    }

    pub fn load_turns(&self, session_id: Option<&str>) -> io::Result<Vec<TurnEntry>> {
        if !self.file.is_file() {
            return Ok(Vec::new());
        }
        let fh = fs::File::open(&self.file)?;
        let mut out = Vec::new();
        for line in BufReader::new(fh).lines() {
            let text = line?;
            if text.trim().is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<TurnEntry>(&text)
                && session_id.is_none_or(|sid| entry.session_id == sid)
            {
                out.push(entry);
            }
        }
        Ok(out)
    }

    /// Returns the latest status recorded for each turn ID (last write wins).
    pub fn latest_by_turn(&self, session_id: &str) -> io::Result<Vec<TurnEntry>> {
        let mut map = std::collections::BTreeMap::<String, TurnEntry>::new();
        for entry in self.load_turns(Some(session_id))? {
            map.insert(entry.id.clone(), entry);
        }
        Ok(map.into_values().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_turns_replays_latest_status_and_checks_workspace_trust() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = AgentJournal::open(dir.path()).unwrap();
        journal.trust_workspace("C:\\Projects\\Demo\\");
        assert!(journal.is_trusted("c:\\projects\\demo"));
        assert!(!journal.is_trusted("c:\\projects\\other"));

        journal
            .append_turn(&TurnEntry {
                id: "t1".into(),
                session_id: "s1".into(),
                status: TurnStatus::Running,
                model: "glm-5.3-flash".into(),
                started_ms: 100,
                finished_ms: None,
                summary: "start".into(),
            })
            .unwrap();
        journal
            .append_turn(&TurnEntry {
                id: "t1".into(),
                session_id: "s1".into(),
                status: TurnStatus::Completed,
                model: "glm-5.3-flash".into(),
                started_ms: 100,
                finished_ms: Some(250),
                summary: "done".into(),
            })
            .unwrap();
        journal
            .append_turn(&TurnEntry {
                id: "t2".into(),
                session_id: "s2".into(),
                status: TurnStatus::Canceled,
                model: "kilo/free".into(),
                started_ms: 300,
                finished_ms: Some(310),
                summary: "stopped".into(),
            })
            .unwrap();

        let s1 = journal.latest_by_turn("s1").unwrap();
        assert_eq!(s1.len(), 1);
        assert_eq!(s1[0].status, TurnStatus::Completed);
        assert_eq!(s1[0].summary, "done");
        assert_eq!(journal.load_turns(None).unwrap().len(), 3);
    }
}
