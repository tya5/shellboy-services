use super::FRAME;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{Duration, timeout},
};

const BUDGET: Duration = Duration::from_secs(40);

type LocationReport = (Value, usize, Vec<(String, PathBuf)>);

pub struct Snapshot {
    root: PathBuf,
    tree: String,
    untracked: BTreeMap<String, Untracked>,
    untracked_incomplete: bool,
}

struct GitOutput {
    bytes: Vec<u8>,
    truncated: bool,
}

impl GitOutput {
    fn records(&self) -> impl Iterator<Item = &[u8]> {
        // Never turn the partial last record of a bounded prefix into a path.
        self.bytes
            .split_inclusive(|&b| b == 0)
            .filter_map(|row| row.strip_suffix(b"\0"))
    }
}

async fn git_output(root: &Path, args: &[&str], limit: usize) -> Option<GitOutput> {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(key);
        }
    }
    let mut child = cmd
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["--literal-pathspecs", "-c", "core.fsmonitor=false"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() > limit {
        // Stop this producer rather than buffering the rest of an unbounded inventory.
        // kill_on_drop also covers cancellation while reading stdout.
        bytes.truncate(limit);
        return Some(GitOutput {
            bytes,
            truncated: true,
        });
    }
    child.wait().await.ok()?.success().then_some(GitOutput {
        bytes,
        truncated: false,
    })
}

async fn git(root: &Path, args: &[&str], limit: usize) -> Option<Vec<u8>> {
    let output = git_output(root, args, limit).await?;
    (!output.truncated).then_some(output.bytes)
}

