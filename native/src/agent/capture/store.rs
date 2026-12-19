use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
use tempfile::NamedTempFile;

fn hash(data: &[u8]) -> String {
    digest(&SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn directory(path: &Path) -> io::Result<()> {
    if !path.try_exists()? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(path)?;
    }
    let meta = fs::symlink_metadata(path)?;
    if link(&meta) || !meta.is_dir() {
        return Err(io::Error::other("Invalid backup directory"));
    }
    Ok(())
}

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

    fn refresh(&self, id: &str, size: u64) -> bool {
        if id.len() != 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return false;
        }
        let blob = self.blobs.join(id);
        if !fs::symlink_metadata(&blob).is_ok_and(|m| m.is_file() && !link(&m) && m.len() == size) {
            return false;
        }
        let Ok(file) = File::options().read(true).write(true).open(blob) else {
            return false;
        };
        let mut contents = Vec::new();
        if (&file).take(size + 1).read_to_end(&mut contents).is_err()
            || contents.len() as u64 != size
            || hash(&contents) != id
        {
            return false;
        }
        file.set_modified(SystemTime::now()).is_ok()
    }

    pub fn save(&mut self, path: &Path, rel: &str, meta: &Metadata) -> io::Result<Saved> {
        let stamp_before = stamp(meta)?;
        let previous = self
            .previous
            .get(rel)
            // Windows creation and modification times can both survive a rewrite.
            // Re-read the source there until a change-time stamp is available.
            .filter(|old| cfg!(unix) && old.stamp == stamp_before);
        let id = if let Some(old) = previous.filter(|old| self.refresh(&old.file.hash, meta.len()))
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
            let id = hash(&data);
            if !self.refresh(&id, meta.len()) {
                let mut temp = NamedTempFile::new_in(&self.blobs)?;
                temp.write_all(&data)?;
                temp.persist(self.blobs.join(&id)).map_err(|e| e.error)?;
            }
            id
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
