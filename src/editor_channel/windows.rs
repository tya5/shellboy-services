use super::framing::{exchange, reply_limit, request_limit, serve_request, validate_request};
use super::{encode_frame, valid_thread};
use serde_json::Value;
use std::{
    ffi::c_void,
    fs::OpenOptions,
    future::Future,
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    },
    ptr::null_mut,
};
use tokio::{
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions},
    sync::oneshot,
    task::{JoinHandle, JoinSet},
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SE_KERNEL_OBJECT,
        },
        EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        FILE_FLAG_OVERLAPPED, READ_CONTROL, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: these pointers are returned by Win32 APIs documented to use LocalFree.
        unsafe { LocalFree(self.0) };
    }
}

struct User(Vec<usize>);
impl User {
    fn current() -> io::Result<Self> {
        let mut token = null_mut();
        // SAFETY: the output pointer is writable and the process pseudo-handle is valid.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: OpenProcessToken returned a live handle transferred to this owner.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut bytes = 0;
        // SAFETY: a null output buffer with zero size queries the required capacity.
        unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut data = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        // SAFETY: the aligned buffer has at least `bytes` writable bytes and is not moved or resized after filling.
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                data.as_mut_ptr().cast(),
                bytes,
                &mut bytes,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(data))
    }

    fn sid(&self) -> *mut c_void {
        // SAFETY: a successful TokenUser query initialized the aligned TOKEN_USER header and its SID.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn sid_string(&self) -> io::Result<String> {
        let mut text = null_mut();
        // SAFETY: the SID is valid for this call and the output pointer is writable.
        if unsafe { ConvertSidToStringSidW(self.sid(), &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _allocation = Local(text.cast());
        // SAFETY: Win32 returned a NUL-terminated wide string in the owned allocation.
        let len = (0..).find(|&i| unsafe { *text.add(i) } == 0).unwrap();
        // SAFETY: len covers only the initialized string before the NUL.
        Ok(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(text, len)
        }))
    }

    fn owns(&self, pipe: &impl AsRawHandle) -> io::Result<()> {
        let mut owner = null_mut();
        let mut descriptor = null_mut();
        // SAFETY: the live pipe handle was opened with READ_CONTROL; output pointers are writable.
        let status = unsafe {
            GetSecurityInfo(
                pipe.as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let _descriptor = Local(descriptor);
        // SAFETY: both SIDs remain live until after comparison.
        if owner.is_null() || unsafe { EqualSid(owner, self.sid()) } == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
}

fn name(sid: &str, thread: &str) -> io::Result<String> {
    if !valid_thread(thread) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(format!(r"\\.\pipe\shellboy-editor-{sid}-{thread}"))
}

fn descriptor(sid: &str) -> io::Result<Local> {
    let sddl: Vec<_> = format!("O:{sid}D:P(A;;GA;;;{sid})")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = null_mut();
    // SAFETY: the string is NUL-terminated and the output pointer is writable.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Local(descriptor))
}

fn listen(name: &str, sid: &str, first: bool) -> io::Result<NamedPipeServer> {
    let descriptor = descriptor(sid)?;
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: attributes and descriptor stay valid for the synchronous creation call.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .max_instances(super::framing::CONNECTION_LIMIT + 2)
            .create_with_security_attributes_raw(
                name,
                (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
            )
    }
}

fn connect(name: &str, user: &User) -> io::Result<NamedPipeClient> {
    let file = OpenOptions::new()
        .access_mode(GENERIC_READ | GENERIC_WRITE | READ_CONTROL)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
        .open(name)?;
    user.owns(&file)?;
    // SAFETY: this is a connected, overlapped pipe handle and ownership transfers to Tokio.
    unsafe { NamedPipeClient::from_raw_handle(file.into_raw_handle()) }
}

pub(super) async fn request(value: Value) -> Result<Value, &'static str> {
    let frame = encode_frame(&value, request_limit(&value)).map_err(|_| "invalid_request")?;
    validate_request(&frame, &value)?;
    let pipe = (|| {
        let thread = std::env::var("SHELLBOY_THREAD_ID").map_err(io::Error::other)?;
        let user = User::current()?;
        connect(&name(&user.sid_string()?, &thread)?, &user)
    })()
    .map_err(|_: io::Error| "no_editor")?;
    exchange(pipe, &frame, reply_limit(&value)).await
}

pub struct SessionSocket {
    accept: JoinHandle<()>,
    close: Option<oneshot::Sender<()>>,
}

impl SessionSocket {
    pub async fn close(mut self) {
        self.close.take();
        let _ = (&mut self.accept).await;
    }

    pub fn bind<F, R, T>(thread: &str, dispatch: F) -> io::Result<Self>
    where
        F: Fn(Value) -> R + Send + Sync + 'static,
        R: Future<Output = T> + Send,
        T: Into<super::Reply>,
    {
        let sid = User::current()?.sid_string()?;
        let name = name(&sid, thread)?;
        let mut listener = listen(&name, &sid, true)?;
        let dispatch = std::sync::Arc::new(dispatch);
        let (close, mut closed) = oneshot::channel::<()>();
        let accept = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = &mut closed => break,
                    _ = connections.join_next(), if !connections.is_empty() => {},
                    connected = listener.connect() => {
                        if connected.is_err() { break }
                        let Ok(next) = listen(&name, &sid, false) else { break };
                        let pipe = std::mem::replace(&mut listener, next);
                        if connections.len() < super::framing::CONNECTION_LIMIT {
                            let dispatch = dispatch.clone();
                            connections.spawn(async move { let _ = serve_request(pipe, &*dispatch).await; });
                        }
                    }
                }
            }
            connections.shutdown().await;
        });
        Ok(Self {
            accept,
            close: Some(close),
        })
    }
}

