use super::directory_wire::ExecEndpoint;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExecRoute {
    pub runtime: PathBuf,
    pub sender: ExecEndpoint,
    pub receiver: ExecEndpoint,
    pub recipient: String,
}
