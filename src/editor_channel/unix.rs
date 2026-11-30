use super::FRAME;
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    future::Future,
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinHandle,
    time::{Duration, timeout},
};

const BUDGET: Duration = Duration::from_secs(2);

fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

fn directory(create: bool) -> io::Result<(PathBuf, File)> {
    let uid = effective_uid();
    let path = PathBuf::from(format!("/tmp/shellboy-editor-{uid}"));
    if create {
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
    }
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&path)?;
    let metadata = dir.metadata()?;
    if metadata.uid() != uid || metadata.mode() & 0o7777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((path, dir))
}

fn socket_path(dir: &Path, thread: &str) -> io::Result<PathBuf> {
    if thread.len() != 36
        || !thread.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(dir.join(format!("{thread}.sock")))
}

fn same_uid(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|peer| peer.uid() == effective_uid())
}

async fn read_frame(stream: &mut UnixStream) -> io::Result<Value> {
    let mut bytes = Vec::new();
    stream
        .take(FRAME as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) async fn request(value: Value) -> Result<Value, &'static str> {
    let frame = serde_json::to_vec(&value).map_err(|_| "invalid_request")?;
    if frame.len() > FRAME {
        return Err("invalid_request");
    }
    let reply = timeout(BUDGET, async {
        let thread = std::env::var("SHELLBOY_THREAD_ID").map_err(io::Error::other)?;
        let (dir, _) = directory(false)?;
        let mut stream = UnixStream::connect(socket_path(&dir, &thread)?).await?;
        if !same_uid(&stream) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        stream.write_all(&frame).await?;
        stream.shutdown().await?;
        read_frame(&mut stream).await
    })
    .await
    .map_err(|_| "no_editor")?
    .map_err(|_| "no_editor")?;
    if reply["ok"] == true || (reply["ok"] == false && reply["error"]["code"].is_string()) {
        Ok(reply)
    } else {
        Err("no_editor")
    }
}

pub struct SessionSocket {
    path: PathBuf,
    accept: JoinHandle<()>,
    _claim: File,
}

impl SessionSocket {
    pub fn bind<F, R>(thread: &str, dispatch: F) -> io::Result<Self>
    where
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = Value> + Send,
    {
        let (dir, _) = directory(true)?;
        Self::bind_in(&dir, thread, dispatch)
    }

    fn bind_in<F, R>(dir: &Path, thread: &str, dispatch: F) -> io::Result<Self>
    where
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = Value> + Send,
    {
        let path = socket_path(dir, thread)?;
        let claim = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(format!("{thread}.lock")))?;
        let metadata = claim.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != effective_uid()
            || metadata.mode() & 0o7777 != 0o600
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // SAFETY: claim owns a live fd, retained until after the socket is unlinked.
        if unsafe { libc::flock(claim.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_socket() => fs::remove_file(&path)?,
            Ok(_) => return Err(io::ErrorKind::AddrInUse.into()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err),
        }
        let listener = UnixListener::bind(&path)?;
        let accept = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                if !same_uid(&stream) {
                    continue;
                }
                let _ = timeout(BUDGET, async {
                    let reply = match read_frame(&mut stream).await {
                        Ok(request) => dispatch(request).await,
                        Err(_) => json!({"ok":false,"error":{"code":"invalid_request"}}),
                    };
                    let bytes = serde_json::to_vec(&reply)?;
                    if bytes.len() <= FRAME {
                        stream.write_all(&bytes).await?;
                    }
                    Ok::<_, io::Error>(())
                })
                .await;
            }
        });
        Ok(Self {
            path,
            accept,
            _claim: claim,
        })
    }
}

impl Drop for SessionSocket {
    fn drop(&mut self) {
        // Unlink before releasing the claim. Never unlink the reusable lock file.
        let _ = fs::remove_file(&self.path);
        self.accept.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "00000000-0000-4000-8000-000000000001";
    const SECOND: &str = "00000000-0000-4000-8000-000000000002";

    fn bind(dir: &Path, thread: &str) -> io::Result<SessionSocket> {
        SessionSocket::bind_in(dir, thread, |_| async { json!({"ok":true}) })
    }

    #[tokio::test]
    async fn a_live_claim_blocks_only_its_own_thread() {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let dir = temp.path();
        let directory_fd = File::open(dir).unwrap();
        // SAFETY: the open directory fd remains live throughout the test.
        let former_shared_lock =
            unsafe { libc::flock(directory_fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(former_shared_lock, 0);

        let first = bind(dir, FIRST).unwrap();
        assert!(bind(dir, FIRST).is_err());
        let second = bind(dir, SECOND).unwrap();
        let first_path = socket_path(dir, FIRST).unwrap();
        assert!(UnixStream::connect(&first_path).await.is_ok());
        drop(first);
        assert!(!first_path.exists());
        let replacement = bind(dir, FIRST).unwrap();
        assert!(
            UnixStream::connect(socket_path(dir, SECOND).unwrap())
                .await
                .is_ok()
        );
        drop((replacement, second));
    }

    #[tokio::test]
    async fn a_new_claim_replaces_an_abandoned_socket() {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let dir = temp.path();
        let path = socket_path(dir, FIRST).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let owner = bind(dir, FIRST).unwrap();
        assert!(UnixStream::connect(&path).await.is_ok());
        drop(owner);
        assert!(!path.exists());
    }
}
