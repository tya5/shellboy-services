use super::{Core, Entry, Event, Owner, ReplyEdge, Request, Result, Store, read_file, work};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Method, Response, StatusCode, body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    convert::Infallible,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::TcpListener,
    sync::{Mutex, Semaphore, mpsc, oneshot},
    time::Instant,
};
use url::Url;

const ISSUER: &str = "https://api.botframework.com";
const JWKS: &str = "https://login.botframework.com/v1/.well-known/keys";
const RESPONSE_BUDGET: Duration = Duration::from_secs(14);
const MAX_ACTIVITY: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    core: PathBuf,
    core_config: PathBuf,
    data_dir: PathBuf,
    state_dir: PathBuf,
    secret_file: PathBuf,
    listen: SocketAddr,
    app_id: String,
    tenant: String,
    #[serde(default = "super::state::default_replay_window_hours")]
    replay_window_hours: u64,
    service_url: Url,
    channels: BTreeMap<String, String>,
}

fn checkpoint_stem(cfg: &Config) -> Result<String> {
    let binding = Sha256::digest(
        serde_json::to_vec(&(&cfg.tenant, &cfg.app_id, cfg.service_url.as_str()))
            .map_err(|_| "Cannot encode Teams binding")?,
    );
    Ok(format!("teams-{binding:x}"))
}

pub(super) fn checkpoint(config: &Path) -> Result<(PathBuf, String)> {
    let cfg: Config =
        serde_json::from_str(&read_file(config, 65536)?).map_err(|_| "Invalid Teams config")?;
    let stem = checkpoint_stem(&cfg)?;
    Ok((cfg.state_dir, stem))
}

pub(super) async fn run(path: &Path) -> Result<()> {
    let cfg: Config =
        serde_json::from_str(&read_file(path, 65536)?).map_err(|_| "Invalid Teams config")?;
    if [
        &cfg.core,
        &cfg.core_config,
        &cfg.data_dir,
        &cfg.state_dir,
        &cfg.secret_file,
    ]
    .iter()
    .any(|p| !p.is_absolute())
        || cfg.replay_window_hours == 0
        || !guid(&cfg.app_id)
        || !guid(&cfg.tenant)
        || !connector_url(&cfg.service_url)
        || cfg.channels.is_empty()
        || cfg.channels.len() > 64
        || cfg
            .channels
            .iter()
            .any(|(id, thread)| !opaque_id(id) || thread.is_empty() || thread.len() > 256)
    {
        return Err(
            "Configure absolute paths, one Teams app and tenant, a Microsoft Connector URL and 1 to 64 routes",
        );
    }
    let secret = read_file(&cfg.secret_file, 4096)?.trim().to_owned();
    if secret.is_empty() {
        return Err("Teams app secret file is empty");
    }
    let teams = Arc::new(Teams::new(&cfg, secret)?);
    let store = Store::open_named(&cfg.state_dir, &checkpoint_stem(&cfg)?)?;
    let listener = TcpListener::bind(cfg.listen)
        .await
        .map_err(|_| "Cannot bind Teams backend")?;
    let owner = Core::new(&cfg.core, &cfg.core_config, &cfg.data_dir);
    bridge(listener, teams, &cfg.channels, &owner, store).await
}

fn guid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
fn opaque_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && !matches!(value, "." | "..")
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | '%'))
}
fn connector_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| {
            host == "smba.trafficmanager.net" || host.ends_with(".botframework.com")
        })
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

#[derive(Deserialize)]
struct Jwk {
    kid: String,
    kty: String,
    #[serde(rename = "use")]
    usage: String,
    n: String,
    e: String,
    #[serde(default)]
    endorsements: Vec<String>,
}
#[derive(Deserialize)]
struct KeySet {
    keys: Vec<Jwk>,
}
#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
}
#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    exp: u64,
    nbf: u64,
    #[serde(rename = "serviceurl")]
    service_url: String,
}

