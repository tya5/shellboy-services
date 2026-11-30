use serde::Deserialize;
use serde_json::{Value, json};
use shellboy_cgi::team_directory::{
    self as directory, Bounds, Edge, FILE_LIMIT, Member, Receiver, Result, SCHEMA, View, slug,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct Source {
    schema: u32,
    users: Vec<User>,
    groups: Vec<Group>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct User {
    id: String,
    user_name: String,
    display_name: String,
    external_id: Option<String>,
    active: bool,
    #[serde(
        rename = "urn:shellboy:params:scim:schemas:extension:team:2.0:User",
        default
    )]
    extension: Extension,
}
#[derive(Default, Deserialize)]
struct Extension {
    #[serde(default)]
    description: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    id: String,
    display_name: Option<String>,
    external_id: Option<String>,
    members: Vec<GroupMember>,
}
#[derive(Deserialize)]
struct GroupMember {
    value: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    schema: u32,
    team: String,
    pub(super) revision: u64,
    #[serde(default)]
    visibility: Visibility,
    relations: Registry,
    #[serde(default)]
    tuples: Vec<Tuple>,
    owners: BTreeMap<String, Owner>,
    #[serde(default)]
    bindings: Vec<Binding>,
    #[serde(default)]
    studio: BTreeMap<String, Studio>,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Visibility {
    #[default]
    Team,
    Related,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    ask: Relation,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Relation {
    transport: Transport,
    request_bytes: usize,
    answer_bytes: usize,
}
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Transport {
    RestrictedSsh,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tuple {
    from: String,
    to: String,
    relation: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Owner {
    shellboy: PathBuf,
    data_dir: PathBuf,
    thread: String,
    view: PathBuf,
    activity: PathBuf,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    from: String,
    to: String,
    ssh_config: PathBuf,
    ssh_host: String,
    state_dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Studio {
    identity: Identity,
    socket: PathBuf,
    uid: u32,
}

#[derive(Deserialize, serde::Serialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(untagged)]
enum Identity {
    Gateway(String),
    Oidc { issuer: String, subject: String },
}

impl Identity {
    fn valid(&self) -> bool {
        match self {
            Self::Gateway(name) => {
                !name.is_empty()
                    && clean_text(name, 256)
                    && name == name.trim()
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_graphic() || byte == b' ')
            }
            Self::Oidc { issuer, subject } => {
                !subject.is_empty()
                    && clean_text(subject, 256)
                    && url::Url::parse(issuer).is_ok_and(|url| {
                        url.scheme() == "https"
                            && url.host().is_some()
                            && url.username().is_empty()
                            && url.password().is_none()
                            && url.query().is_none()
                            && url.fragment().is_none()
                    })
            }
        }
    }
}

fn expand<'a>(
    selector: &'a str,
    users: &BTreeMap<&str, &User>,
    groups: &BTreeMap<&str, BTreeSet<&'a str>>,
) -> Result<Vec<&'a str>> {
    if let Some(slug) = selector
        .strip_prefix("member:")
        .filter(|x| users.contains_key(x))
    {
        return Ok(vec![slug]);
    }
    selector
        .strip_prefix("group:")
        .and_then(|id| groups.get(id))
        .map(|members| members.iter().copied().collect())
        .ok_or("unknown tuple selector")
}

fn clean_text(value: &str, max: usize) -> bool {
    value.len() <= max && !value.chars().any(char::is_control)
}

pub(super) enum BuildError {
    InvalidSource,
    DuplicateSource,
    Other(&'static str),
}

impl From<&'static str> for BuildError {
    fn from(error: &'static str) -> Self {
        Self::Other(error)
    }
}

impl From<BuildError> for &'static str {
    fn from(error: BuildError) -> Self {
        match error {
            BuildError::InvalidSource => "invalid member source",
            BuildError::DuplicateSource => "duplicate member source identity or name",
            BuildError::Other(error) => error,
        }
    }
}

type Users<'a> = BTreeMap<&'a str, &'a User>;
type Groups<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

impl Source {
    fn validate(&self) -> std::result::Result<(Users<'_>, Groups<'_>), BuildError> {
        use BuildError::{DuplicateSource, InvalidSource};
        if self.schema != SCHEMA || self.users.len() > 256 || self.groups.len() > 256 {
            return Err(InvalidSource);
        }
        let invalid_name = |name: &str| name.is_empty() || !clean_text(name, 128);
        let invalid_external = |id: Option<&str>| id.is_some_and(|id| !clean_text(id, 256));
        let mut users = BTreeMap::new();
        let mut ids = BTreeMap::new();
        for user in &self.users {
            if !slug(&user.user_name)
                || user.id.is_empty()
                || !clean_text(&user.id, 256)
                || invalid_name(&user.display_name)
                || invalid_external(user.external_id.as_deref())
                || !clean_text(&user.extension.description, 512)
            {
                return Err(InvalidSource);
            }
            if ids
                .insert(user.id.as_str(), user.user_name.as_str())
                .is_some()
                || users.insert(user.user_name.as_str(), user).is_some()
            {
                return Err(DuplicateSource);
            }
        }
        let mut groups = BTreeMap::new();
        let mut group_names = BTreeSet::new();
        for group in &self.groups {
            if group.id.is_empty()
                || !clean_text(&group.id, 256)
                || group.members.len() > 256
                || invalid_external(group.external_id.as_deref())
                || group.display_name.as_deref().is_some_and(invalid_name)
            {
                return Err(InvalidSource);
            }
            let members = group
                .members
                .iter()
                .map(|member| ids.get(member.value.as_str()).copied().ok_or(InvalidSource))
                .collect::<std::result::Result<BTreeSet<_>, _>>()?;
            if groups.insert(group.id.as_str(), members).is_some()
                || group
                    .display_name
                    .as_ref()
                    .is_some_and(|name| !group_names.insert(name.to_ascii_lowercase()))
            {
                return Err(DuplicateSource);
            }
        }
        Ok((users, groups))
    }
}

pub(super) fn desired(
    source: &Value,
    policy: &Policy,
    deny: &BTreeSet<String>,
    live: Option<&Path>,
) -> std::result::Result<BTreeMap<PathBuf, Vec<u8>>, BuildError> {
    let mut source: Source =
        serde_json::from_value(source.clone()).map_err(|_| BuildError::InvalidSource)?;
    for user in &mut source.users {
        user.active &= !deny.contains(&user.user_name);
    }
    stage(&source, policy, live)
}

fn stage(
    source: &Source,
    policy: &Policy,
    live: Option<&Path>,
) -> std::result::Result<BTreeMap<PathBuf, Vec<u8>>, BuildError> {
    if policy.schema != SCHEMA || !slug(&policy.team) || policy.revision == 0 {
        return Err("unsupported directory schema or invalid team revision".into());
    }
    if policy.tuples.len() > 4096 {
        return Err("directory exceeds tuple bound".into());
    }
    let Relation {
        transport: Transport::RestrictedSsh,
        request_bytes,
        answer_bytes,
    } = policy.relations.ask;
    let bounds = Bounds {
        request_bytes,
        answer_bytes,
    };
    if !bounds.valid() {
        return Err("invalid ask byte bounds".into());
    }
    let (users, groups) = source.validate()?;
    if users
        .keys()
        .any(|name| name.len() + policy.team.len() + 1 > 64)
    {
        return Err("qualified user name exceeds route label bound".into());
    }
    let mut edges = BTreeSet::new();
    for tuple in &policy.tuples {
        if tuple.relation != "ask" {
            return Err("unsupported relation".into());
        }
        let to = expand(&tuple.to, &users, &groups)?;
        for from in expand(&tuple.from, &users, &groups)? {
            for &to in &to {
                if from != to && edges.insert((from, to)) && edges.len() > 4096 {
                    return Err("too many expanded edges".into());
                }
            }
        }
    }
    let mut targets = BTreeSet::new();
    let mut data_dirs = BTreeSet::new();
    for (member, owner) in &policy.owners {
        if !slug(member)
            || live.is_some_and(|root| owner.view != root.join(member).join("view.json"))
            || [
                &owner.shellboy,
                &owner.data_dir,
                &owner.view,
                &owner.activity,
            ]
            .iter()
            .any(|path| !path.is_absolute())
            || !exact_thread(&owner.thread)
            || !data_dirs.insert(&owner.data_dir)
            || !targets.insert(&owner.view)
            || !targets.insert(&owner.activity)
        {
            return Err("invalid or shared owner binding".into());
        }
    }
    let mut bindings = BTreeMap::new();
    let mut state_dirs = BTreeSet::new();
    for binding in &policy.bindings {
        let (from, to) = (binding.from.as_str(), binding.to.as_str());
        if from == to
            || !policy.owners.contains_key(from)
            || !policy.owners.contains_key(to)
            || !slug(&binding.ssh_host)
            || !binding.ssh_config.is_absolute()
            || !binding.state_dir.is_absolute()
            || !state_dirs.insert(&binding.state_dir)
            || bindings.insert((from, to), binding).is_some()
        {
            return Err("invalid, shared, unapproved, or duplicate SSH binding".into());
        }
    }
    bindings.retain(|key, _| edges.contains(key));
    let qualified = |slug: &str| format!("{}/{slug}", policy.team);
    let edge = |peer: &str, target: &str| Edge {
        peer: qualified(peer),
        relation: "ask".into(),
        bounds,
        recipient: format!("bridge-{target}"),
    };
    let mut files = BTreeMap::new();
    for (&name, self_user) in &users {
        let outgoing: Vec<_> = bindings
            .keys()
            .filter(|(from, to)| *from == name && self_user.active && users[to].active)
            .map(|(_, to)| edge(to, to))
            .collect();
        let incoming: Vec<_> = bindings
            .keys()
            .filter(|(from, to)| *to == name && self_user.active && users[from].active)
            .map(|(from, _)| edge(from, name))
            .collect();
        let members = users
            .iter()
            .filter(|(peer, _)| {
                matches!(policy.visibility, Visibility::Team)
                    || **peer == name
                    || bindings.contains_key(&(name, **peer))
                    || bindings.contains_key(&(**peer, name))
            })
            .map(|(&peer, user)| Member {
                id: qualified(peer),
                display_name: user.display_name.clone(),
                description: user.extension.description.clone(),
                active: user.active,
            })
            .collect();
        let view = View {
            schema: SCHEMA,
            team: policy.team.clone(),
            revision: policy.revision,
            self_id: qualified(name),
            active: self_user.active,
            members,
            outgoing,
            incoming,
        };
        add(&mut files, Path::new(name).join("view.json"), &view)?;
    }
    for ((from, to), binding) in bindings {
        let sender = policy
            .owners
            .get(from)
            .ok_or("missing sender owner binding")?;
        let receiver = policy
            .owners
            .get(to)
            .ok_or("missing receiver owner binding")?;
        if !users[from].active || !users[to].active {
            continue;
        }
        let route = Receiver {
            team: policy.team.clone(),
            from: from.into(),
            to: to.into(),
            view: receiver.view.clone(),
            activity: receiver.activity.clone(),
        };
        let send = json!({"shellboy":sender.shellboy,"data_dir":sender.data_dir,"recipient":format!("bridge-{to}"),
            "transport":[json!("/usr/bin/ssh"), json!("-F"), json!(binding.ssh_config), json!("-oBatchMode=yes"),
                json!("-oStrictHostKeyChecking=yes"), json!("-oIdentitiesOnly=yes"), json!("-oClearAllForwardings=yes"), json!("-T"), json!("--"), json!(binding.ssh_host)],
            "request_bytes":request_bytes,"answer_bytes":answer_bytes});
        let receive: Value = json!({"shellboy":receiver.shellboy,"data_dir":receiver.data_dir,
            "thread":receiver.thread,"route":qualified(from),"state_dir":binding.state_dir,
            "request_bytes":request_bytes,"answer_bytes":answer_bytes,"directory":route});
        add(
            &mut files,
            Path::new(from).join("relay").join(format!("{to}.json")),
            &send,
        )?;
        add(
            &mut files,
            Path::new(to).join("receiver").join(format!("{from}.json")),
            &receive,
        )?;
    }
    let mut identities = BTreeSet::new();
    let mut sockets = BTreeSet::new();
    let mut mode = None;
    let mut studio = Vec::new();
    for (member, entry) in &policy.studio {
        let kind = matches!(entry.identity, Identity::Oidc { .. });
        if !policy.owners.contains_key(member)
            || !entry.identity.valid()
            || !entry.socket.is_absolute()
            || entry
                .socket
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            || !identities.insert(&entry.identity)
            || !sockets.insert(&entry.socket)
            || mode.replace(kind).is_some_and(|previous| previous != kind)
        {
            return Err("invalid, duplicate or mixed Studio assignment".into());
        }
        if users.get(member.as_str()).is_some_and(|user| user.active) {
            studio.push(json!({"identity":entry.identity,"backend":{"socket":entry.socket,"uid":entry.uid}}));
        }
    }
    add(&mut files, "owners.json".into(), &studio)?;
    if files[Path::new("owners.json")].len() > 256 * 1024 {
        return Err("Studio identity map exceeds 256 KiB".into());
    }
    Ok(files)
}

fn exact_thread(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}

fn add(
    files: &mut BTreeMap<PathBuf, Vec<u8>>,
    path: PathBuf,
    value: &impl serde::Serialize,
) -> Result<()> {
    let mut body =
        serde_json::to_vec_pretty(value).map_err(|_| "cannot encode directory artifact")?;
    body.push(b'\n');
    if body.len() > FILE_LIMIT {
        return Err("rendered directory view exceeds 1 MiB");
    }
    files.insert(path, body);
    Ok(())
}

pub(super) fn read_policy(policy: &Path) -> Result<Policy> {
    let bytes = directory::read(policy)?;
    parse_policy(std::str::from_utf8(&bytes).map_err(|_| "policy is not UTF-8")?)
}

pub(super) fn parse_policy(text: &str) -> Result<Policy> {
    toml::from_str(text).map_err(|_| "invalid team TOML")
}

pub fn render(members: &Path, policy: &Path, output: &Path) -> Result<()> {
    let source =
        serde_json::from_slice(&directory::read(members)?).map_err(|_| "invalid members JSON")?;
    let files = desired(&source, &read_policy(policy)?, &BTreeSet::new(), None)?;
    let root = fs::DirBuilder::new();
    #[cfg(unix)]
    let root = {
        use std::os::unix::fs::DirBuilderExt;
        let mut root = root;
        root.mode(0o700);
        root
    };
    root.create(output)
        .map_err(|_| "render needs a new staging directory")?;
    for (name, body) in files {
        let path = output.join(name);
        fs::create_dir_all(path.parent().ok_or("invalid artifact parent")?)
            .map_err(|_| "cannot create artifact directory")?;
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .map_err(|_| "cannot create directory artifact")?;
        file.write_all(&body)
            .map_err(|_| "cannot write directory artifact")?;
    }
    Ok(())
}