impl Drop for SessionSocket {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use windows_sys::Win32::Security::{ACCESS_ALLOWED_ACE, DACL_SECURITY_INFORMATION, GetAce};

    #[tokio::test]
    async fn first_instance_claim_and_pipe_dacl_are_owned_by_the_current_user() {
        let user = User::current().unwrap();
        let sid = user.sid_string().unwrap();
        let nonce = getrandom::u64().unwrap() & 0xffff_ffff_ffff;
        let thread = format!("00000000-0000-4000-8000-{nonce:012x}");
        let pipe_name = name(&sid, &thread).unwrap();
        let server = listen(&pipe_name, &sid, true).unwrap();
        assert_eq!(
            listen(&pipe_name, &sid, true).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let client = connect(&pipe_name, &user).unwrap();
        let mut descriptor = null_mut();
        let mut dacl = null_mut();
        // SAFETY: client is live and the DACL is borrowed from the returned allocation.
        let status = unsafe {
            GetSecurityInfo(
                client.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(status, 0);
        let _descriptor = Local(descriptor);
        assert!(!dacl.is_null());
        // SAFETY: the DACL belongs to the owned descriptor and GetAce returns an in-bounds ACE.
        unsafe {
            assert_eq!((*dacl).AceCount, 1);
            let mut ace = null_mut();
            assert_ne!(GetAce(dacl, 0, &mut ace), 0);
            let ace = &*ace.cast::<ACCESS_ALLOWED_ACE>();
            assert_eq!(ace.Header.AceType, 0); // ACCESS_ALLOWED_ACE_TYPE
            assert_ne!(
                EqualSid((&raw const ace.SidStart).cast_mut().cast(), user.sid()),
                0
            );
        }
        server.connect().await.unwrap();
        let wire = encode_frame(&json!({"method":"ping"}), super::super::FRAME).unwrap();
        let (served, reply) = tokio::join!(
            serve_request(server, &|_| async { json!({"ok":true}) }),
            exchange(client, &wire, super::super::FRAME),
        );
        served.unwrap();
        assert_eq!(reply.unwrap(), json!({"ok":true}));
        assert!(listen(&pipe_name, &sid, true).is_ok());
    }
}