struct Teams {
    http: reqwest::Client,
    app_id: String,
    tenant: String,
    replay_window_hours: u64,
    secret: String,
    service_url: Url,
    issuer: String,
    keys_url: Url,
    token_url: Url,
    keys: Mutex<Option<(Instant, KeySet)>>,
}
impl Teams {
    fn new(cfg: &Config, secret: String) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()
                .map_err(|_| "Cannot build Teams HTTP client")?,
            app_id: cfg.app_id.clone(),
            tenant: cfg.tenant.clone(),
            replay_window_hours: cfg.replay_window_hours,
            secret,
            service_url: cfg.service_url.clone(),
            issuer: ISSUER.into(),
            keys_url: Url::parse(JWKS).expect("fixed Microsoft JWKS URL"),
            token_url: Url::parse(&format!(
                "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
                cfg.tenant
            ))
            .map_err(|_| "Invalid Teams tenant")?,
            keys: Mutex::new(None),
        })
    }

    async fn authorize(&self, token: &str) -> std::result::Result<Claims, StatusCode> {
        let invalid = StatusCode::UNAUTHORIZED;
        if token.len() > 16 * 1024 {
            return Err(invalid);
        }
        let (signed, sig) = token.rsplit_once('.').ok_or(invalid)?;
        let (header, claims) = signed.split_once('.').ok_or(invalid)?;
        let decode = |s| URL_SAFE_NO_PAD.decode(s).map_err(|_| invalid);
        let header: Header = serde_json::from_slice(&decode(header)?).map_err(|_| invalid)?;
        if header.alg != "RS256" || header.kid.is_empty() {
            return Err(invalid);
        }
        let signature = decode(sig)?;
        let claims: Claims = serde_json::from_slice(&decode(claims)?).map_err(|_| invalid)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .as_secs();
        if claims.iss != self.issuer
            || claims.aud != self.app_id
            || claims.nbf > now
            || claims.exp <= now
            || Url::parse(&claims.service_url).ok().as_ref() != Some(&self.service_url)
        {
            return Err(invalid);
        }
        let mut keys = self.keys.lock().await;
        if keys
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(300))
        {
            let refreshed = self
                .http
                .get(self.keys_url.clone())
                .send()
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            let data = response_json(refreshed, 2 * 1024 * 1024)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            let data: KeySet =
                serde_json::from_value(data).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            *keys = Some((Instant::now(), data));
        }
        let set = &keys.as_ref().expect("keys fetched").1;
        let key = set
            .keys
            .iter()
            .find(|key| {
                key.kid == header.kid
                    && key.kty == "RSA"
                    && key.usage == "sig"
                    && key.endorsements.iter().any(|x| x == "msteams")
            })
            .ok_or(invalid)?;
        ring::signature::RsaPublicKeyComponents {
            n: decode(&key.n)?,
            e: decode(&key.e)?,
        }
        .verify(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            signed.as_bytes(),
            &signature,
        )
        .map_err(|_| invalid)?;
        Ok(claims)
    }
}

async fn response_json(mut response: reqwest::Response, max: usize) -> Result<Value> {
    if !response.status().is_success() {
        return Err("Microsoft endpoint returned an error");
    }
    let mut data = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Cannot read Microsoft response")?
    {
        if data.len() + chunk.len() > max {
            return Err("Microsoft response exceeds limit");
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(|_| "Invalid Microsoft response")
}

impl ReplyEdge for Teams {
    type Prepared = reqwest::Request;

    async fn prepare_reply(&self, entry: &Entry, text: &str) -> Result<Self::Prepared> {
        if !opaque_id(&entry.channel) || !opaque_id(&entry.parent) {
            return Err("Invalid saved Teams reply address");
        }
        let response = self
            .http
            .post(self.token_url.clone())
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", &self.app_id),
                ("client_secret", &self.secret),
                ("scope", "https://api.botframework.com/.default"),
            ])
            .send()
            .await
            .map_err(|_| "Cannot request Teams Connector token")?;
        let token = response_json(response, 65536).await?;
        let token = super::field(&token, "access_token")?;
        let mut url = self.service_url.clone();
        url.path_segments_mut()
            .map_err(|_| "Invalid Teams Connector URL")?
            .pop_if_empty()
            .extend([
                "v3",
                "conversations",
                &entry.channel,
                "replyChains",
                &entry.parent,
            ]);
        self.http
            .post(url)
            .bearer_auth(token)
            .json(&json!({"type":"message","text":text,"textFormat":"plain"}))
            .build()
            .map_err(|_| "Cannot prepare Teams Connector reply")
    }

    async fn post_reply(&self, request: Self::Prepared) -> Result<()> {
        let response = self
            .http
            .execute(request)
            .await
            .map_err(|_| "Teams Connector post outcome needs reconciliation")?;
        if !response.status().is_success() {
            return Err("Teams Connector refused reply; reconcile saved post");
        }
        Ok(())
    }
}

