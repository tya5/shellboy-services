//! Bounded metadata-only directory browsing on the bridge machine.
//! The single listing budget is 200 directory entries examined per request, including skipped
//! entries, so at most 200 rows can be returned. A lookahead only marks the slice partial.
//! Exact typed paths resolve independently of the listing budget.

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::process::ExitCode;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const VERSION: u32 = 1;
const REQUEST_BYTES: usize = 32 * 1024;
const RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const PATH_LIMIT: usize = 4096;
const LISTING_BUDGET: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Browse {
    version: u32,
    path: Option<String>,
    hidden: bool,
}

#[derive(Serialize)]
struct Entry {
    name: String,
    path: String,
    folder: bool,
    bytes: Option<u64>,
    modified: Option<u64>,
}

impl Entry {
    fn from_metadata(path: &Path, name: String, metadata: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            name,
            path: display(path)?,
            folder: metadata.is_dir(),
            bytes: metadata.is_file().then_some(metadata.len()),
            modified: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|time| time.as_secs()),
        })
    }
}

fn display(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Path is not valid Unicode"))
}

#[derive(Serialize)]
struct Ancestor {
    name: String,
    path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ListingStatus {
    Complete,
    Truncated,
    Unavailable,
}

#[derive(Serialize)]
struct Listing {
    directory: String,
    ancestors: Vec<Ancestor>,
    home: Option<String>,
    file: Option<Entry>,
    entries: Vec<Entry>,
    listing_status: ListingStatus,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Outcome {
    Ok { result: Listing },
    Error { code: &'static str, message: String },
}

#[derive(Serialize)]
struct Response {
    version: u32,
    #[serde(flatten)]
    outcome: Outcome,
}

fn error(code: &'static str, message: impl Into<String>) -> Outcome {
    Outcome::Error {
        code,
        message: message.into(),
    }
}

fn request(input: impl Read) -> Outcome {
    let mut bytes = Vec::new();
    if input
        .take((REQUEST_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return error("invalid_request", "Could not read the request");
    }
    if bytes.len() > REQUEST_BYTES {
        return error("invalid_request", "Request exceeds 32 KiB");
    }
    let Ok(args) = serde_json::from_slice::<Browse>(&bytes) else {
        return error("invalid_request", "Expected one path-picker JSON request");
    };
    if args.version != VERSION {
        return error("unsupported_version", "Unsupported path-picker version");
    }
    match browse(args) {
        Ok(result) => Outcome::Ok { result },
        Err(err) => error("path_unavailable", err.to_string()),
    }
}

struct BoundedOutput(Vec<u8>);

impl Write for BoundedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > RESPONSE_BYTES - 1 - self.0.len() {
            return Err(io::Error::other("Response exceeds 8 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(outcome: Outcome) -> Vec<u8> {
    let mut output = BoundedOutput(Vec::new());
    if serde_json::to_writer(
        &mut output,
        &Response {
            version: VERSION,
            outcome,
        },
    )
    .is_err()
    {
        output.0 = serde_json::to_vec(&Response {
            version: VERSION,
            outcome: error("response_too_large", "Response exceeds 8 MiB"),
        })
        .expect("fixed error is serializable");
    }
    output.0.push(b'\n');
    output.0
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let discovery = match (first.as_deref().and_then(|arg| arg.to_str()), args.next()) {
        (Some("--version"), None) => {
            Some(concat!("shellboy-path-picker ", env!("CARGO_PKG_VERSION")))
        }
        (Some("--help"), None) => Some(concat!(
            "Usage: shellboy-path-picker\n\n",
            "Read a JSON path request from stdin.\n\n",
            "Docs: https://github.com/tya5/shellboy-services/blob/main/docs/path-picker.md\n",
            "Repository: https://github.com/tya5/shellboy-services",
        )),
        _ => None,
    };
    if let Some(text) = discovery {
        return if writeln!(io::stdout().lock(), "{text}").is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let outcome = if first.is_none() {
        request(io::stdin().lock())
    } else {
        error(
            "invalid_request",
            "Pass the request on stdin, without arguments",
        )
    };
    if io::stdout().lock().write_all(&encode(outcome)).is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn browse(args: Browse) -> io::Result<Listing> {
    browse_with(args, home_dir(), |dir, hidden| {
        list_directory(fs::read_dir(dir)?, hidden)
    })
}

fn browse_with(
    args: Browse,
    home: Option<PathBuf>,
    list: impl FnOnce(&Path, bool) -> io::Result<(Vec<Entry>, bool)>,
) -> io::Result<Listing> {
    let input = args
        .path
        .map(PathBuf::from)
        .or_else(|| home.clone())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Home folder is unavailable"))?;
    if !input.is_absolute() || input.as_os_str().len() > PATH_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Enter an absolute path",
        ));
    }
    let path = input.canonicalize()?;
    let metadata = path.metadata()?;
    let hidden_path = |value: &Path| {
        value.components().any(|part| match part {
            std::path::Component::Normal(name) => {
                name.to_str().is_some_and(|name| name.starts_with('.'))
            }
            _ => false,
        })
    };
    if !args.hidden && (hidden_path(&input) || hidden_path(&path)) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Turn on Show hidden items to select this path",
        ));
    }
    let (dir, file) = if metadata.is_dir() {
        (path.as_path(), None)
    } else if metadata.is_file() {
        (
            path.parent()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "No parent folder"))?,
            Some(Entry::from_metadata(
                &path,
                display(path.file_name().map(Path::new).unwrap_or(&path))?,
                &metadata,
            )?),
        )
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Not a file or folder",
        ));
    };
    let (entries, listing_status) = match list(dir, args.hidden) {
        Ok((entries, true)) => (entries, ListingStatus::Truncated),
        Ok((entries, false)) => (entries, ListingStatus::Complete),
        Err(_) => (Vec::new(), ListingStatus::Unavailable),
    };
    let mut ancestors = dir
        .ancestors()
        .skip(1)
        .map(|part| {
            Ok(Ancestor {
                name: display(part.file_name().map(Path::new).unwrap_or(part))?,
                path: display(part)?,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    ancestors.reverse();
    Ok(Listing {
        directory: display(dir)?,
        ancestors,
        home: home.as_deref().and_then(|path| display(path).ok()),
        file,
        entries,
        listing_status,
    })
}

fn list_directory(items: fs::ReadDir, hidden: bool) -> io::Result<(Vec<Entry>, bool)> {
    let mut entries = Vec::new();
    let mut truncated = false;
    for (index, item) in items.enumerate() {
        if index >= LISTING_BUDGET {
            truncated = true;
            break;
        }
        let item = item?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if !hidden && name.starts_with('.') {
            continue;
        }
        let Ok(metadata) = item.metadata() else {
            continue;
        };
        if !metadata.is_file() && !metadata.is_dir() {
            continue;
        }
        entries.push(Entry::from_metadata(&item.path(), name, &metadata)?);
    }
    Ok((entries, truncated))
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let name = "USERPROFILE";
    #[cfg(not(windows))]
    let name = "HOME";
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

#[cfg(test)]
#[path = "path_picker/tests.rs"]
mod tests;
