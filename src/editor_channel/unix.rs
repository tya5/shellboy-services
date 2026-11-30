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
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    task::JoinHandle,
    time::{Duration, timeout},
};

const FRAME_WATCHDOG: Duration = Duration::from_secs(2);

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

fn encode_frame(value: &Value) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    if bytes.len() > FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

async fn read_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Value> {
    let mut bytes = Vec::new();
    reader
        .take(FRAME as u64)
        .read_until(b'\n', &mut bytes)
        .await?;
    match bytes.strip_suffix(b"\n") {
        Some(json) => Ok(serde_json::from_slice(json)?),
        None if bytes.len() == FRAME => Err(io::ErrorKind::InvalidData.into()),
        None => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

async fn exchange(mut stream: UnixStream, frame: &[u8]) -> Result<Value, &'static str> {
    timeout(FRAME_WATCHDOG, stream.write_all(frame))
        .await
        .map_err(|_| "no_editor")?
        .map_err(|_| "no_editor")?;
    let mut reader = BufReader::new(&mut stream);
    // Waiting for a reply to begin is not a partial frame.
    if reader
        .fill_buf()
        .await
        .map_err(|_| "reply_unknown")?
        .is_empty()
    {
        return Err("reply_unknown");
    }
    let reply = timeout(FRAME_WATCHDOG, read_frame(&mut reader))
        .await
        .map_err(|_| "reply_unknown")?
        .map_err(|_| "reply_unknown")?;
    if reply["ok"] == true || (reply["ok"] == false && reply["error"]["code"].is_string()) {
        Ok(reply)
    } else {
        Err("reply_unknown")
    }
}

async fn serve_request<F, R>(mut stream: UnixStream, dispatch: &F) -> io::Result<()>
where
    F: Fn(Value) -> R,
    R: Future<Output = Value>,
{
    let (reader, mut writer) = stream.split();
    let mut reader = BufReader::new(reader);
    let request = match timeout(FRAME_WATCHDOG, read_frame(&mut reader)).await? {
        Ok(request) => Some(request),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
        Err(error) => return Err(error),
    };
    tokio::select! {
        biased;
        // EOF cancels the in-flight dispatch; a second frame is not allowed either.
        _ = reader.read_u8() => Ok(()),
        result = async {
            let reply = match request {
                Some(request) => dispatch(request).await,
                None => json!({"ok":false,"error":{"code":"invalid_request"}}),
            };
            timeout(FRAME_WATCHDOG, writer.write_all(&encode_frame(&reply)?)).await?
        } => result,
    }
}

pub(super) async fn request(value: Value) -> Result<Value, &'static str> {
    let frame = encode_frame(&value).map_err(|_| "invalid_request")?;
    let stream = async {
        let thread = std::env::var("SHELLBOY_THREAD_ID").map_err(io::Error::other)?;
        let (dir, _) = directory(false)?;
        let stream = UnixStream::connect(socket_path(&dir, &thread)?).await?;
        if !same_uid(&stream) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(stream)
    }
    .await
    .map_err(|_: io::Error| "no_editor")?;
    exchange(stream, &frame).await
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
            while let Ok((stream, _)) = listener.accept().await {
                if same_uid(&stream) {
                    let _ = serve_request(stream, &dispatch).await;
                }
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
    async fn newline_request_gets_a_newline_reply_without_eof() {
        let (mut peer, client) = UnixStream::pair().unwrap();
        let request = json!({"method":"ping"});
        let raw = encode_frame(&request).unwrap();
        let exchange = exchange(client, &raw);
        let server = async {
            let mut reader = BufReader::new(&mut peer);
            assert_eq!(read_frame(&mut reader).await.unwrap(), request);
            let mut byte = [0u8];
            assert_eq!(
                peer.try_read(&mut byte).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            peer.write_all(b"{\"ok\":true}\n").await.unwrap();
            // The client must finish without waiting for EOF on the reply.
        };
        let (result, ()) = timeout(FRAME_WATCHDOG, async { tokio::join!(exchange, server) })
            .await
            .unwrap();
        assert_eq!(result.unwrap(), json!({"ok":true}));
    }

    #[tokio::test(start_paused = true)]
    async fn dispatch_and_first_reply_byte_can_outlast_the_framing_watchdog() {
        let (server, client) = UnixStream::pair().unwrap();
        let started = tokio::sync::Notify::new();
        let release = tokio::sync::Notify::new();
        let dispatch = |_| async {
            started.notify_one();
            release.notified().await;
            json!({"ok":true})
        };
        let advance = async {
            started.notified().await;
            tokio::time::advance(FRAME_WATCHDOG * 2).await;
            release.notify_one();
        };
        let (served, reply, ()) = timeout(FRAME_WATCHDOG * 4, async {
            tokio::join!(
                serve_request(server, &dispatch),
                exchange(client, b"{}\n"),
                advance
            )
        })
        .await
        .unwrap();
        served.unwrap();
        assert_eq!(reply.unwrap(), json!({"ok":true}));
    }

    #[tokio::test(start_paused = true)]
    async fn a_partial_reply_expires_as_unknown_after_the_full_request() {
        let (mut server, client) = UnixStream::pair().unwrap();
        let peer = async {
            assert_eq!(
                read_frame(&mut BufReader::new(&mut server)).await.unwrap(),
                json!({})
            );
            server.write_all(b"{").await.unwrap();
            // The peer stays open until the client abandons the incomplete reply.
            assert_eq!(
                server.read_u8().await.unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        };
        let (reply, ()) = timeout(FRAME_WATCHDOG * 4, async {
            tokio::join!(exchange(client, b"{}\n"), peer)
        })
        .await
        .unwrap();
        assert_eq!(reply, Err("reply_unknown"));
    }

    #[tokio::test(start_paused = true)]
    async fn incomplete_request_expires_without_dispatch() {
        let (server, mut client) = UnixStream::pair().unwrap();
        let dispatch = |_| async { panic!("incomplete request was dispatched") };
        client.write_all(b"{").await.unwrap();
        let result = timeout(FRAME_WATCHDOG * 4, serve_request(server, &dispatch))
            .await
            .unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn disconnect_cancels_a_dispatched_request_without_reply() {
        let (server, mut client) = UnixStream::pair().unwrap();
        let started = tokio::sync::Notify::new();
        let dispatch = |_| async {
            started.notify_one();
            std::future::pending::<Value>().await
        };
        let exchange = async {
            client.write_all(b"{\"method\":\"ping\"}\n").await.unwrap();
            started.notified().await;
            // Model an old half-closing client or a peer whose full connection was lost.
            client.shutdown().await.unwrap();
            assert_eq!(
                client.read_u8().await.unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
        };
        let (served, ()) = timeout(FRAME_WATCHDOG, async {
            tokio::join!(serve_request(server, &dispatch), exchange)
        })
        .await
        .unwrap();
        served.unwrap();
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
