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
            Publication::encode(record, log.last_offset)?.apply(
                self,
                &record.source,
                &after,
                &installed(&self.output)?,
            )?;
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
        let before = installed(&self.location.output)?;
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
        let prior_source = self
            .log
            .last
            .as_ref()
            .map_or(&self.source, |last| &last.source);
        let record = Record {
            state: self.state,
            source,
            policy: frozen,
            actor: actor.into(),
            change: action.into(),
            time: SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_err(|_| "entitlement clock unavailable")?
                .as_millis() as u64,
            before: summary(&before, prior_source, &old_deny)?,
            after: Value::Null,
        };
        let record = Record {
            after: summary(&after, &record.source, &record.state.deny)?,
            ..record
        };
        let publication = Publication::encode(&record, self.log.next_offset()?)?;
        self.log.append(&record, &self.location.state)?;
        publication
            .apply(self.location, &record.source, &after, &before)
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
        source: &Value,
        after: &Files,
        before: &Files,
    ) -> Result<()> {
        let existing = read(&location.members)?;
        if serde_json::from_slice::<Value>(&existing).ok().as_ref() != Some(source) {
            replace(&location.members, &self.members, false)?;
        } else {
            // The previous rename may have succeeded before its parent sync failed.
            sync_parent(&location.members)?;
        }
        for (path, body) in after.iter().filter(|(path, _)| !route(path)) {
            publish_file(&location.output, path, body)?;
        }
        for (path, body) in after.iter().filter(|(path, _)| route(path)) {
            publish_file(&location.output, path, body)?;
        }
        for removed in before.keys().filter(|path| !after.contains_key(*path)) {
            let path = location.output.join(removed);
            fs::remove_file(&path).map_err(|_| "cannot remove stale directory artifact")?;
            sync_parent(&path)?;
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

fn installed(root: &Path) -> Result<Files> {
    let mut files = Files::new();
    let studio = root.join("owners.json");
    if studio
        .try_exists()
        .map_err(|_| "cannot inspect installed Studio map")?
    {
        files.insert("owners.json".into(), read(&studio)?);
    }
    for entry in fs::read_dir(root).map_err(|_| "cannot scan directory output")? {
        let entry = entry.map_err(|_| "cannot inspect directory output")?;
        let name = entry.file_name();
        if !name.to_str().is_some_and(slug) {
            continue;
        }
        real_dir(&entry.path())?;
        let view = entry.path().join("view.json");
        if view
            .try_exists()
            .map_err(|_| "cannot inspect installed view")?
        {
            files.insert(Path::new(&name).join("view.json"), read(&view)?);
        }
        for kind in ["relay", "receiver"] {
            let dir = entry.path().join(kind);
            if !dir
                .try_exists()
                .map_err(|_| "cannot inspect installed routes")?
            {
                continue;
            }
            real_dir(&dir)?;
            for entry in fs::read_dir(&dir).map_err(|_| "cannot scan installed routes")? {
                let file = entry
                    .map_err(|_| "cannot inspect installed route")?
                    .file_name();
                if file
                    .to_str()
                    .and_then(|s| s.strip_suffix(".json"))
                    .is_some_and(slug)
                {
                    files.insert(Path::new(&name).join(kind).join(file), Vec::new());
                }
            }
        }
    }
    Ok(files)
}

fn publish_file(root: &Path, relative: &Path, bytes: &[u8]) -> Result<()> {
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
            Ok(()) => sync_parent(&parent)?,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => real_dir(&parent)?,
            Err(_) => return Err("cannot create artifact directory"),
        }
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
