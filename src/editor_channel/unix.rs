use super::framing::{Connections, exchange, reply_limit, request_limit, validate_request};
use super::{encode_frame, valid_thread};
use serde_json::Value;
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
use tokio::net::{UnixListener, UnixStream};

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
    if !valid_thread(thread) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(dir.join(format!("{thread}.sock")))
}

fn same_uid(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|peer| peer.uid() == effective_uid())
}

pub(super) async fn request(value: Value) -> Result<Value, &'static str> {
    let frame = encode_frame(&value, request_limit(&value)).map_err(|_| "invalid_request")?;
    validate_request(&frame, &value)?;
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
    exchange(stream, &frame, reply_limit(&value)).await
}

pub struct SessionSocket {
    path: PathBuf,
    accept: Connections,
    claim: File,
}

impl SessionSocket {
    pub async fn close(mut self) {
        self.accept.close().await;
    }

    pub fn bind<F, R, T>(thread: &str, dispatch: F) -> io::Result<Self>
    where
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = T> + Send,
        T: Into<super::Reply>,
    {
        let (dir, _) = directory(true)?;
        Self::bind_in(&dir, thread, dispatch)
    }

    fn bind_in<F, R, T>(dir: &Path, thread: &str, dispatch: F) -> io::Result<Self>
    where
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = T> + Send,
        T: Into<super::Reply>,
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
        let accept = Connections::start(
            listener,
            |listener| async move {
                let (stream, _) = listener.accept().await?;
                let stream = same_uid(&stream).then_some(stream);
                Ok((listener, stream))
            },
            dispatch,
        );
        Ok(Self {
            path,
            accept,
            claim,
        })
    }
}

impl Drop for SessionSocket {
    fn drop(&mut self) {
        // Unlink before releasing the claim. Never unlink the reusable lock file.
        let _ = fs::remove_file(&self.path);
        // Closing our fd alone leaves the flock held by any inherited duplicate.
        // SAFETY: self.claim owns a live fd throughout the unlock.
        while unsafe { libc::flock(self.claim.as_raw_fd(), libc::LOCK_UN) } != 0 {
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::framing::serve_request;
    use super::super::framing::{FRAME_WATCHDOG, read_frame};
    use super::super::{FRAME, failure};
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::time::timeout;

    const FIRST: &str = "00000000-0000-4000-8000-000000000001";
    const SECOND: &str = "00000000-0000-4000-8000-000000000002";

    fn bind(dir: &Path, thread: &str) -> io::Result<SessionSocket> {
        SessionSocket::bind_in(dir, thread, |_| async { json!({"ok":true}) })
    }

    fn unexpected_dispatch(message: &str) -> Value {
        panic!("{message}")
    }

    #[tokio::test]
    async fn write_text_allowance_cannot_pay_for_control_padding() {
        let (server, client) = UnixStream::pair().unwrap();
        let dispatch =
            |_| async { unexpected_dispatch("oversized control envelope was dispatched") };
        let mut raw = br#"{"method":"write","params":{"path":"file","content":"x"}}"#.to_vec();
        raw.extend(std::iter::repeat_n(b' ', FRAME));
        raw.push(b'\n');
        let (served, reply) = timeout(FRAME_WATCHDOG * 4, async {
            tokio::join!(
                serve_request(server, &dispatch),
                exchange(client, &raw, FRAME)
            )
        })
        .await
        .unwrap();
        served.unwrap();
        assert_eq!(reply.unwrap(), failure("invalid_request"));
    }

    #[tokio::test]
    async fn oversized_mcp_offers_return_a_typed_control_reply() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let offers = json!([{
            "name": "fixture", "command": "fixture", "args": [],
            "env": [{"name": "FIXTURE_MCP_ENV", "value": "x".repeat(FRAME)}],
        }]);
        let reply = crate::session_mcp::reply(Some(&offers)).unwrap();
        let request = json!({"method":"mcp_servers","params":{}});
        let expected_request = request.clone();
        let _session = SessionSocket::bind_in(dir.path(), FIRST, move |request| {
            let reply = reply.clone();
            assert_eq!(request, expected_request);
            async move { reply }
        })
        .unwrap();
        let raw = encode_frame(&request, FRAME).unwrap();
        let reply = timeout(FRAME_WATCHDOG * 4, async {
            let stream = UnixStream::connect(socket_path(dir.path(), FIRST).unwrap())
                .await
                .unwrap();
            exchange(stream, &raw, reply_limit(&request)).await.unwrap()
        })
        .await
        .unwrap();
        assert_eq!(reply, failure("mcp_offers_too_large"));
    }

    #[tokio::test]
    async fn capacity_refuses_dispatch_and_close_joins_handlers() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = socket_path(dir.path(), FIRST).unwrap();
        let (started, mut dispatched) = tokio::sync::mpsc::unbounded_channel();
        let session = SessionSocket::bind_in(dir.path(), FIRST, move |_| {
            let started = started.clone();
            async move {
                started.send(()).unwrap();
                std::future::pending::<Value>().await
            }
        })
        .unwrap();
        timeout(FRAME_WATCHDOG, async {
            let mut clients = Vec::new();
            for _ in 0..super::super::CONNECTION_LIMIT {
                let mut stream = UnixStream::connect(&path).await.unwrap();
                stream.write_all(b"{\"method\":\"ping\"}\n").await.unwrap();
                dispatched.recv().await.unwrap();
                clients.push(stream);
            }
            let extra = UnixStream::connect(&path).await.unwrap();
            assert!(
                exchange(extra, b"{\"method\":\"ping\"}\n", FRAME)
                    .await
                    .is_err()
            );
            session.close().await;
            assert!(
                dispatched.recv().await.is_none(),
                "an excess connection was dispatched"
            );
            for mut client in clients {
                assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn newline_request_gets_a_newline_reply_without_eof() {
        let (mut peer, client) = UnixStream::pair().unwrap();
        let request = json!({"method":"ping"});
        let raw = encode_frame(&request, FRAME).unwrap();
        let exchange = exchange(client, &raw, FRAME);
        let server = async {
            let mut reader = BufReader::new(&mut peer);
            assert_eq!(
                serde_json::from_slice::<Value>(&read_frame(&mut reader, FRAME).await.unwrap())
                    .unwrap(),
                request
            );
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
                exchange(client, b"{}\n", FRAME),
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
                serde_json::from_slice::<Value>(
                    &read_frame(&mut BufReader::new(&mut server), FRAME)
                        .await
                        .unwrap()
                )
                .unwrap(),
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
            tokio::join!(exchange(client, b"{}\n", FRAME), peer)
        })
        .await
        .unwrap();
        assert_eq!(reply, Err("reply_unknown"));
    }

    #[tokio::test(start_paused = true)]
    async fn incomplete_request_expires_without_dispatch() {
        let (server, mut client) = UnixStream::pair().unwrap();
        let dispatch = |_| async { unexpected_dispatch("incomplete request was dispatched") };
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
    async fn dropping_a_claim_allows_immediate_rebind_with_a_duplicate_fd() {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let first = bind(temp.path(), FIRST).unwrap();
        // Model a descriptor still open in a child between fork and exec.
        let duplicate = first.claim.try_clone().unwrap();
        drop(first);
        let replacement = bind(temp.path(), FIRST).unwrap();
        assert!(bind(temp.path(), FIRST).is_err());
        drop(duplicate);
        drop(replacement);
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
