//! Stdio offers owned by a single ACP session. No global config writes.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Serialize)]
pub struct Offer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<Env>,
}

#[derive(Deserialize, Serialize)]
pub struct Env {
    pub name: String,
    pub value: String,
}

pub fn offers(value: Option<&serde_json::Value>) -> Result<Vec<Offer>, &'static str> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let servers = value.as_array().ok_or("Invalid ACP MCP server list")?;
    let mut offers = Vec::new();
    let mut names = BTreeSet::new();
    for server in servers {
        match server.get("type").and_then(serde_json::Value::as_str) {
            Some("http" | "sse") => continue,
            Some("stdio") | None
                if server.is_object()
                    && (server.get("type").is_none() || server["type"] == "stdio") => {}
            _ => return Err("Invalid ACP MCP transport"),
        }
        let offer: Offer =
            serde_json::from_value(server.clone()).map_err(|_| "Invalid ACP stdio MCP server")?;
        if offer.name.is_empty()
            || offer.name.chars().any(char::is_control)
            || !names.insert(offer.name.clone())
            || offer.command.is_empty()
            || offer.command.contains('\0')
            || offer.args.iter().any(|arg| arg.contains('\0'))
            || environment(&offer).is_none()
        {
            return Err("Invalid ACP stdio MCP server");
        }
        offers.push(offer);
    }
    Ok(offers)
}

pub fn environment(offer: &Offer) -> Option<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for env in &offer.env {
        if env.name.is_empty()
            || env.name.contains(['=', '\0'])
            || env.value.contains('\0')
            || values.insert(env.name.clone(), env.value.clone()).is_some()
        {
            return None;
        }
    }
    Some(values)
}

#[cfg(unix)]
mod unix {
    use super::Offer;
    use crate::editor_runtime::{directory, effective_uid, thread_file};
    use std::{
        fs::{self, File, OpenOptions},
        io::{self, Read, Write},
        os::{
            fd::AsRawFd,
            unix::fs::{MetadataExt, OpenOptionsExt},
        },
        path::PathBuf,
    };

    // ACP session/new is bounded to a 1 MiB frame; cap the private read independently.
    const LIMIT: u64 = 1024 * 1024;

    pub struct SessionConfig {
        path: PathBuf,
        _file: File,
    }

    fn flock(file: &File, op: libc::c_int) -> io::Result<()> {
        // SAFETY: The file owns its descriptor throughout the call.
        if unsafe { libc::flock(file.as_raw_fd(), op | libc::LOCK_NB) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    impl SessionConfig {
        pub fn publish(thread: &str, offers: &[Offer]) -> io::Result<Option<Self>> {
            if offers.is_empty() {
                return Ok(None);
            }
            let bytes = serde_json::to_vec(offers).map_err(|_| io::ErrorKind::InvalidData)?;
            if bytes.len() as u64 > LIMIT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let (dir, _) = directory(true)?;
            let path = thread_file(&dir, thread, "mcp.json")?;
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            let mut config = Self { path, _file: file };
            config._file.write_all(&bytes)?;
            flock(&config._file, libc::LOCK_EX)?;
            Ok(Some(config))
        }
    }

    impl Drop for SessionConfig {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub fn load(thread: &str) -> io::Result<Vec<Offer>> {
        let opened = (|| {
            let (dir, _) = directory(false)?;
            let path = thread_file(&dir, thread, "mcp.json")?;
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
        })();
        let file = match opened {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != effective_uid()
            || metadata.mode() & 0o7777 != 0o600
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // An unlocked file is not a live session, including after an abrupt exit.
        match flock(&file, libc::LOCK_SH) {
            Ok(()) => return Ok(Vec::new()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
    }
}

#[cfg(unix)]
pub use unix::{SessionConfig, load};
