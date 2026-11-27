use bytes::Bytes;
use std::{fs::Metadata, io, path::Path, process::Stdio};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub(crate) fn ordinary(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN_OR_REPARSE: u32 = 0x2 | 0x400;
        if meta.file_attributes() & HIDDEN_OR_REPARSE != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}

fn visible_file(root: &Path, name: &str, extension: &str) -> bool {
    // Do not follow either a replacement handlers-directory link or an entry link.
    #[cfg(windows)]
    if matches!(name, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        })
    {
        return false;
    }
    let dir = root.join("handlers");
    dir.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && ordinary(&m))
        && dir
            .join(format!("{name}.{extension}"))
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && ordinary(&m))
}

pub(crate) fn command(root: &Path, name: &str, strict_policy: bool) -> Option<Command> {
    #[cfg(not(windows))]
    let mut cmd = {
        let _ = strict_policy;
        if !visible_file(root, name, "sh") {
            return None;
        }
        let mut cmd = Command::new("sh");
        cmd.arg(format!("./handlers/{name}.sh"));
        #[cfg(unix)]
        cmd.process_group(0);
        cmd
    };
    #[cfg(windows)]
    let mut cmd = if visible_file(root, name, "ps1") {
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive"]);
        if !strict_policy {
            cmd.args(["-ExecutionPolicy", "Bypass"]);
        }
        cmd.arg("-Command").arg(format!(r"[Console]::InputEncoding = [Text.UTF8Encoding]::new($false); [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); & '.\handlers\{name}.ps1'; if (-not $?) {{ exit 1 }}"));
        cmd
    } else if visible_file(root, name, "cmd") {
        let mut cmd = Command::new("cmd.exe");
        // The only interpolated value is the already validated ASCII name.
        cmd.args(["/D", "/V:OFF", "/C"]);
        cmd.raw_arg(format!(r"chcp 65001 >nul & .\handlers\{name}.cmd"));
        cmd
    } else {
        return None;
    };
    cmd.current_dir(root)
        .env_remove(crate::ENDPOINT_ENV)
        .env_remove("SHELLBOY_CGI_TEST_READY_ADDR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Some(cmd)
}

pub(crate) enum Failure {
    Io,
    Size,
    Exit(Option<i32>),
}

#[cfg(unix)]
struct ProcessGroup(Option<u32>);

#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            // The child was started as leader of its own process group.
            unsafe { libc::kill(-(id as libc::pid_t), libc::SIGKILL) };
        }
    }
}

pub(crate) async fn run(mut command: Command, input: Bytes) -> Result<Vec<u8>, Failure> {
    let mut child = command.spawn().map_err(|_| Failure::Io)?;
    #[cfg(unix)]
    let mut group = ProcessGroup(child.id());
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let upload = async move {
        match stdin.write_all(&input).await {
            Ok(()) => stdin.shutdown().await.map_err(|_| Failure::Io),
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            Err(_) => Err(Failure::Io),
        }
    };
    let download = async move {
        let mut bytes = Vec::new();
        stdout
            .take(crate::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| Failure::Io)?;
        if bytes.len() > crate::MAX_BYTES {
            return Err(Failure::Size);
        }
        Ok(bytes)
    };
    let (_, output) = tokio::try_join!(upload, download)?;
    let status = child.wait().await.map_err(|_| Failure::Io)?;
    #[cfg(unix)]
    {
        group.0 = None;
    }
    if !status.success() {
        return Err(Failure::Exit(status.code()));
    }
    Ok(output)
}