fn oid(bytes: &[u8]) -> Option<String> {
    let value = std::str::from_utf8(bytes.strip_suffix(b"\n")?).ok()?;
    ((value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| value.into())
}

fn path(raw: &[u8]) -> Option<&str> {
    let value = std::str::from_utf8(raw).ok()?;
    (!value.is_empty()
        && Path::new(value)
            .components()
            .all(|c| matches!(c, Component::Normal(_))))
    .then_some(value)
}

async fn untracked(root: &Path) -> Option<(BTreeSet<String>, bool)> {
    let output = git_output(
        root,
        &["ls-files", "-z", "--others", "--exclude-standard"],
        FRAME,
    )
    .await?;
    Some((
        output
            .records()
            .filter_map(path)
            .map(str::to_owned)
            .collect(),
        output.truncated,
    ))
}

async fn digest(root: &Path, rel: &str) -> Option<String> {
    let target = root.join(rel);
    if !regular(root, &target).await {
        return None;
    }
    oid(&git(root, &["hash-object", "--no-filters", "--", rel], 128).await?)
}

enum Untracked {
    Regular(Option<String>),
    Other(std::fs::FileType),
    Unavailable,
}

impl Untracked {
    async fn observe(root: &Path, rel: &str) -> Self {
        match tokio::fs::symlink_metadata(root.join(rel)).await {
            Ok(meta) if meta.is_file() => Self::Regular(digest(root, rel).await),
            Ok(meta) => Self::Other(meta.file_type()),
            Err(_) => Self::Unavailable,
        }
    }

    fn changed_from(&self, old: &Self) -> bool {
        match (old, self) {
            (Self::Regular(Some(old)), Self::Regular(Some(new))) => old != new,
            (Self::Other(old), Self::Other(new)) => old != new,
            (Self::Regular(_), Self::Other(_)) | (Self::Other(_), Self::Regular(_)) => true,
            _ => false,
        }
    }
}

async fn regular(root: &Path, target: &Path) -> bool {
    // Only expose regular files within this worktree, not symlink targets or gitlinks.
    tokio::fs::symlink_metadata(target)
        .await
        .is_ok_and(|m| m.is_file())
        && tokio::fs::canonicalize(target)
            .await
            .is_ok_and(|p| p.starts_with(root))
}

fn text(bytes: Vec<u8>) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

async fn worktree_text(root: &Path, target: &Path) -> Option<String> {
    if !regular(root, target).await {
        return None;
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(target).await.ok()?;
    if !file.metadata().await.ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(FRAME as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() > FRAME {
        return None;
    }
    text(bytes)
}

fn note(text: &str) -> Value {
    json!({"type":"content","content":{"type":"text","text":text}})
}

fn cost(value: &Value) -> Option<usize> {
    // At most one additional array separator per item.
    Some(serde_json::to_vec(value).ok()?.len() + 1)
}

impl Snapshot {
    pub async fn capture(cwd: &Path) -> Option<Self> {
        timeout(BUDGET, Self::capture_git(cwd)).await.ok().flatten()
    }

    async fn capture_git(cwd: &Path) -> Option<Self> {
        let raw = git(cwd, &["rev-parse", "--show-toplevel"], FRAME).await?;
        let root = tokio::fs::canonicalize(std::str::from_utf8(raw.strip_suffix(b"\n")?).ok()?)
            .await
            .ok()?;
        let stash = git(
            &root,
            &[
                "-c",
                "user.name=Shellboy ACP",
                "-c",
                "user.email=acp@example.invalid",
                "stash",
                "create",
            ],
            128,
        )
        .await?;
        let tree = if stash.is_empty() {
            oid(&git(&root, &["rev-parse", "--verify", "HEAD"], 128).await?)?
        } else {
            oid(&stash)?
        };
        let mut inventory = BTreeMap::new();
        let (names, untracked_incomplete) = untracked(&root).await?;
        for name in names {
            inventory.insert(name.clone(), Untracked::observe(&root, &name).await);
        }
        Some(Self {
            root,
            tree,
            untracked: inventory,
            untracked_incomplete,
        })
    }

    async fn old_text(&self, rel: &str) -> Option<Option<String>> {
        let spec = format!("{}:{rel}", self.tree);
        let raw = git(&self.root, &["ls-tree", "-z", &self.tree, "--", rel], FRAME).await?;
        if raw.is_empty() {
            return Some(None);
        }
        let mode = raw.split(|b| *b == b' ').next()?;
        if !matches!(mode, b"100644" | b"100755") {
            return None;
        }
        Some(Some(text(
            git(&self.root, &["cat-file", "blob", &spec], FRAME).await?,
        )?))
    }

    pub async fn report(&self, session: &str, turn: &str) -> Option<Value> {
        let mut report = None;
        let _ = timeout(BUDGET, async {
            if let Some((base, used, candidates)) = self.collect_locations(session, turn).await {
                // Commit the locations before optional reads can exhaust the shared budget.
                let report = report.insert(base);
                self.enrich_text(report, used, candidates).await;
            }
        })
        .await;
        report
    }

    async fn collect_locations(&self, session: &str, turn: &str) -> Option<LocationReport> {
        let names = git_output(
            &self.root,
            &[
                "diff",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
                &self.tree,
                "--",
            ],
            FRAME,
        )
        .await?;
        let mut changed = BTreeMap::new();
        for row in names.records() {
            let mut fields = row.splitn(3, |&b| b == b'\t');
            let binary = fields.next()? == b"-";
            fields.next()?;
            if let Some(name) = path(fields.next()?) {
                changed.insert(name.to_owned(), !binary);
            }
        }
        let (untracked, untracked_incomplete) = untracked(&self.root).await?;
        let mut omitted = names.truncated || self.untracked_incomplete || untracked_incomplete;
        for name in untracked {
            if let Some(old) = self.untracked.get(&name) {
                if Untracked::observe(&self.root, &name)
                    .await
                    .changed_from(old)
                {
                    changed.insert(name, false);
                }
            } else if !self.untracked_incomplete {
                changed.entry(name).or_insert(true);
            }
            // Missing from an incomplete baseline doesn't prove this is a new file.
        }
        for name in self.untracked.keys() {
            if tokio::fs::symlink_metadata(self.root.join(name))
                .await
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                changed.insert(name.clone(), false);
            }
        }
        if changed.is_empty() && !omitted {
            return None;
        }
        let mut report = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{
            "sessionUpdate":"tool_call", "toolCallId":format!("changed-files:{turn}"), "title":"Changed files",
            "kind":"edit", "status":"completed", "locations":[], "content":[]
        }}});
        let mut used = serde_json::to_vec(&report).ok()?.len() + 1;
        let update = &mut report["params"]["update"];
        let omission = note("Additional changed files omitted: report size limit reached.");
        let reserve = cost(&omission)?;
        let mut candidates = Vec::new();
        for (rel, allow_text) in changed {
            let target = self.root.join(&rel);
            let location = json!({"path": target.to_str()?});
            let deletion = if tokio::fs::symlink_metadata(&target)
                .await
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                Some(note(&format!("Deleted: {rel}")))
            } else {
                None
            };
            let size = cost(&location)? + deletion.as_ref().map_or(Some(0), cost)?;
            if used + size + reserve > FRAME {
                omitted = true;
                break;
            }
            used += size;
            update["locations"].as_array_mut()?.push(location);
            if let Some(deletion) = deletion {
                update["content"].as_array_mut()?.push(deletion);
            } else if allow_text && !self.untracked.contains_key(&rel) {
                candidates.push((rel, target));
            }
        }
        let content = update["content"].as_array_mut()?;
        if omitted {
            used += reserve;
            content.push(omission);
        }
        Some((report, used, candidates))
    }

    async fn enrich_text(
        &self,
        report: &mut Value,
        mut used: usize,
        candidates: Vec<(String, PathBuf)>,
    ) {
        let Some(content) = report["params"]["update"]["content"].as_array_mut() else {
            return;
        };
        for (rel, target) in candidates {
            let Some(new) = worktree_text(&self.root, &target).await else {
                continue;
            };
            let Some(old) = self.old_text(&rel).await else {
                continue;
            };
            if old.as_ref() == Some(&new) {
                continue;
            }
            let Some(path) = target.to_str() else {
                continue;
            };
            let diff = json!({"type":"diff","path":path,"oldText":old,"newText":new});
            let Some(cost) = cost(&diff) else {
                continue;
            };
            if cost <= FRAME - used {
                used += cost;
                content.push(diff);
            }
        }
    }
}
