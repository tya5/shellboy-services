use super::render::{self, BuildError};
#[path = "wal.rs"]
mod wal;
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shellboy_cgi::team_directory::{FILE_LIMIT, Result, View, read, slug};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::SystemTime,
};
use wal::{Checkpoint, Log, Record};

type Files = BTreeMap<PathBuf, Vec<u8>>;

#[derive(Args, Clone)]
pub struct Location {
    #[arg(long)]
    pub members: PathBuf,
    #[arg(long)]
    pub policy: PathBuf,
    #[arg(long)]
    pub output: PathBuf,
    #[arg(long)]
    pub state: PathBuf,
}

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
struct State {
    deny: BTreeSet<String>,
    revision: u64,
}

pub struct Locked<'a> {
    location: &'a Location,
    log: Log,
    _lock: File,
    state: State,
    pub source: Value,
}

fn private_open(path: &Path, read: bool) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).read(read).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts
        .open(path)
        .map_err(|_| "cannot open directory state file")?;
    if !file
        .metadata()
        .map_err(|_| "cannot inspect directory state file")?
        .is_file()
    {
        return Err("directory state file must be a regular file");
    }
    Ok(file)
}

impl Location {
    pub fn lock(&self) -> Result<Locked<'_>> {
        self.lock_with_sync(sync_parent)
    }

    fn lock_with_sync(&self, sync: impl Fn(&Path) -> Result<()>) -> Result<Locked<'_>> {
        if !self.output.is_absolute()
            || !self.state.is_absolute()
            || self.state.starts_with(&self.output)
            || self.output.starts_with(&self.state)
            || self.members.starts_with(&self.output)
            || self.policy.starts_with(&self.output)
            || !self.members.is_absolute()
            || !self.policy.is_absolute()
            || [&self.output, &self.state, &self.members, &self.policy]
                .iter()
                .any(|path| {
                    path.components()
                        .any(|c| c == std::path::Component::ParentDir)
                })
        {
            return Err(
                "absolute live paths required; keep private inputs and state outside the output root",
            );
        }
        real_dir(&self.state)?;
        real_dir(&self.output)?;
        let lock = private_open(&self.state.join("directory.lock"), false)?;
        lock.lock().map_err(|_| "cannot lock directory")?;
        let path = self.state.join("authority.json");
        let checkpoint: Option<Checkpoint> = if path
            .try_exists()
            .map_err(|_| "cannot inspect directory authority")?
        {
            Some(serde_json::from_slice(&read(&path)?).map_err(|_| "invalid directory authority")?)
        } else {
            None
        };
        let log = Log::open(&self.state, checkpoint.as_ref())?;
        let mut state = checkpoint.map_or_else(State::default, |applied| applied.state);
        if let Some(record) = log
            .last
            .as_ref()
            .filter(|last| last.state.revision > state.revision)
        {
            let mut policy = render::parse_policy(&record.policy)?;
            policy.revision = record.state.revision;
            let after = render::desired(
                &record.source,
                &policy,
                &record.state.deny,
                Some(&self.output),
            )?;
            Publication::encode(record, log.last_offset)?.apply(self, record, &after, &sync)?;
            state = record.state.clone();
        }
        let source =
            serde_json::from_slice(&read(&self.members)?).map_err(|_| "invalid members JSON")?;
        Ok(Locked {
            location: self,
            log,
            _lock: lock,
            state,
            source,
        })
    }
}

impl Locked<'_> {
    pub fn write(self, changed: Value, actor: &str, action: &str) -> Result<()> {
        self.publish(changed, None, actor, action, false)
            .map_err(Into::into)
    }

    pub fn write_scim(
        self,
        changed: Value,
        actor: &str,
        action: &str,
    ) -> std::result::Result<(), BuildError> {
        self.publish(changed, None, actor, action, true)
    }

    pub fn admin(self, member: &str, enabled: bool, actor: &str) -> Result<()> {
        if !slug(member)
            || !self.source["users"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|user| user["userName"] == member)
        {
            return Err("unknown member slug");
        }
        let source = self.source.clone();
        self.publish(
            source,
            Some((member, enabled)),
            actor,
            if enabled { "enable" } else { "disable" },
            false,
        )
        .map_err(Into::into)
    }

    fn publish(
        mut self,
        source: Value,
        admin: Option<(&str, bool)>,
        actor: &str,
        action: &str,
        skip_unchanged: bool,
    ) -> std::result::Result<(), BuildError> {
        if actor.is_empty() || actor.len() > 128 || actor.chars().any(char::is_control) {
            return Err("invalid entitlement actor".into());
        }
        let frozen =
            String::from_utf8(read(&self.location.policy)?).map_err(|_| "policy is not UTF-8")?;
        if skip_unchanged
            && self
                .log
                .last
                .as_ref()
                .is_some_and(|last| last.source == source && last.policy == frozen)
        {
            return Ok(());
        }
        let mut policy = render::parse_policy(&frozen)?;
        let old_deny = self.state.deny.clone();
        if let Some((member, enabled)) = admin {
            if enabled {
                self.state.deny.remove(member);
            } else {
                self.state.deny.insert(member.into());
            }
        }
        policy.revision = policy
            .revision
            .max(self.state.revision)
            .checked_add(1)
            .ok_or("directory revision exhausted")?;
        self.state.revision = policy.revision;
        let after = render::desired(
            &source,
            &policy,
            &self.state.deny,
            Some(&self.location.output),
        )?;
        let (before, before_outputs) = match &self.log.last {
            Some(last) => (last.after.clone(), last.after_outputs.clone()),
            None => (
                summary(&Files::new(), &self.source, &old_deny)?,
                BTreeSet::new(),
            ),
        };
        let record = Record {
            after: summary(&after, &source, &self.state.deny)?,
            after_outputs: after.keys().cloned().collect(),
            state: self.state,
            source,
            policy: frozen,
            actor: actor.into(),
            change: action.into(),
            time: SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_err(|_| "entitlement clock unavailable")?
                .as_millis() as u64,
            before,
            before_outputs,
        };
        let publication = Publication::encode(&record, self.log.next_offset()?)?;
        self.log.append(&record, &self.location.state)?;
        publication
            .apply(self.location, &record, &after, &sync_parent)
            .map_err(Into::into)
    }
}

