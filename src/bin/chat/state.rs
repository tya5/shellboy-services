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

pub fn default_replay_window_hours() -> u64 {
    MIN_REPLAY_WINDOW_HOURS
}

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
    stem: String,
}
impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_named(dir, "chat")
    }
    pub fn open_named(dir: &Path, stem: &str) -> Result<Self> {
        let lock = options()
            .create(true)
            .truncate(false)
            .open(dir.join(format!("{stem}.lock")))
            .map_err(|_| "Cannot open chat state lock")?;
        lock.try_lock()
            .map_err(|_| "Chat state directory already in use or cannot be locked")?;
        let Snapshot {
            entries,
            retired_through,
        } = load_snapshot(&dir.join(format!("{stem}.json")))?;
        if entries
            .values()
            .any(|entry| matches!(entry.phase, Phase::Posting { .. }))
        {
            eprintln!(
                "shellboy-chat: prior chat post outcome needs operator reconciliation; not reposting"
            );
        }
        Ok(Self {
            entries,
            retired_through,
            dir: dir.into(),
            _lock: lock,
            stem: stem.into(),
        })
    }
    pub fn allows_new(&self, created: u64, now: u64, hours: u64) -> bool {
        if created > now.saturating_add(300) {
            eprintln!("shellboy-chat: ignoring new mention with future timestamp");
            return false;
        }
        if created <= cutoff(now, hours).max(self.retired_through) {
            eprintln!("shellboy-chat: ignoring expired mention");
            return false;
        }
        true
    }

    pub fn admit(&mut self, key: String, entry: Entry, now: u64, hours: u64) -> Result<()> {
        let mut next = self.entries.clone();
        let mut retired_through = self.retired_through;
        next.retain(|_, saved| {
            if matches!(saved.phase, Phase::Finished) && saved.created <= cutoff(now, hours) {
                retired_through = retired_through.max(saved.created);
                false
            } else {
                true
            }
        });
        next.insert(key, entry);
        self.save(next, retired_through)
    }

    pub fn set(&mut self, key: String, entry: Entry) -> Result<()> {
        let mut next = self.entries.clone();
        next.insert(key, entry);
        self.save(next, self.retired_through)
    }

    fn save(&mut self, entries: BTreeMap<String, Entry>, retired_through: u64) -> Result<()> {
        if entries.len() > MAX_ENTRIES {
            return Err("Chat state is full; stop and reconcile before accepting more events");
        }
        let snapshot = Snapshot {
            retired_through,
            entries,
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|_| "Cannot encode chat state")?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Chat state exceeds size limit");
        }
        let temp = self.dir.join(format!("{}.tmp", self.stem));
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
        std::fs::rename(&temp, self.dir.join(format!("{}.json", self.stem)))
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
fn load_snapshot(path: &Path) -> Result<Snapshot> {
    let snapshot: Snapshot = match File::open(path) {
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
    if snapshot.entries.len() > MAX_ENTRIES {
        return Err("Chat state exceeds entry limit");
    }
    Ok(snapshot)
}

pub fn checkpoint_size(dir: &Path, stem: &str) -> std::io::Result<u64> {
    Ok(
        crate::storage::file_size(&dir.join(format!("{stem}.json")))?
            .unwrap_or(0)
            .saturating_add(
                crate::storage::file_size(&dir.join(format!("{stem}.tmp")))?.unwrap_or(0),
            ),
    )
}

#[derive(Debug, Default, Serialize)]
pub struct CheckpointRemoval {
    removed: Vec<PathBuf>,
    failure: Option<RemovalFailure>,
}

#[derive(Debug, Serialize)]
struct RemovalFailure {
    path: PathBuf,
    reason: String,
}

impl CheckpointRemoval {
    pub fn failed(&self) -> bool {
        self.failure.is_some()
    }
}

fn unlink_checkpoint_files(
    paths: impl IntoIterator<Item = PathBuf>,
    mut unlink: impl FnMut(&Path) -> std::io::Result<()>,
) -> CheckpointRemoval {
    let mut result = CheckpointRemoval::default();
    for path in paths {
        match unlink(&path) {
            Ok(()) => result.removed.push(path),
            Err(error) => {
                result.failure = Some(RemovalFailure {
                    path,
                    reason: error.to_string(),
                });
                break;
            }
        }
    }
    result
}

pub fn remove_checkpoint(dir: &Path, stem: &str) -> std::io::Result<CheckpointRemoval> {
    use std::{fs, io};
    let lock_path = dir.join(format!("{stem}.lock"));
    let checkpoint = dir.join(format!("{stem}.json"));
    let scratch = dir.join(format!("{stem}.tmp"));
    if crate::storage::file_size(&lock_path)?.is_none() {
        if crate::storage::file_size(&checkpoint)?.is_none()
            && crate::storage::file_size(&scratch)?.is_none()
        {
            return Ok(CheckpointRemoval::default());
        }
        return Err(io::Error::other(
            "Cannot prove inactivity: checkpoint lock is missing",
        ));
    }
    let lock = options().open(&lock_path)?;
    let metadata = lock.metadata()?;
    if !metadata.is_file() || !crate::storage::ordinary(&metadata) {
        return Err(io::Error::other("Checkpoint lock is not a regular file"));
    }
    lock.try_lock().map_err(|error| {
        io::Error::other(format!("Cannot prove checkpoint is inactive: {error}"))
    })?;
    let snapshot_present = crate::storage::file_size(&checkpoint)?.is_some();
    let scratch_present = crate::storage::file_size(&scratch)?.is_some();
    for (path, present) in [(&checkpoint, snapshot_present), (&scratch, scratch_present)] {
        if present
            && load_snapshot(path)
                .map_err(io::Error::other)?
                .entries
                .values()
                .any(|entry| !matches!(entry.phase, Phase::Finished))
        {
            return Err(io::Error::other("Chat checkpoint contains unfinished work"));
        }
    }
    Ok(unlink_checkpoint_files(
        [(scratch, scratch_present), (checkpoint, snapshot_present)]
            .into_iter()
            .filter_map(|(path, present)| present.then_some(path)),
        |path| fs::remove_file(path),
    ))
}

fn cutoff(now: u64, hours: u64) -> u64 {
    now.saturating_sub(hours.saturating_mul(3600))
}

fn options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    opts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_completed_work_at_capacity_without_reopening_old_deliveries() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let hours = MIN_REPLAY_WINDOW_HOURS;
        let now = 200_000;
        let old = cutoff(now, hours);
        let entry = |created, phase| Entry {
            created,
            thread: "fixture-thread".into(),
            operation: "fixture.0:ask".into(),
            channel: "fixture-channel".into(),
            parent: "fixture-parent".into(),
            phase,
        };
        let mut entries: BTreeMap<_, _> = (0..MAX_ENTRIES - 1)
            .map(|index| {
                let phase = match index % 3 {
                    0 => Phase::Admitting,
                    1 => Phase::Waiting {
                        message: "fixture-message".into(),
                    },
                    _ => Phase::Posting {
                        message: "fixture-message".into(),
                    },
                };
                (index.to_string(), entry(old, phase))
            })
            .collect();
        entries.insert("completed".into(), entry(old, Phase::Finished));
        store.save(entries, 0).unwrap();

        assert!(
            store
                .admit("fresh".into(), entry(now, Phase::Admitting), now - 1, hours)
                .is_err()
        );
        store
            .admit("fresh".into(), entry(now, Phase::Admitting), now, hours)
            .unwrap();
        assert!(
            store
                .admit("extra".into(), entry(now, Phase::Admitting), now, hours)
                .is_err()
        );
        drop(store);

        let reopened = Store::open(dir.path()).unwrap();
        assert!(!reopened.allows_new(old, now, hours + 1));
        assert!(reopened.allows_new(now, now, hours + 1));
    }
}

#[cfg(test)]
#[test]
fn checkpoint_unlink_reports_partial_failure() {
    let scratch = PathBuf::from("chat.tmp");
    let checkpoint = PathBuf::from("chat.json");
    let removal = unlink_checkpoint_files([scratch.clone(), checkpoint.clone()], |path| {
        if path == scratch {
            Ok(())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "denied",
            ))
        }
    });
    assert_eq!(removal.removed, [scratch]);
    let failure = removal.failure.unwrap();
    assert_eq!(failure.path, checkpoint);
    assert_eq!(failure.reason, "denied");
}
