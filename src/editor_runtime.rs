use std::{
    fs::{DirBuilder, File, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub(crate) fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

pub(crate) fn directory(create: bool) -> io::Result<(PathBuf, File)> {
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

pub(crate) fn thread_file(dir: &Path, thread: &str, suffix: &str) -> io::Result<PathBuf> {
    if thread.len() != 36
        || !thread.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(dir.join(format!("{thread}.{suffix}")))
}