struct Publication {
    members: Vec<u8>,
    checkpoint: Vec<u8>,
}

impl Publication {
    fn encode(record: &Record, offset: u64) -> Result<Self> {
        Ok(Self {
            members: encode(&record.source)?,
            checkpoint: encode(&Checkpoint {
                state: record.state.clone(),
                offset,
            })?,
        })
    }

    fn apply(
        self,
        location: &Location,
        record: &Record,
        after: &Files,
        sync: &impl Fn(&Path) -> Result<()>,
    ) -> Result<()> {
        if !record.after_outputs.iter().eq(after.keys())
            || !record.before_outputs.iter().all(|path| output_path(path))
        {
            return Err("invalid journaled output set");
        }
        let existing = read(&location.members)?;
        if serde_json::from_slice::<Value>(&existing).ok().as_ref() != Some(&record.source) {
            replace(&location.members, &self.members, false)?;
        } else {
            // The previous rename may have succeeded before its parent sync failed.
            sync_parent(&location.members)?;
        }
        for (path, body) in after.iter().filter(|(path, _)| !route(path)) {
            publish_file(&location.output, path, body, sync)?;
        }
        for (path, body) in after.iter().filter(|(path, _)| route(path)) {
            publish_file(&location.output, path, body, sync)?;
        }
        for removed in record.before_outputs.difference(&record.after_outputs) {
            remove_output(&location.output, removed, sync)?;
        }
        // The applied revision must not move ahead of any live artifact.
        replace(
            &location.state.join("authority.json"),
            &self.checkpoint,
            false,
        )
    }
}

fn sync_parent(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path.parent().ok_or("missing directory parent")?)
        .and_then(|parent| parent.sync_all())
        .map_err(|_| "cannot sync directory parent")?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn encode(object: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(object).map_err(|_| "cannot encode directory state")?;
    bytes.push(b'\n');
    if bytes.len() > FILE_LIMIT {
        return Err("directory state file exceeds 1 MiB");
    }
    Ok(bytes)
}

fn summary(files: &Files, source: &Value, deny: &BTreeSet<String>) -> Result<Value> {
    let mut members = BTreeMap::new();
    let mut edges = Vec::new();
    for (path, bytes) in files {
        if path.file_name().is_some_and(|name| name == "view.json") {
            let view: View =
                serde_json::from_slice(bytes).map_err(|_| "invalid installed member view")?;
            members.insert(view.self_id.clone(), view.active);
            edges.extend(
                view.outgoing
                    .iter()
                    .map(|edge| json!([view.self_id, edge.relation, edge.peer, edge.bounds])),
            );
        }
    }
    let groups: BTreeMap<_, _> = source["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| Some((group["id"].as_str()?, &group["members"])))
        .collect();
    let idp_active: BTreeMap<_, _> = source["users"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|user| Some((user["userName"].as_str()?, user["active"].as_bool()?)))
        .collect();
    let studio: Value = match files.get(Path::new("owners.json")) {
        Some(bytes) => serde_json::from_slice(bytes).map_err(|_| "invalid installed Studio map")?,
        None => json!([]),
    };
    Ok(
        json!({"members":members,"idp_active":idp_active,"edges":edges,"groups":groups,"studio":studio,"admin_deny":deny}),
    )
}

fn real_dir(path: &Path) -> Result<()> {
    if !fs::symlink_metadata(path)
        .map_err(|_| "directory must already exist")?
        .is_dir()
    {
        return Err("expected a real directory, not a link");
    }
    Ok(())
}

fn route(path: &Path) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "relay" || name == "receiver")
}

