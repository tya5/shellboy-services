#[path = "directory_entitlements.rs"]
mod entitlements;
#[path = "directory_scim.rs"]
mod scim;
use super::{
    directory_policy::{self, Directory, slug},
    directory_wire::{Admission, Check, Request, Response, Result, Submission, WIRE_LIMIT},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    task::JoinSet,
    time::timeout,
};

const UNAVAILABLE: &str = "directory_unavailable";
const INVALID: &str = "invalid_directory_input";
const FORBIDDEN: &str = "directory_forbidden";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    database: PathBuf,
    sockets: Vec<Endpoint>,
    scim: Option<scim::Config>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    path: PathBuf,
    uid: u32,
    role: Role,
}
#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Role {
    Admin,
    Resolver,
    Member { member: String },
    Receiver { from: String, to: String },
    ExecRelay { from: String, to: String },
}

struct Store {
    db: Connection,
    admin_actor: String,
    scim_enabled: bool,
    bindings: BTreeSet<(String, String)>,
}

fn sql<T>(r: rusqlite::Result<T>) -> Result<T> {
    r.map_err(|_| UNAVAILABLE)
}

impl Store {
    fn open(path: &Path, bindings: BTreeSet<(String, String)>, scim_enabled: bool) -> Result<Self> {
        let parent = fs::symlink_metadata(path.parent().ok_or(INVALID)?).map_err(|_| INVALID)?;
        if !path.is_absolute()
            || !parent.is_dir()
            || parent.mode() & 0o077 != 0
            || parent.uid() != unsafe { libc::geteuid() }
        {
            return Err(INVALID);
        }
        match fs::symlink_metadata(path) {
            Ok(meta)
                if !meta.is_file() || meta.uid() != parent.uid() || meta.mode() & 0o077 != 0 =>
            {
                return Err(INVALID);
            }
            Ok(_) => (),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                use std::os::unix::fs::OpenOptionsExt;
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)
                    .map_err(|_| UNAVAILABLE)?;
            }
            Err(_) => return Err(UNAVAILABLE),
        }
        let db = sql(Connection::open(path))?;
        sql(db.busy_timeout(Duration::ZERO))?;
        sql(db.execute_batch("PRAGMA locking_mode=EXCLUSIVE; PRAGMA journal_mode=DELETE; PRAGMA synchronous=EXTRA; PRAGMA fullfsync=ON;
            BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS directory (singleton INTEGER PRIMARY KEY CHECK(singleton=1), revision INTEGER NOT NULL, snapshot TEXT NOT NULL, inputs TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS entitlement (revision INTEGER PRIMARY KEY, record TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS admission (src TEXT NOT NULL, dst TEXT NOT NULL, request TEXT NOT NULL, operation TEXT NOT NULL, bytes INTEGER NOT NULL, answer INTEGER NOT NULL, message TEXT, PRIMARY KEY(src,dst,request));
            CREATE TABLE IF NOT EXISTS activity (seq INTEGER PRIMARY KEY, time INTEGER NOT NULL, request TEXT NOT NULL, src TEXT NOT NULL, dst TEXT NOT NULL, bytes INTEGER NOT NULL, outcome TEXT NOT NULL);
            COMMIT;"))?;
        Ok(Self {
            db,
            bindings,
            scim_enabled,
            admin_actor: "admin".into(),
        })
    }

    fn directory(&self) -> Result<(i64, Directory)> {
        let (rev, snapshot): (i64, String) =
            sql(self
                .db
                .query_row("SELECT revision,snapshot FROM directory", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                }))?;
        Ok((
            rev,
            serde_json::from_str(&snapshot).map_err(|_| UNAVAILABLE)?,
        ))
    }

    fn resolve(&self, identity: directory_policy::Identity) -> Result<Value> {
        let (_, directory) = self.directory()?;
        let result = directory.studio_owners.iter().find(|assignment| {
            assignment.identity().as_ref() == Some(&identity)
                && directory
                    .members
                    .get(&assignment.member)
                    .is_some_and(|member| member.active)
        });
        Ok(match result {
            Some(assignment) => json!({"backend":assignment.backend}),
            None => json!({"denied":true}),
        })
    }

    fn reach(&self, member: &str, incoming: bool) -> Result<Value> {
        let (revision, current) = self.directory()?;
        if !current.members.contains_key(member) {
            return Err(FORBIDDEN);
        }
        let mut edges = Vec::new();
        for (from, to) in self.bindings.intersection(&current.edges) {
            let (me, peer) = if incoming { (to, from) } else { (from, to) };
            if me == member && current.members[from].active && current.members[to].active {
                edges.push(json!({"peer":format!("{}/{peer}",current.team),"relation":"ask","recipient":(!incoming).then(|| format!("bridge-{to}"))}));
            }
        }
        Ok(json!({"revision":revision,"edges":edges}))
    }

    fn exec_binding(&self, source: &str, destination: &str) -> Result<Value> {
        use super::{directory_policy::Binding, exec_route::ExecRoute};
        if !self.bindings.contains(&(source.into(), destination.into())) {
            return Err(FORBIDDEN);
        }
        let (_, current) = self.directory()?;
        for Binding::Exec {
            from,
            to,
            runtime,
            sender,
            receiver,
        } in current.bindings
        {
            if from == source && to == destination {
                return serde_json::to_value(ExecRoute {
                    runtime,
                    sender,
                    receiver,
                    recipient: format!("bridge-{to}"),
                })
                .map_err(|_| UNAVAILABLE);
            }
        }
        Err("exec_binding_unavailable")
    }

    fn lookup(&self, from: &str, to: &str, key: &str) -> Result<Check> {
        if !uuid(key) {
            return Err(INVALID);
        }
        let admission = sql(self.db.query_row("SELECT operation,answer,message FROM admission WHERE src=?1 AND dst=?2 AND request=?3", params![from,to,key], |r| {
            Ok(Admission { operation:r.get(0)?,answer_bytes:usize::from(r.get::<_,u16>(1)?),message:r.get(2)? })
        }).optional())?;
        Ok(match admission {
            Some(admission) if admission.message.is_some() => Check::Confirmed { admission },
            Some(admission) => Check::Prepared { admission },
            None => Check::Absent,
        })
    }

    fn check(
        &mut self,
        from: &str,
        to: &str,
        key: &str,
        submission: Option<Submission>,
    ) -> Result<Check> {
        let previous = self.lookup(from, to, key)?;
        if matches!(previous, Check::Confirmed { .. }) {
            return Ok(previous);
        }
        let (_, current) = self.directory()?;
        let bytes = submission.as_ref().map_or(0, |s| s.bytes);
        let refused = if !current.edges.contains(&(from.into(), to.into())) {
            Some("rejected-no-edge")
        } else if !current.members[from].active || !current.members[to].active {
            Some("rejected-inactive")
        } else if submission
            .as_ref()
            .is_some_and(|s| bytes > current.request_bytes.min(s.request_limit))
        {
            Some("too-large")
        } else {
            None
        };
        if let Some(reason) = refused {
            record(&self.db, key, &current.team, from, to, bytes, reason)?;
            return Err(reason);
        }
        let Some(submission) = submission else {
            return Ok(Check::Absent);
        };
        if !valid_epoch(&submission.epoch)
            || !(1..=8192).contains(&submission.request_limit)
            || !(1..=8192).contains(&submission.answer_limit)
        {
            return Err(INVALID);
        }
        let answer = current.answer_bytes.min(submission.answer_limit);
        let operation = match previous {
            Check::Prepared { admission } => {
                if submission.saved_operation.as_deref() != Some(&admission.operation) {
                    return Err(INVALID);
                }
                if admission.operation.split_once(':').map(|(epoch, _)| epoch)
                    != Some(&submission.epoch)
                {
                    return Err(INVALID);
                }
                admission.operation
            }
            _ if submission.saved_operation.is_some() => return Err(UNAVAILABLE),
            _ => format!(
                "{}:team/{}/{from}/{to}/{key}",
                submission.epoch, current.team
            ),
        };
        sql(self.db.execute(
            "INSERT INTO admission VALUES(?1,?2,?3,?4,?5,?6,NULL)
            ON CONFLICT(src,dst,request) DO UPDATE SET bytes=excluded.bytes,answer=excluded.answer",
            params![from, to, key, operation, bytes as i64, answer as i64],
        ))?;
        Ok(Check::Prepared {
            admission: Admission {
                operation,
                answer_bytes: answer,
                message: None,
            },
        })
    }

    fn confirm(
        &mut self,
        from: &str,
        to: &str,
        key: &str,
        operation: &str,
        message: &str,
    ) -> Result<Check> {
        if !uuid(message) {
            return Err(INVALID);
        }
        let (_, current) = self.directory()?;
        let tx = sql(self.db.transaction())?;
        let (saved, bytes, answer, confirmed): (String,u16,u16,Option<String>) = sql(tx.query_row(
            "SELECT operation,bytes,answer,message FROM admission WHERE src=?1 AND dst=?2 AND request=?3", params![from,to,key], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))))?;
        if saved != operation || confirmed.as_deref().is_some_and(|id| id != message) {
            return Err(INVALID);
        }
        if confirmed.is_none() {
            sql(tx.execute(
                "UPDATE admission SET message=?4 WHERE src=?1 AND dst=?2 AND request=?3",
                params![from, to, key, message],
            ))?;
            record(
                &tx,
                key,
                &current.team,
                from,
                to,
                usize::from(bytes),
                "accepted",
            )?;
        }
        sql(tx.commit())?;
        Ok(Check::Confirmed {
            admission: Admission {
                operation: saved,
                answer_bytes: usize::from(answer),
                message: Some(message.into()),
            },
        })
    }

    fn activity(&self, after: i64) -> Result<Value> {
        if after < 0 {
            return Err(INVALID);
        }
        let mut stmt = sql(self.db.prepare("SELECT seq,time,request,src,dst,bytes,outcome FROM activity WHERE seq>?1 ORDER BY seq LIMIT 128"))?;
        let mut rows = sql(stmt.query([after]))?;
        let mut entries = Vec::new();
        let mut last = None;
        while let Some(r) = sql(rows.next())? {
            last = Some(sql(r.get::<_, i64>(0))?);
            entries.push(json!({"time":sql(r.get::<_,i64>(1))?,"request_id":sql(r.get::<_,String>(2))?,"from":sql(r.get::<_,String>(3))?,"to":sql(r.get::<_,String>(4))?,"relation":"ask","bytes":sql(r.get::<_,i64>(5))?,"outcome":sql(r.get::<_,String>(6))?}));
        }
        Ok(json!({"entries":entries,"last":last}))
    }

    fn dispatch(&mut self, role: &Role, req: Request) -> Result<Value> {
        let encode = |r: Check| serde_json::to_value(r).map_err(|_| UNAVAILABLE);
        match (role, req) {
            (Role::Admin, Request::Publish { members, policy }) => self.publish(members, policy),
            (Role::Admin, Request::SetDeny { member, deny }) => self.set_deny(&member, deny),
            (Role::Admin, Request::Entitlements { after }) => self.entitlements(after),
            (Role::ExecRelay { from, to }, Request::ExecBinding) => self.exec_binding(from, to),
            (Role::Admin, Request::Activity { after }) => self.activity(after),
            (Role::Member { member }, Request::Reach { incoming }) => self.reach(member, incoming),
            (Role::Receiver { from, to }, Request::Lookup { key }) => {
                encode(self.lookup(from, to, &key)?)
            }
            (Role::Receiver { from, to }, Request::Check { key, submission }) => {
                encode(self.check(from, to, &key, submission)?)
            }
            (
                Role::Receiver { from, to },
                Request::Confirm {
                    key,
                    operation,
                    message,
                },
            ) => encode(self.confirm(from, to, &key, &operation, &message)?),
            _ => Err(FORBIDDEN),
        }
    }
}

