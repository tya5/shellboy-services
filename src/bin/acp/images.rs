use super::{Result, string};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{io::Write, path::PathBuf};

fn directory() -> Result<PathBuf> {
    use std::env::{home_dir, var_os};
    let data = if cfg!(target_os = "windows") {
        var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home_dir().map(|home| home.join("Library/Application Support"))
    } else {
        var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home_dir().map(|home| home.join(".local/share")))
    };
    Ok(data
        .filter(|path| path.is_absolute())
        .ok_or("Cannot locate local Shellboy ACP data directory")?
        .join("shellboy-acp/images"))
}

pub(super) fn persist(block: &Value) -> Result<String> {
    let mime = string(block, "mimeType")?;
    let media_type = mime.split(';').next().unwrap_or_default().trim();
    let (_, subtype) = media_type
        .split_once('/')
        .filter(|(kind, subtype)| {
            kind.eq_ignore_ascii_case("image")
                && subtype.len() <= 127
                && subtype
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && !subtype.ends_with('.')
                && subtype.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(
                            b,
                            b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
                        )
                })
        })
        .ok_or("Invalid image MIME type")?;
    let subtype = subtype.to_ascii_lowercase();
    let extension = match subtype.as_str() {
        "jpeg" => "jpg",
        "svg+xml" => "svg",
        other => other,
    };
    let bytes = STANDARD
        .decode(string(block, "data")?)
        .map_err(|_| "Invalid image base64")?;
    let directory = directory()?;
    std::fs::create_dir_all(&directory)
        .map_err(|_| "Cannot create Shellboy ACP image directory")?;
    let path = directory.join(format!("{:x}.{extension}", Sha256::digest(&bytes)));
    let save_error = "Cannot persist Shellboy ACP image";
    // Publish only a complete file. Concurrent pastes must not overwrite one another.
    if !path.is_file() {
        let mut file = tempfile::NamedTempFile::new_in(&directory).map_err(|_| save_error)?;
        file.write_all(&bytes)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|_| save_error)?;
        if let Err(error) = file.persist_noclobber(&path)
            && error.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(save_error.into());
        }
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| "Shellboy ACP image path is not UTF-8".into())
}

pub(super) fn storage_size() -> Result<u64> {
    crate::storage::sum_directory(&directory()?, |name| {
        name.split_once('.').is_some_and(|(digest, extension)| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && !extension.is_empty()
                && extension.len() <= 127
                && extension.as_bytes()[0].is_ascii_alphanumeric()
                && !extension.ends_with('.')
                && extension
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
        })
    })
    .map_err(|error| error.to_string())
}
