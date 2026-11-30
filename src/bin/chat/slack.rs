use super::{Config, Event, Request, Result};
use futures_util::{SinkExt, StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use url::Url;

pub struct Slack {
    http: reqwest::Client,
    app: String,
    bot: String,
    base: Url,
}
pub struct Mention<'a> {
    pub channel: &'a str,
    pub ts: &'a str,
    pub parent: &'a str,
    pub text: &'a str,
}

pub fn id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn timestamp(value: &str) -> bool {
    value.len() <= 32
        && value.split_once('.').is_some_and(|(a, b)| {
            [a, b]
                .into_iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
}
pub fn mention<'a>(payload: &'a Value, team: &str) -> Option<Mention<'a>> {
    if payload["type"] != "event_callback" || payload["team_id"] != team {
        return None;
    }
    let event = &payload["event"];
    if event["type"] != "app_mention"
        || !event["bot_id"].is_null()
        || !event["subtype"].is_null()
        || !event["user"].as_str().is_some_and(id)
    {
        return None;
    }
    let channel = event["channel"].as_str().filter(|s| id(s))?;
    let ts = event["ts"].as_str().filter(|s| timestamp(s))?;
    let parent = match event.get("thread_ts") {
        Some(v) => v.as_str().filter(|s| timestamp(s))?,
        None => ts,
    };
    let text = event["text"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 65536)?;
    Some(Mention {
        channel,
        ts,
        parent,
        text,
    })
}

impl Slack {
    pub fn new(app: String, bot: String) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(12))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "Cannot initialize Slack HTTP client")?,
            app,
            bot,
            base: Url::parse("https://slack.com/api/").expect("fixed Slack origin"),
        })
    }
    #[cfg(test)]
    pub(super) fn with_fake_origin(mut self, base: Url) -> Self {
        self.base = base;
        self
    }

    async fn call(&self, method: &str, token: &str, body: Option<Value>) -> Result<Value> {
        let mut request = self
            .http
            .post(self.base.join(method).expect("fixed Slack API method"))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request.send().await.map_err(|_| "Slack API unavailable")?;
        if !response.status().is_success() {
            return Err("Slack API HTTP failure; reconcile any outstanding post before retrying");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Cannot read Slack API response")?
        {
            if bytes.len() + chunk.len() > 65536 {
                return Err("Slack response exceeds limit");
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid Slack response")?;
        if value["ok"] != true {
            return Err("Slack rejected API request; verify token, scopes and installation");
        }
        Ok(value)
    }

    pub async fn post(&self, channel: &str, parent: &str, text: &str) -> Result<()> {
        self.call("chat.postMessage", &self.bot, Some(json!({"channel":channel,"thread_ts":parent,"text":text,"mrkdwn":false,"unfurl_links":false,"unfurl_media":false}))).await?;
        Ok(())
    }

    pub async fn listen(&self, cfg: &Config, send: mpsc::Sender<Event>) -> Result<()> {
        loop {
            if let Err(error) = self.session(cfg, &send).await {
                eprintln!("shellboy-chat: {error}; reconnecting Socket Mode");
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    async fn session(&self, cfg: &Config, send: &mpsc::Sender<Event>) -> Result<()> {
        let open = self.call("apps.connections.open", &self.app, None).await?;
        let url =
            Url::parse(super::field(&open, "url")?).map_err(|_| "Invalid Slack socket URL")?;
        let production = url.scheme() == "wss"
            && url
                .host_str()
                .is_some_and(|host| host.ends_with(".slack.com"));
        let fixture = cfg!(test) && url.scheme() == "ws" && url.host_str() == Some("127.0.0.1");
        if (!production && !fixture) || !url.username().is_empty() || url.password().is_some() {
            return Err("Unexpected Slack socket origin");
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(256 * 1024))
            .max_frame_size(Some(256 * 1024));
        let (mut ws, _) = tokio::time::timeout(
            Duration::from_secs(12),
            connect_async_with_config(url.as_str(), Some(config), false),
        )
        .await
        .map_err(|_| "Slack socket connect deadline")?
        .map_err(|_| "Cannot open Slack socket")?;
        let mut acknowledgements = FuturesUnordered::new();
        loop {
            tokio::select! {
                frame = ws.next() => match frame {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(envelope) = serde_json::from_str::<Value>(&text) else { continue; };
                        if envelope["type"] == "disconnect" { return Ok(()); }
                        if envelope["type"] != "events_api" || acknowledgements.len() >= 17 { continue; }
                        let Some(id) = envelope["envelope_id"].as_str().filter(|id| !id.is_empty() && id.len()<=128).map(str::to_owned) else { continue; };
                        match normalize(cfg, &envelope["payload"]) {
                            Ok(Some(request)) => {
                                let (ack, done) = oneshot::channel();
                                if send.try_send(Event { request, ack, deadline: None }).is_ok() {
                                    acknowledgements.push(async move { done.await.ok().map(|()| id) });
                                }
                            }
                            Ok(None) => acknowledge(&mut ws, &id).await?,
                            Err(cause) => eprintln!("shellboy-chat: {cause}; Slack envelope not acknowledged"),
                        }
                    }
                    Some(Ok(Message::Ping(_))) => ws.flush().await.map_err(|_| "Cannot pong on Slack socket")?,
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    Some(Err(_)) => return Err("Slack socket interrupted"),
                    _ => {}
                },
                Some(ack) = acknowledgements.next() => {
                    if let Some(id) = ack {
                        acknowledge(&mut ws, &id).await?;
                    }
                }
            }
        }
    }
}

async fn acknowledge(ws: &mut (impl SinkExt<Message> + Unpin), id: &str) -> Result<()> {
    ws.send(Message::Text(json!({"envelope_id":id}).to_string().into()))
        .await
        .map_err(|_| "Cannot acknowledge Slack envelope")
}

pub(super) fn normalize(cfg: &Config, payload: &Value) -> Result<Option<Request>> {
    let Some(mention) = mention(payload, &cfg.team) else {
        return Ok(None);
    };
    let Some(thread) = cfg.channels.get(mention.channel) else {
        return Ok(None);
    };
    let created = mention
        .ts
        .split_once('.')
        .and_then(|(seconds, _)| seconds.parse().ok())
        .ok_or("Invalid Slack timestamp")?;
    let key = format!(
        "{:x}",
        Sha256::digest(format!("{}:{}:{}", cfg.team, mention.channel, mention.ts))
    );
    Ok(Some(Request {
        platform: "slack",
        key,
        created,
        channel: mention.channel.into(),
        parent: mention.parent.into(),
        text: mention.text.into(),
        thread: thread.clone(),
    }))
}

impl super::ReplyEdge for Slack {
    type Prepared = (String, String, Vec<String>);

    async fn prepare_reply(&self, entry: &super::Entry, text: &str) -> Result<Self::Prepared> {
        Ok((entry.channel.clone(), entry.parent.clone(), parts(text)))
    }

    async fn post_reply(&self, (channel, parent, parts): Self::Prepared) -> Result<()> {
        for part in parts {
            self.post(&channel, &parent, &part).await?;
        }
        Ok(())
    }
}

pub fn parts(text: &str) -> Vec<String> {
    if text.chars().count() <= 4000 {
        return vec![text.into()];
    }
    let mut parts = vec!["Shellboy reply follows in multiple messages.".into()];
    let mut start = 0;
    for (index, (byte, _)) in text.char_indices().enumerate() {
        if index != 0 && index % 4000 == 0 {
            parts.push(text[start..byte].to_owned());
            start = byte;
        }
    }
    parts.push(text[start..].to_owned());
    parts
}
