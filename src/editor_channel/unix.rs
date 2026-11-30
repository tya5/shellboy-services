use super::FRAME;
use futures_util::FutureExt;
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
    Ok(dir.join(thread))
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
}

impl SessionSocket {
    pub fn bind<F, R>(thread: &str, dispatch: F) -> io::Result<Self>
    where
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = Value> + Send,
    {
        let (dir, lock) = directory(true)?;
        let path = socket_path(&dir, thread)?;
        // SAFETY: lock owns the live directory fd. Drop releases the advisory lock.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let listener = match UnixListener::bind(&path) {
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                if !fs::symlink_metadata(&path)?.file_type().is_socket() {
                    return Err(error);
                }
                // Pending or connected can mean a live listener; only an exact refusal permits unlink.
                match UnixStream::connect(&path).now_or_never() {
                    Some(Err(probe)) if probe.kind() == io::ErrorKind::ConnectionRefused => {
                        fs::remove_file(&path)?;
                        UnixListener::bind(&path)?
                    }
                    _ => return Err(error),
                }
            }
            result => result?,
        };
        drop(lock);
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
        Ok(Self { path, accept })
    }
}

impl Drop for SessionSocket {
    fn drop(&mut self) {
        // Unlink while our listener still owns the name; later attach may then bind it.
        let _ = fs::remove_file(&self.path);
        self.accept.abort();
    }
}