fn output_path(path: &Path) -> bool {
    use std::path::Component::Normal;
    let mut parts = path.components();
    let Some(Normal(member)) = parts.next() else {
        return false;
    };
    let Some(second) = parts.next() else {
        return member == "owners.json";
    };
    if !member.to_str().is_some_and(slug) {
        return false;
    }
    match (second, parts.next(), parts.next()) {
        (Normal(view), None, None) => view == "view.json",
        (Normal(kind), Some(Normal(file)), None) if kind == "relay" || kind == "receiver" => file
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .is_some_and(slug),
        _ => false,
    }
}

fn remove_output(root: &Path, relative: &Path, sync: &impl Fn(&Path) -> Result<()>) -> Result<()> {
    let mut parent = root.to_owned();
    for component in relative
        .parent()
        .ok_or("missing artifact parent")?
        .components()
    {
        parent.push(component);
        match fs::symlink_metadata(&parent) {
            Ok(metadata) if metadata.is_dir() => (),
            // If the whole directory is gone, make its absence durable instead.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return sync(&parent),
            _ => return Err("invalid stale artifact parent"),
        }
    }
    let path = root.join(relative);
    match fs::remove_file(&path) {
        Ok(()) => (),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err("cannot remove stale directory artifact"),
    }
    sync(&path)
}

fn publish_file(
    root: &Path,
    relative: &Path,
    bytes: &[u8],
    sync: &impl Fn(&Path) -> Result<()>,
) -> Result<()> {
    let target = root.join(relative);
    let mut parent = root.to_owned();
    for component in relative
        .parent()
        .ok_or("missing artifact parent")?
        .components()
    {
        parent.push(component);
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(&parent) {
            Ok(()) => (),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => real_dir(&parent)?,
            Err(_) => return Err("cannot create artifact directory"),
        }
        sync(&parent)?;
    }
    replace(&target, bytes, true)
}

fn replace(path: &Path, bytes: &[u8], shared: bool) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("missing file parent")?)
        .map_err(|_| "cannot prepare directory update")?;
    if shared {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Traverse/read access is controlled by the admin-protected output root.
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o640))
                .map_err(|_| "cannot set artifact permissions")?;
        }
    }
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|_| "cannot write directory update")?;
    temp.persist(path)
        .map_err(|_| "cannot replace directory file")?;
    sync_parent(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_resyncs_created_and_removed_entries_before_checkpointing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let location = Location {
            members: root.join("members.json"),
            policy: root.join("team.toml"),
            output: root.join("live"),
            state: root.join("state"),
        };
        fs::create_dir(&location.output).unwrap();
        fs::create_dir(&location.state).unwrap();
        let source = |name| {
            json!({"schema":1,"users":[{
            "id":name, "userName":name, "displayName":name, "active":true
        }],"groups":[]})
        };
        let policy_text = r#"schema = 1
team = "fixture"
revision = 1
owners = {}
[relations.ask]
transport = "restricted-ssh"
request_bytes = 4096
answer_bytes = 4096
"#;
        fs::write(&location.policy, policy_text).unwrap();
        fs::write(&location.members, encode(&source("old")).unwrap()).unwrap();
        location
            .lock()
            .unwrap()
            .write(source("old"), "admin", "publish")
            .unwrap();
        let marker = location.state.join("authority.json");
        let prior = read(&marker).unwrap();
        let retired = location.output.join("old/view.json");
        let created = location.output.join("new");

        // Persist the next transition without applying it, as after a stopped writer.
        let mut locked = location.lock().unwrap();
        let (before, before_outputs) = {
            let last = locked.log.last.as_ref().unwrap();
            (last.after.clone(), last.after_outputs.clone())
        };
        let mut policy = render::parse_policy(policy_text).unwrap();
        policy.revision = locked.state.revision + 1;
        let next = source("new");
        let files = render::desired(&next, &policy, &locked.state.deny, Some(&location.output))
            .ok()
            .unwrap();
        let record = Record {
            after: summary(&files, &next, &locked.state.deny).unwrap(),
            after_outputs: files.keys().cloned().collect(),
            before,
            before_outputs,
            source: next,
            policy: policy_text.into(),
            state: State {
                revision: policy.revision,
                ..State::default()
            },
            actor: "admin".into(),
            change: "publish".into(),
            time: 1,
        };
        locked.log.append(&record, &location.state).unwrap();
        drop(locked);

        let fail_sync = |target: &Path| {
            assert_eq!(
                location
                    .lock_with_sync(|path| {
                        if path == target {
                            Err("injected parent sync failure")
                        } else {
                            sync_parent(path)
                        }
                    })
                    .err(),
                Some("injected parent sync failure")
            );
            assert_eq!(read(&marker).unwrap(), prior);
        };
        fail_sync(&created);
        assert!(created.is_dir());
        fail_sync(&created); // Visibility does not make the new directory durable.
        fail_sync(&retired);
        assert!(!retired.exists());
        fail_sync(&retired); // An already-unlinked file still owes its parent sync.

        let recovered = location.lock().unwrap();
        assert_eq!(recovered.state.revision, record.state.revision);
        assert_eq!(recovered.source, record.source);
        assert_ne!(read(&marker).unwrap(), prior);
        assert!(created.join("view.json").is_file());
        assert!(!retired.exists());
    }
}