fn record(
    db: &Connection,
    key: &str,
    team: &str,
    from: &str,
    to: &str,
    bytes: usize,
    outcome: &str,
) -> Result<()> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| UNAVAILABLE)?
        .as_millis() as i64;
    sql(db.execute(
        "INSERT INTO activity(time,request,src,dst,bytes,outcome) VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            time,
            key,
            format!("{team}/{from}"),
            format!("{team}/{to}"),
            bytes as i64,
            outcome
        ],
    ))?;
    Ok(())
}

fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}
fn valid_epoch(s: &str) -> bool {
    s.split_once('.')
        .is_some_and(|(id, seq)| uuid(id) && seq.parse::<u64>().is_ok())
}

pub(super) async fn serve(path: &Path) -> Result<()> {
    let config: Config = serde_json::from_str(&super::read(path)?).map_err(|_| INVALID)?;
    if config.sockets.is_empty() || config.sockets.len() > 512 {
        return Err(INVALID);
    }
    let mut bindings = BTreeSet::new();
    let mut relays = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut admin = None;
    for endpoint in &config.sockets {
        if !endpoint.path.is_absolute() || !paths.insert(&endpoint.path) {
            return Err(INVALID);
        }
        match &endpoint.role {
            Role::Admin if admin.is_none() => admin = Some(endpoint.uid),
            Role::Member { member } if slug(member) => (),
            Role::Resolver => (),
            Role::ExecRelay { from, to }
                if from != to
                    && slug(from)
                    && slug(to)
                    && relays.insert((from.clone(), to.clone())) => {}
            Role::Receiver { from, to }
                if from != to
                    && slug(from)
                    && slug(to)
                    && bindings.insert((from.clone(), to.clone())) => {}
            _ => return Err(INVALID),
        }
    }
    if admin.is_none()
        || !relays.is_subset(&bindings)
        || config.sockets.iter().any(|endpoint| {
            matches!(endpoint.role, Role::ExecRelay { .. }) && Some(endpoint.uid) != admin
        })
    {
        return Err(INVALID);
    }
    let store = Arc::new(Mutex::new(Store::open(
        &config.database,
        bindings,
        config.scim.is_some(),
    )?));
    let limit = Arc::new(Semaphore::new(16));
    let mut listeners = Vec::new();
    for endpoint in config.sockets {
        let parent =
            fs::symlink_metadata(endpoint.path.parent().ok_or(INVALID)?).map_err(|_| INVALID)?;
        if !parent.is_dir()
            || parent.mode() & 0o022 != 0
            || parent.uid() != unsafe { libc::geteuid() }
        {
            return Err(INVALID);
        }
        let listener = UnixListener::bind(&endpoint.path).map_err(|_| UNAVAILABLE)?;
        listeners.push((listener, endpoint));
        fs::set_permissions(
            &listeners.last().ok_or(UNAVAILABLE)?.1.path,
            fs::Permissions::from_mode(0o666),
        )
        .map_err(|_| UNAVAILABLE)?;
    }
    let mut tasks = JoinSet::new();
    if let Some(scim) = config.scim {
        let (listener, state) = scim.bind(store.clone()).await?;
        tasks.spawn(scim::serve(listener, state));
    }
    println!("directory_ready");
    for (listener, endpoint) in listeners {
        let store = store.clone();
        let limit = limit.clone();
        tasks.spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.map_err(|_| UNAVAILABLE)?;
                let Ok(permit) = limit.clone().try_acquire_owned() else {
                    continue;
                };
                let store = store.clone();
                let role = endpoint.role.clone();
                let uid = endpoint.uid;
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = session(stream, uid, role, store).await;
                });
            }
            #[allow(unreachable_code)]
            Ok::<(), &'static str>(())
        });
    }
    tasks
        .join_next()
        .await
        .ok_or(UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?
}

