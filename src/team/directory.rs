use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub type Result<T> = std::result::Result<T, &'static str>;
pub const SCHEMA: u32 = 1;
pub const FILE_LIMIT: usize = 1024 * 1024;

pub fn read(path: &Path) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    File::open(path)
        .and_then(|file| file.take(FILE_LIMIT as u64 + 1).read_to_end(&mut out))
        .map_err(|_| "cannot read directory file")?;
    if out.len() > FILE_LIMIT {
        return Err("directory file exceeds 1 MiB");
    }
    Ok(out)
}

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
#[serde(deny_unknown_fields)]
pub struct Member {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub active: bool,
}

#[derive(Deserialize, Serialize, Copy, Clone)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub request_bytes: usize,
    pub answer_bytes: usize,
}
impl Bounds {
    pub fn valid(self) -> bool {
        (1..=8192).contains(&self.request_bytes) && (1..=8192).contains(&self.answer_bytes)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub peer: String,
    pub relation: String,
    pub bounds: Bounds,
    pub recipient: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    pub schema: u32,
    pub team: String,
    pub revision: u64,
    pub self_id: String,
    pub active: bool,
    pub members: Vec<Member>,
    pub outgoing: Vec<Edge>,
    pub incoming: Vec<Edge>,
}

impl View {
    pub fn load(path: &Path) -> Result<Self> {
        let view: Self =
            serde_json::from_slice(&read(path)?).map_err(|_| "invalid directory view")?;
        if view.schema != SCHEMA || !slug(&view.team) || view.revision == 0 {
            return Err("unsupported directory view");
        }
        Ok(view)
    }
    pub fn peer(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.id == id)
    }
    pub fn reach<'a>(
        &'a self,
        edges: &'a [Edge],
        relation: &'a str,
    ) -> impl Iterator<Item = &'a Edge> {
        edges.iter().filter(move |edge| {
            self.active
                && edge.relation == relation
                && self.peer(&edge.peer).is_some_and(|peer| peer.active)
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receiver {
    pub team: String,
    pub from: String,
    pub to: String,
    pub view: PathBuf,
    pub activity: PathBuf,
}

impl Receiver {
    pub fn authorize(&self) -> Result<Bounds> {
        let view = View::load(&self.view)?;
        if !self.view.is_absolute()
            || !self.activity.is_absolute()
            || !slug(&self.team)
            || !slug(&self.from)
            || !slug(&self.to)
            || view.team != self.team
            || view.self_id != format!("{}/{}", self.team, self.to)
        {
            return Err("invalid receiver directory binding");
        }
        let sender = format!("{}/{}", self.team, self.from);
        if !view.active || view.peer(&sender).is_some_and(|peer| !peer.active) {
            return Err("rejected-inactive");
        }
        if view.peer(&sender).is_none() {
            return Err("rejected-no-edge");
        }
        let mut matching = view
            .incoming
            .iter()
            .filter(|edge| edge.peer == sender && edge.relation == "ask");
        let edge = matching.next().ok_or("rejected-no-edge")?;
        if matching.next().is_some() || !edge.bounds.valid() {
            return Err("invalid receiver directory edge");
        }
        Ok(edge.bounds)
    }
}