fn response(status: StatusCode) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()))
        .expect("fixed response")
}
async fn activity(
    request: hyper::Request<Incoming>,
    teams: &Teams,
    routes: &BTreeMap<String, String>,
    queue: &mpsc::Sender<Event>,
    deadline: Instant,
) -> StatusCode {
    if request.method() == Method::GET && request.uri().path() == "/healthz" {
        return StatusCode::OK;
    }
    if request.method() != Method::POST || request.uri().path() != "/api/messages" {
        return StatusCode::NOT_FOUND;
    }
    let Some(token) = request
        .headers()
        .get(hyper::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return StatusCode::UNAUTHORIZED;
    };
    let claims = match teams.authorize(token).await {
        Ok(claims) => claims,
        Err(status) => return status,
    };
    let bytes = match Limited::new(request.into_body(), MAX_ACTIVITY)
        .collect()
        .await
    {
        Ok(bytes) => bytes.to_bytes(),
        Err(_) => return StatusCode::BAD_REQUEST,
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return StatusCode::BAD_REQUEST;
    };
    if value["channelId"] != "msteams"
        || value["channelData"]["tenant"]["id"] != teams.tenant
        || value["serviceUrl"] != claims.service_url
    {
        return StatusCode::UNAUTHORIZED;
    }
    let request = match normalize(teams, routes, &value) {
        Ok(Some(request)) => request,
        Ok(None) => return StatusCode::OK,
        Err(cause) => {
            eprintln!("shellboy-chat: {cause}; Teams activity not acknowledged");
            return StatusCode::BAD_REQUEST;
        }
    };
    let (ack, done) = oneshot::channel();
    if queue
        .try_send(Event {
            request,
            ack,
            deadline: Some(deadline),
        })
        .is_err()
    {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    match done.await {
        Ok(()) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn listen(
    listener: TcpListener,
    teams: Arc<Teams>,
    routes: Arc<BTreeMap<String, String>>,
    queue: mpsc::Sender<Event>,
) -> Result<()> {
    let limit = Arc::new(Semaphore::new(32));
    loop {
        let permit = limit
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "Teams listener closed")?;
        let (conn, _) = listener
            .accept()
            .await
            .map_err(|_| "Cannot accept Teams connection")?;
        let (teams, routes, queue) = (teams.clone(), routes.clone(), queue.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |req| {
                let (teams, routes, queue) = (teams.clone(), routes.clone(), queue.clone());
                async move {
                    let deadline = Instant::now() + RESPONSE_BUDGET;
                    let status = tokio::time::timeout_at(
                        deadline,
                        activity(req, &teams, &routes, &queue, deadline),
                    )
                    .await
                    .unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
                    Ok::<_, Infallible>(response(status))
                }
            });
            let connection = hyper::server::conn::http1::Builder::new()
                .keep_alive(false)
                .serve_connection(TokioIo::new(conn), service);
            let _ =
                tokio::time::timeout(RESPONSE_BUDGET + Duration::from_secs(1), connection).await;
        });
    }
}

async fn bridge(
    listener: TcpListener,
    teams: Arc<Teams>,
    routes: &BTreeMap<String, String>,
    owner: &impl Owner,
    store: Store,
) -> Result<()> {
    let (send, queue) = mpsc::channel(16);
    tokio::try_join!(
        listen(listener, teams.clone(), Arc::new(routes.clone()), send),
        work(queue, owner, &*teams, store, teams.replay_window_hours)
    )
    .map(|_: ((), ())| ())
}

fn normalize(
    teams: &Teams,
    routes: &BTreeMap<String, String>,
    activity: &Value,
) -> Result<Option<Request>> {
    if activity["type"] != "message"
        || activity["textFormat"] == "xml"
        || activity["conversation"]["conversationType"] != "channel"
    {
        return Ok(None);
    }
    let recipient = super::field(&activity["recipient"], "id")?;
    if recipient != format!("28:{}", teams.app_id) {
        return Ok(None);
    }
    if !activity["entities"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|entity| entity["type"] == "mention" && entity["mentioned"]["id"] == recipient)
    }) {
        return Ok(None);
    }
    let channel = super::field(&activity["channelData"]["channel"], "id")?;
    let id = super::field(activity, "id")?;
    let parent = super::field(&activity["channelData"]["replyChain"], "id")?;
    let text = super::field(activity, "text")?;
    if !opaque_id(channel) || !opaque_id(id) || !opaque_id(parent) || text.len() > 65536 {
        return Err("Invalid Teams mention");
    }
    let created = chrono::DateTime::parse_from_rfc3339(super::field(activity, "timestamp")?)
        .ok()
        .and_then(|time| u64::try_from(time.timestamp()).ok())
        .ok_or("Invalid Teams activity timestamp")?;
    let key = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(&teams.tenant, channel, id))
                .map_err(|_| "Cannot encode chat activity key")?
        )
    );
    Ok(Some(Request {
        platform: "teams",
        key,
        created,
        channel: channel.into(),
        parent: parent.into(),
        text: text.into(),
        current_route: routes.get(channel).cloned(),
    }))
}

#[cfg(test)]
#[path = "teams_tests.rs"]
mod tests;
