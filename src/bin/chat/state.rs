use super::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const MAX_ENTRIES: usize = 4096;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub thread: String,
    pub operation: String,
    pub channel: String,
    pub parent: String,
    pub phase: Phase,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Phase {
    Admitting,
    Waiting { message: String },
    Posting { message: String },
    Finished,
}

pub struct Store {
    pub entries: BTreeMap<String, Entry>,
    dir: PathBuf,
    _lock: File,
}
impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        let lock = options()
            .create(true)
            .truncate(false)
            .open(dir.join("chat.lock"))
            .map_err(|_| "Cannot open chat state lock")?;
        lock.try_lock()
            .map_err(|_| "Chat state directory already in use or cannot be locked")?;
        let entries: BTreeMap<String, Entry> = match File::open(dir.join("chat.json")) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(MAX_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| "Cannot read chat state")?;
                if bytes.len() as u64 > MAX_BYTES {
                    return Err("Chat state exceeds size limit");
                }
                serde_json::from_slice(&bytes).map_err(|_| "Invalid chat state")?
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(_) => return Err("Cannot open chat state"),
        };
        if entries.len() > MAX_ENTRIES {
            return Err("Chat state exceeds entry limit");
        }
        if entries
            .values()
            .any(|entry| matches!(entry.phase, Phase::Posting { .. }))
        {
            eprintln!(
                "shellboy-chat: prior Slack post outcome needs operator reconciliation; not reposting"
            );
        }
        Ok(Self {
            entries,
            dir: dir.into(),
            _lock: lock,
        })
    }
    pub fn set(&mut self, key: String, entry: Entry) -> Result<()> {
        let mut next = self.entries.clone();
        next.insert(key, entry);
        let bytes = serde_json::to_vec(&next).map_err(|_| "Cannot encode chat state")?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Chat state exceeds size limit");
        }
        let temp = self.dir.join("chat.tmp");
        let removed = std::fs::remove_file(&temp);
        if removed.is_err_and(|err| err.kind() != std::io::ErrorKind::NotFound) {
            return Err("Cannot remove incomplete chat state");
        }
        let mut file = options()
            .create_new(true)
            .open(&temp)
            .map_err(|_| "Cannot prepare chat state")?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| "Cannot save chat state")?;
        drop(file);
        std::fs::rename(&temp, self.dir.join("chat.json"))
            .map_err(|_| "Cannot replace chat state")?;
        self.entries = next;
        #[cfg(unix)]
        File::open(&self.dir)
            .and_then(|file| file.sync_all())
            .map_err(|_| "Cannot sync chat state directory")?;
        Ok(())
    }
}
fn options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts
}
