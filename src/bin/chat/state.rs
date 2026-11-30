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
    pub created: u64,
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

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    retired_through: u64,
    entries: BTreeMap<String, Entry>,
}

pub const MIN_REPLAY_WINDOW_HOURS: u64 = 25;

pub fn now() -> Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(|_| "Chat clock predates Unix epoch")
}

pub struct Store {
    pub entries: BTreeMap<String, Entry>,
    retired_through: u64,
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
        let Snapshot {
            entries,
            retired_through,
        } = match File::open(dir.join("chat.json")) {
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
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Snapshot::default(),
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
            retired_through,
            dir: dir.into(),
            _lock: lock,
        })
    }
    /// Expired completed entries cannot become fresh work even if the clock
    /// moves back or the configured replay window is increased later.
    pub fn fresh(&self, created: u64, now: u64, hours: u64) -> bool {
        let cutoff = now.saturating_sub(hours.saturating_mul(3600));
        created > cutoff.max(self.retired_through) && created <= now.saturating_add(300)
    }

    pub fn prune(&mut self, now: u64, hours: u64) -> Result<()> {
        let cutoff = now.saturating_sub(hours.saturating_mul(3600));
        let Some(retired) = self
            .entries
            .values()
            .filter(|entry| matches!(entry.phase, Phase::Finished) && entry.created <= cutoff)
            .map(|entry| entry.created)
            .max()
        else {
            return Ok(());
        };
        let mut next = self.entries.clone();
        next.retain(|_, entry| !matches!(entry.phase, Phase::Finished) || entry.created > cutoff);
        self.save(next, self.retired_through.max(retired))
    }

    pub fn set(&mut self, key: String, entry: Entry) -> Result<()> {
        let mut next = self.entries.clone();
        next.insert(key, entry);
        self.save(next, self.retired_through)
    }

    fn save(&mut self, entries: BTreeMap<String, Entry>, retired_through: u64) -> Result<()> {
        let snapshot = Snapshot {
            retired_through,
            entries,
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|_| "Cannot encode chat state")?;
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
        self.entries = snapshot.entries;
        self.retired_through = retired_through;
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
