use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

pub fn ordinary(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}

pub fn directory(path: &Path) -> io::Result<bool> {
    if !path.is_absolute() || path.components().any(|p| p == Component::ParentDir) {
        return Err(io::Error::other(
            "Storage paths must be absolute without '..'",
        ));
    }
    for parent in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        // A Windows drive prefix alone is not a directory.
        if !parent.has_root() {
            continue;
        }
        match fs::symlink_metadata(parent) {
            Ok(meta) if ordinary(&meta) && meta.is_dir() => (),
            Ok(_) => {
                return Err(io::Error::other(
                    "Storage directory is redirected or not a directory",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

pub fn file_size(path: &Path) -> io::Result<Option<u64>> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing storage parent"))?;
    if !directory(parent)? {
        return Ok(None);
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if ordinary(&meta) && meta.is_file() => Ok(Some(meta.len())),
        Ok(_) => Err(io::Error::other(
            "Storage entry is redirected or not a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[allow(dead_code)] // Included by each standalone executable.
pub fn sum_directory(path: &Path, matches: impl Fn(&str) -> bool) -> io::Result<u64> {
    if !directory(path)? {
        return Ok(0);
    }
    fs::read_dir(path)?.try_fold(0u64, |total, entry| {
        let entry = entry?;
        let size = if entry.file_name().to_str().is_some_and(&matches) {
            file_size(&entry.path())?.unwrap_or(0)
        } else {
            0
        };
        total
            .checked_add(size)
            .ok_or_else(|| io::Error::other("Storage size overflow"))
    })
}

#[allow(dead_code)]
pub fn append(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}