async fn session(
    mut stream: UnixStream,
    uid: u32,
    role: Role,
    store: Arc<Mutex<Store>>,
) -> Result<()> {
    let authorized = stream.peer_cred().is_ok_and(|peer| peer.uid() == uid);
    if matches!(role, Role::Resolver) {
        if !authorized {
            return Err(FORBIDDEN);
        }
        let mut bytes = Vec::new();
        timeout(
            Duration::from_secs(4),
            (&mut stream).take(4097).read_to_end(&mut bytes),
        )
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?;
        if bytes.len() > 4096 {
            return Err(INVALID);
        }
        let identity = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let reply = tokio::task::spawn_blocking(move || {
            store.lock().map_err(|_| UNAVAILABLE)?.resolve(identity)
        })
        .await
        .map_err(|_| UNAVAILABLE)??;
        let frame = serde_json::to_vec(&reply).map_err(|_| UNAVAILABLE)?;
        if frame.len() > 4096 {
            return Err(UNAVAILABLE);
        }
        stream.write_all(&frame).await.map_err(|_| UNAVAILABLE)?;
        return Ok(());
    }
    let mut bytes = Vec::new();
    timeout(
        Duration::from_secs(4),
        (&mut stream)
            .take(WIRE_LIMIT as u64 + 1)
            .read_to_end(&mut bytes),
    )
    .await
    .map_err(|_| UNAVAILABLE)?
    .map_err(|_| UNAVAILABLE)?;
    let result = if !authorized {
        Err(FORBIDDEN)
    } else if bytes.len() > WIRE_LIMIT {
        Err(INVALID)
    } else if let Ok(req) = serde_json::from_slice(&bytes) {
        tokio::task::spawn_blocking(move || {
            store.lock().map_err(|_| UNAVAILABLE)?.dispatch(&role, req)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
    } else {
        Err(INVALID)
    };
    let response = match result {
        Ok(result) => Response::Ok { result },
        Err(error) => Response::Err {
            error: error.into(),
        },
    };
    let data = serde_json::to_vec(&response).map_err(|_| UNAVAILABLE)?;
    timeout(Duration::from_secs(4), stream.write_all(&data))
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)
}
