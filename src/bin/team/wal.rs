use super::{OpenError, OpenResult, Result, State, private_open, replace, sync_parent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

// Big-endian payload length, then the SHA-256 of the payload, then JSON.
const HEADER: u64 = 36;
const MAX_RECORD: u32 = 8 * 1024 * 1024;
const MAX_FRAME: u64 = HEADER + MAX_RECORD as u64;

#[derive(Deserialize, Serialize)]
pub(super) struct Record {
    pub state: State,
    pub source: Value,
    pub policy: String,
    pub actor: String,
    pub change: String,
    pub time: u64,
    pub before: Value,
    pub before_outputs: std::collections::BTreeSet<std::path::PathBuf>,
    pub after: Value,
    pub after_outputs: std::collections::BTreeSet<std::path::PathBuf>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Checkpoint {
    pub(super) state: State,
    pub(super) offset: u64,
}

pub(super) struct Log {
    file: File,
    pub last: Option<Record>,
}

impl Log {
    pub fn open(root: &Path, applied: Option<&Checkpoint>) -> OpenResult<Self> {
        let path = root.join("entitlements.wal");
        let mut file = private_open(&path, true)?;
        let len = file
            .metadata()
            .map_err(|_| "cannot inspect entitlement log")?
            .len();
        let mut last = None;
        if let Some(checkpoint) = applied {
            let corrupt = || corruption(&path, checkpoint.offset);
            file.seek(SeekFrom::Start(checkpoint.offset))
                .map_err(|_| "cannot locate applied entitlement record")?;
            let record =
                read_frame(&mut file, &path, checkpoint.offset, len)?.ok_or_else(corrupt)?;
            if record.state != checkpoint.state {
                return Err(corrupt());
            }
            last = Some(record);
        }
        Ok(Self { file, last })
    }

    pub fn replay(
        &mut self,
        root: &Path,
        mut apply: impl FnMut(&Record, u64) -> Result<()>,
    ) -> OpenResult<()> {
        let path = root.join("entitlements.wal");
        let len = self
            .file
            .metadata()
            .map_err(|_| "cannot inspect entitlement log")?
            .len();
        let mut synced = false;
        loop {
            let offset = self.next_offset()?;
            if offset == len {
                return Ok(());
            }
            let Some(record) = read_frame(&mut self.file, &path, offset, len)? else {
                let remaining = len - offset;
                if remaining > MAX_FRAME {
                    return Err(corruption(&path, offset));
                }
                preserve_tail(&mut self.file, root, offset, remaining)?;
                return Ok(());
            };
            if record.state.revision <= self.last.as_ref().map_or(0, |last| last.state.revision) {
                return Err(corruption(&path, offset));
            }
            if !synced {
                // A complete pending frame can remain after an unsuccessful fsync.
                self.file
                    .sync_all()
                    .map_err(|_| "cannot sync entitlement log")?;
                sync_parent(&path)?;
                synced = true;
            }
            apply(&record, offset)?;
            self.last = Some(record);
        }
    }

    pub fn next_offset(&mut self) -> Result<u64> {
        self.file
            .stream_position()
            .map_err(|_| "cannot locate entitlement record")
    }

    pub fn append(&mut self, record: &Record, root: &Path) -> Result<u64> {
        let offset = self.next_offset()?;
        let payload = serde_json::to_vec(record).map_err(|_| "cannot encode entitlement record")?;
        let len = u32::try_from(payload.len())
            .ok()
            .filter(|size| *size <= MAX_RECORD)
            .ok_or("entitlement record exceeds 8 MiB")?;
        self.file
            .write_all(&len.to_be_bytes())
            .and_then(|()| self.file.write_all(&Sha256::digest(&payload)))
            .and_then(|()| self.file.write_all(&payload))
            .and_then(|()| self.file.sync_all())
            .map_err(|_| "cannot append entitlement record")?;
        if offset == 0 {
            sync_parent(&root.join("entitlements.wal"))?;
        }
        Ok(offset)
    }
}

fn corruption(path: &Path, offset: u64) -> OpenError {
    OpenError::Corrupt {
        file: path.into(),
        offset,
    }
}

fn read_frame(file: &mut File, path: &Path, offset: u64, end: u64) -> OpenResult<Option<Record>> {
    let remaining = end
        .checked_sub(offset)
        .ok_or_else(|| corruption(path, offset))?;
    if remaining < HEADER {
        return Ok(None);
    }
    let mut bytes = [0; HEADER as usize];
    file.read_exact(&mut bytes)
        .map_err(|_| "cannot read entitlement header")?;
    let len = u32::from_be_bytes(bytes[..4].try_into().expect("four length bytes"));
    if len == 0 || len > MAX_RECORD {
        return Ok(None);
    }
    let frame = HEADER + u64::from(len);
    if remaining < frame {
        return Ok(None);
    }
    let mut payload = vec![0; len as usize];
    file.read_exact(&mut payload)
        .map_err(|_| "cannot read entitlement record")?;
    if Sha256::digest(&payload)[..] != bytes[4..] {
        return Ok(None);
    }
    serde_json::from_slice(&payload)
        .map(Some)
        .map_err(|_| corruption(path, offset))
}

fn preserve_tail(file: &mut File, root: &Path, offset: u64, remaining: u64) -> Result<()> {
    let mut tail = vec![0; remaining as usize];
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(&mut tail))
        .map_err(|_| "cannot read incomplete entitlement tail")?;
    let digest = Sha256::digest(&tail);
    let backup = root.join(format!("entitlements.wal.tail-{offset}-{digest:x}"));
    replace(&backup, &tail, false, &sync_parent)?;
    file.set_len(offset)
        .and_then(|()| file.seek(SeekFrom::Start(offset)))
        .map_err(|_| "cannot truncate incomplete entitlement tail")?;
    file.sync_all()
        .map_err(|_| "cannot sync entitlement truncation")?;
    eprintln!(
        "Truncated unacknowledged entitlement log tail at byte {offset}; saved to {}",
        backup.display()
    );
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn checkpoint_recovers_original_pending_transition_and_preserves_history() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut log = Log::open(root, None).unwrap();
        let mut checkpoint = None;
        for (revision, actor, before, after) in [
            (1, "initial-admin", false, true),
            (2, "scim-actor", true, false),
            (3, "local-admin", false, true),
        ] {
            let record = Record {
                state: State {
                    revision,
                    ..State::default()
                },
                source: json!({"active":after}),
                policy: "frozen".into(),
                actor: actor.into(),
                change: "publish".into(),
                time: 1,
                before_outputs: Default::default(),
                after_outputs: Default::default(),
                before: json!({"active":before}),
                after: json!({"active":after}),
            };
            let offset = log.append(&record, root).unwrap();
            if revision == 1 {
                checkpoint = Some(Checkpoint {
                    state: record.state,
                    offset,
                });
            }
        }
        let path = root.join("entitlements.wal");
        let original = std::fs::read(&path).unwrap();
        // A full-sized header can reach disk with only part of its contents persisted.
        let mut torn = [0; HEADER as usize];
        torn[..2].copy_from_slice(&[0, 0xff]);
        log.file.write_all(&torn).unwrap();
        drop(log);
        let mut log = Log::open(root, checkpoint.as_ref()).unwrap();
        let mut offset = None;
        let mut actors = Vec::new();
        log.replay(root, |record, applied| {
            actors.push(record.actor.clone());
            if record.actor == "scim-actor" {
                assert_eq!(record.before, json!({"active":true}));
                assert_eq!(record.after, json!({"active":false}));
            }
            offset = Some(applied);
            Ok(())
        })
        .unwrap();
        assert_eq!(actors, ["scim-actor", "local-admin"]);
        let recovered = log.last.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let first_checkpoint = checkpoint.unwrap();
        let checkpoint = Checkpoint {
            state: recovered.state,
            offset: offset.unwrap(),
        };
        let log = Log::open(root, Some(&checkpoint)).unwrap();
        assert_eq!(log.last.unwrap().actor, "local-admin");
        drop(log.file);
        // The applied checkpoint is enough to reopen even if an older frame
        // cannot be decoded. Historical validation is not a live-lock read.
        let mut file = private_open(&path, true).unwrap();
        file.write_all(&[0; 4]).unwrap();
        drop(file);
        let corrupted = std::fs::read(&path).unwrap();
        assert!(Log::open(root, Some(&first_checkpoint)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), corrupted);
        let mut log = Log::open(root, Some(&checkpoint)).unwrap();
        assert_eq!(log.last.as_ref().unwrap().actor, "local-admin");

        // The damaged length claims a shorter frame than the remaining bytes.
        let mut bad_checksum = [0; HEADER as usize + 2];
        bad_checksum[3] = 1;
        log.file.write_all(&bad_checksum).unwrap();
        drop(log);
        let mut log = Log::open(root, Some(&checkpoint)).unwrap();
        log.replay(root, |_, _| panic!("bad checksum must not be applied"))
            .unwrap();
        assert_eq!(log.last.unwrap().actor, "local-admin");
        assert_eq!(std::fs::read(&path).unwrap(), corrupted);
    }
}
