use super::directory_wire::ExecEndpoint;
use super::{INPUT_LIMIT, directory_wire::Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub fn slug(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !matches!(s, "con" | "prn" | "aux" | "nul")
        && !(s.len() == 4
            && (s.starts_with("com") || s.starts_with("lpt"))
            && s.as_bytes()[3].is_ascii_digit())
}

#[derive(Deserialize, Serialize)]
struct Source {
    schema: u32,
    users: Vec<User>,
    groups: Vec<Group>,
}
#[derive(Deserialize, Serialize)]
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
#[derive(Default, Deserialize, Serialize)]
struct Extension {
    #[serde(default)]
    description: String,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    id: String,
    display_name: Option<String>,
    external_id: Option<String>,
    members: Vec<GroupMember>,
}
#[derive(Deserialize, Serialize)]
struct GroupMember {
    value: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    schema: u32,
    team: String,
    #[serde(default)]
    tuples: Vec<Tuple>,
    relations: Registry,
    #[serde(default)]
    studio_owners: Vec<Assignment>,
    #[serde(default)]
    bindings: Vec<Binding>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    ask: Relation,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Relation {
    transport: Transport,
    request_bytes: usize,
    answer_bytes: usize,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Transport {
    RestrictedSsh,
}
#[derive(Deserialize, Serialize)]
#[serde(tag = "transport", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum Binding {
    Exec {
        from: String,
        to: String,
        runtime: PathBuf,
        sender: ExecEndpoint,
        receiver: ExecEndpoint,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Tuple {
    from: String,
    to: String,
    relation: String,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Backend {
    pub socket: PathBuf,
    pub uid: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Assignment {
    pub member: String,
    pub principal: Option<String>,
    pub issuer: Option<String>,
    pub subject: Option<String>,
    pub backend: Backend,
}

#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(untagged)]
pub(super) enum Identity {
    Principal(Principal),
    Oidc(Oidc),
}
#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub(super) struct Principal {
    pub identity: String,
}
#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub(super) struct Oidc {
    pub issuer: String,
    pub subject: String,
}

impl Assignment {
    pub fn identity(&self) -> Option<Identity> {
        match (&self.principal, &self.issuer, &self.subject) {
            (Some(identity), None, None) if !identity.is_empty() && clean_text(identity, 256) => {
                Some(Identity::Principal(Principal {
                    identity: identity.clone(),
                }))
            }
            (None, Some(issuer), Some(subject))
                if clean_text(issuer, 1024)
                    && !subject.is_empty()
                    && clean_text(subject, 256)
                    && url::Url::parse(issuer).is_ok_and(|url| {
                        url.scheme() == "https"
                            && url.host().is_some()
                            && url.username().is_empty()
                            && url.password().is_none()
                            && url.query().is_none()
                            && url.fragment().is_none()
                    }) =>
            {
                Some(Identity::Oidc(Oidc {
                    issuer: issuer.clone(),
                    subject: subject.clone(),
                }))
            }
            _ => None,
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

type Users<'a> = BTreeMap<&'a str, &'a User>;
type Groups<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

impl Source {
    fn validate(&self) -> Result<(Users<'_>, Groups<'_>)> {
        if self.schema != 1 || self.users.len() > 256 || self.groups.len() > 256 {
            return Err("invalid_directory_input");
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
                return Err("invalid_directory_input");
            }
            if ids
                .insert(user.id.as_str(), user.user_name.as_str())
                .is_some()
                || users.insert(user.user_name.as_str(), user).is_some()
            {
                return Err("invalid_directory_input");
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
                return Err("invalid_directory_input");
            }
            let members = group
                .members
                .iter()
                .map(|member| {
                    ids.get(member.value.as_str())
                        .copied()
                        .ok_or("invalid_directory_input")
                })
                .collect::<std::result::Result<BTreeSet<_>, _>>()?;
            if groups.insert(group.id.as_str(), members).is_some()
                || group
                    .display_name
                    .as_ref()
                    .is_some_and(|name| !group_names.insert(name.to_ascii_lowercase()))
            {
                return Err("invalid_directory_input");
            }
        }
        Ok((users, groups))
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct Directory {
    pub team: String,
    pub members: BTreeMap<String, Member>,
    pub groups: BTreeMap<String, BTreeSet<String>>,
    pub edges: BTreeSet<(String, String)>,
    pub request_bytes: usize,
    pub answer_bytes: usize,
    pub studio_owners: Vec<Assignment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<Binding>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Member {
    pub display_name: String,
    pub description: String,
    pub active: bool,
}

// Use the validated field set, not unrecognized source JSON or policy formatting.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn audit_source(source: &serde_json::Value) -> Result<serde_json::Value> {
    let source: Source =
        serde_json::from_value(source.clone()).map_err(|_| "invalid_directory_input")?;
    serde_json::to_value(source).map_err(|_| "invalid_directory_input")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn audit_policy(policy: &str) -> Result<serde_json::Value> {
    let policy: Policy = toml::from_str(policy).map_err(|_| "invalid_directory_input")?;
    serde_json::to_value(policy).map_err(|_| "invalid_directory_input")
}

fn exec_path(path: &std::path::Path) -> bool {
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|s| s != "/" && clean_text(s, 4096))
        && !path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
}

fn exec_endpoint(endpoint: &ExecEndpoint) -> bool {
    endpoint.container.len() == 64
        && endpoint
            .container
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && exec_path(&endpoint.binary)
        && exec_path(&endpoint.config)
}

pub(super) fn validate(members: &str, policy: &str) -> Result<Directory> {
    if members.len() > INPUT_LIMIT || policy.len() > INPUT_LIMIT {
        return Err("invalid_directory_input");
    }
    let source: Source = serde_json::from_str(members).map_err(|_| "invalid_directory_input")?;
    let policy: Policy = toml::from_str(policy).map_err(|_| "invalid_directory_input")?;
    let Relation {
        transport: Transport::RestrictedSsh,
        request_bytes,
        answer_bytes,
    } = policy.relations.ask;
    if policy.schema != 1
        || !slug(&policy.team)
        || policy.tuples.len() > 4096
        || !(1..=8192).contains(&request_bytes)
        || !(1..=8192).contains(&answer_bytes)
    {
        return Err("invalid_directory_input");
    }
    let (users, groups) = source.validate()?;
    if users
        .keys()
        .any(|name| name.len() + policy.team.len() + 1 > 64)
    {
        return Err("invalid_directory_input");
    }
    let mut edges = BTreeSet::new();
    for tuple in &policy.tuples {
        if tuple.relation != "ask" {
            return Err("invalid_directory_input");
        }
        let from = expand(&tuple.from, &users, &groups).map_err(|_| "invalid_directory_input")?;
        let to = expand(&tuple.to, &users, &groups).map_err(|_| "invalid_directory_input")?;
        for a in from {
            for &b in &to {
                if a != b && edges.insert((a.into(), b.into())) && edges.len() > 4096 {
                    return Err("invalid_directory_input");
                }
            }
        }
    }
    let mut bound = BTreeSet::new();
    if policy.bindings.len() > 256
        || policy.bindings.iter().any(|binding| {
            let Binding::Exec {
                from,
                to,
                runtime,
                sender,
                receiver,
            } = binding;
            !slug(from)
                || !slug(to)
                || from == to
                || !bound.insert((from, to))
                || !exec_path(runtime)
                || sender.container == receiver.container
                || !exec_endpoint(sender)
                || !exec_endpoint(receiver)
        })
    {
        return Err("invalid_directory_input");
    }
    let mut identities = BTreeSet::new();
    let mut member_backends = BTreeMap::new();
    let mut socket_owners = BTreeMap::new();
    if policy.studio_owners.len() > 256 {
        return Err("invalid_directory_input");
    }
    for assignment in &policy.studio_owners {
        let backend = &assignment.backend;
        let member = assignment.member.as_str();
        if !slug(member)
            || !backend.socket.is_absolute()
            || backend.socket.components().collect::<PathBuf>().as_os_str()
                != backend.socket.as_os_str()
            || backend
                .socket
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            || !backend
                .socket
                .to_str()
                .is_some_and(|s| s != "/" && clean_text(s, 103))
            || !identities.insert(assignment.identity().ok_or("invalid_directory_input")?)
            || member_backends
                .insert(member, (&backend.socket, backend.uid))
                .is_some_and(|old| old != (&backend.socket, backend.uid))
            || socket_owners
                .insert(&backend.socket, member)
                .is_some_and(|old| old != member)
        {
            return Err("invalid_directory_input");
        }
    }
    Ok(Directory {
        team: policy.team,
        studio_owners: policy.studio_owners,
        bindings: policy.bindings,
        request_bytes,
        answer_bytes,
        edges,
        groups: groups
            .into_iter()
            .map(|(name, members)| {
                (
                    name.into(),
                    members.into_iter().map(str::to_owned).collect(),
                )
            })
            .collect(),
        members: users
            .into_iter()
            .map(|(name, user)| {
                (
                    name.into(),
                    Member {
                        display_name: user.display_name.clone(),
                        description: user.extension.description.clone(),
                        active: user.active,
                    },
                )
            })
            .collect(),
    })
}
