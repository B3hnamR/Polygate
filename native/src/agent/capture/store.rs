use super::blobs::{directory, link, refresh, save};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Saved {
    pub hash: String,
    pub mode: u32,
}

#[derive(Serialize, Deserialize)]
struct Seen {
    #[serde(flatten)]
    file: Saved,
    stamp: String,
}

#[derive(Serialize, Deserialize)]
struct Baseline {
    folder: PathBuf,
    files: BTreeMap<String, Seen>,
}

fn stamp(meta: &Metadata) -> io::Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!(
            "{}:{}:{}:{}:{}:{}:{}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec()
        ))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Ok(format!(
            "{}:{}:{}",
            meta.len(),
            meta.last_write_time(),
            meta.creation_time()
        ))
    }
}

fn mode(meta: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    }
    #[cfg(windows)]
    {
        if meta.permissions().readonly() {
            0o444
        } else {
            0o666
        }
    }
}

pub(super) struct Store {
    blobs: PathBuf,
    index: PathBuf,
    previous: BTreeMap<String, Seen>,
    next: Baseline,
}

impl Store {
    pub fn open(root: &Path, folder: &Path, key: &str) -> io::Result<Self> {
        directory(root)?;
        let blobs = root.join("backups");
        directory(&blobs)?;
        let baselines = root.join("baselines");
        directory(&baselines)?;
        let index = baselines.join(format!("{key}.json"));
        let previous = fs::symlink_metadata(&index)
            .ok()
            .filter(|m| !link(m) && m.is_file() && m.len() <= 64 * 1024 * 1024)
            .and_then(|_| File::open(&index).ok())
            .and_then(|f| serde_json::from_reader::<_, Baseline>(f).ok())
            .filter(|b| b.folder == folder)
            .map(|b| b.files)
            .unwrap_or_default();
        Ok(Self {
            blobs,
            index,
            previous,
            next: Baseline {
                folder: folder.into(),
                files: BTreeMap::new(),
            },
        })
    }

    pub fn save(&mut self, path: &Path, rel: &str, meta: &Metadata) -> io::Result<Saved> {
        let stamp_before = stamp(meta)?;
        let previous = self
            .previous
            .get(rel)
            // Windows creation and modification times can both survive a rewrite.
            // Re-read the source there until a change-time stamp is available.
            .filter(|old| cfg!(unix) && old.stamp == stamp_before);
        let id = if let Some(old) =
            previous.filter(|old| refresh(&self.blobs, &old.file.hash, meta.len()))
        {
            old.file.hash.clone()
        } else {
            let file = File::open(path)?;
            let opened = file.metadata()?;
            if !opened.is_file() || stamp(&opened)? != stamp_before {
                return Err(io::Error::other("File changed before capture"));
            }
            let mut data = Vec::new();
            (&file).take(meta.len() + 1).read_to_end(&mut data)?;
            if data.len() as u64 != meta.len() || stamp(&file.metadata()?)? != stamp_before {
                return Err(io::Error::other("File changed during capture"));
            }
            save(&self.blobs, &data, false)?
        };
        let file = Saved {
            hash: id,
            mode: mode(meta),
        };
        self.next.files.insert(
            rel.to_owned(),
            Seen {
                file: file.clone(),
                stamp: stamp_before,
            },
        );
        Ok(file)
    }

    pub fn finish(self) -> io::Result<()> {
        let mut tmp = NamedTempFile::new_in(self.index.parent().expect("baseline directory"))?;
        serde_json::to_writer(&mut tmp, &self.next).map_err(io::Error::other)?;
        tmp.persist(self.index).map_err(|e| e.error)?;
        Ok(())
    }
}
