use super::{Result, State, private_open, sync_parent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
};

// Big-endian payload length, then the SHA-256 of the payload, then JSON.
const HEADER: u64 = 36;
const MAX_RECORD: u32 = 8 * 1024 * 1024;
const INCONSISTENT: &str = "entitlement log does not contain the applied revision";

#[derive(Deserialize, Serialize)]
pub(super) struct Record {
    pub state: State,
    pub source: Value,
    pub policy: String,
    pub actor: String,
    pub change: String,
    pub time: u64,
    pub before: Value,
    pub after: Value,
}

pub(super) struct Log {
    file: File,
    pub last: Option<Record>,
}

impl Log {
    pub fn open(root: &Path, applied: u64) -> Result<Self> {
        let path = root.join("entitlements.wal");
        let mut file = private_open(&path, true)?;
        let mut remaining = file
            .metadata()
            .map_err(|_| "cannot inspect entitlement log")?
            .len();
        let mut last = None::<Record>;
        let mut found_applied = applied == 0;
        while remaining != 0 {
            let offset = file
                .stream_position()
                .map_err(|_| "cannot locate entitlement record")?;
            if remaining < HEADER {
                truncate(&mut file, offset, found_applied)?;
                break;
            }
            let mut bytes = [0; HEADER as usize];
            file.read_exact(&mut bytes)
                .map_err(|_| "cannot read entitlement header")?;
            let len = u32::from_be_bytes(bytes[..4].try_into().expect("four length bytes"));
            if len == 0 || len > MAX_RECORD {
                return Err("invalid entitlement record length");
            }
            if remaining < HEADER + u64::from(len) {
                truncate(&mut file, offset, found_applied)?;
                break;
            }
            let mut payload = vec![0; len as usize];
            file.read_exact(&mut payload)
                .map_err(|_| "cannot read entitlement record")?;
            remaining -= HEADER + u64::from(len);
            if Sha256::digest(&payload)[..] != bytes[4..] {
                if remaining != 0 {
                    return Err("entitlement log checksum error before tail");
                }
                truncate(&mut file, offset, found_applied)?;
                break;
            }
            let record: Record =
                serde_json::from_slice(&payload).map_err(|_| "invalid entitlement record")?;
            if record.state.revision <= last.as_ref().map_or(0, |last| last.state.revision) {
                return Err("entitlement revisions are not strictly increasing");
            }
            found_applied |= record.state.revision == applied;
            last = Some(record);
        }
        if !found_applied {
            return Err(INCONSISTENT);
        }
        // A complete frame may remain from an append whose fsync returned an error.
        file.sync_all().map_err(|_| "cannot sync entitlement log")?;
        sync_parent(&path)?;
        Ok(Self { file, last })
    }

    pub fn append(&mut self, record: &Record) -> Result<()> {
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
            .map_err(|_| "cannot append entitlement record")
    }
}

fn truncate(file: &mut File, offset: u64, found_applied: bool) -> Result<()> {
    if !found_applied {
        return Err(INCONSISTENT);
    }
    file.set_len(offset)
        .and_then(|()| file.seek(std::io::SeekFrom::Start(offset)))
        .map_err(|_| "cannot truncate incomplete entitlement tail")?;
    file.sync_all()
        .map_err(|_| "cannot sync entitlement truncation")?;
    eprintln!("Discarded an unacknowledged entitlement log tail at byte {offset}");
    Ok(())
}
