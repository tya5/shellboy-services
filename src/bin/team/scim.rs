use super::live::Location;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Method, Request, Response, body::Incoming, service::service_fn};
use serde_json::{Value, json};
use std::{convert::Infallible, net::SocketAddr, path::Path, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};

const USER: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const PATCH: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
const EXTENSION: &str = "urn:shellboy:params:scim:schemas:extension:team:2.0:User";
type Reply = Response<Full<Bytes>>;

struct Error(u16, &'static str, &'static str);
const INVALID: Error = Error(400, "invalidValue", "Invalid or unsupported resource value");
const MISSING: Error = Error(404, "", "Resource not found");
const FAILURE: Error = Error(
    500,
    "",
    "Directory operation failed; check the local publication and state",
);
const PATH: Error = Error(400, "invalidPath", "Unsupported PATCH path");
const DUPLICATE: Error = Error(409, "uniqueness", "A resource already uses this name");

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    User,
    Group,
}
impl Kind {
    fn key(self) -> &'static str {
        if self == Self::User {
            "users"
        } else {
            "groups"
        }
    }
    fn schema(self) -> &'static str {
        if self == Self::User { USER } else { GROUP }
    }
    fn path(self) -> &'static str {
        if self == Self::User {
            "/scim/v2/Users"
        } else {
            "/scim/v2/Groups"
        }
    }
}

fn reply(status: u16, value: Value) -> Reply {
    let mut builder = Response::builder().status(status);
    if status != 204 {
        builder = builder.header("content-type", "application/scim+json");
    }
    if status == 401 {
        builder = builder.header("www-authenticate", "Bearer");
    }
    builder
        .body(Full::new(if status == 204 {
            Bytes::new()
        } else {
            Bytes::from(value.to_string())
        }))
        .expect("valid SCIM response")
}

fn error(Error(status, kind, detail): Error) -> Reply {
    let mut value = json!({"schemas":["urn:ietf:params:scim:api:messages:2.0:Error"],"status":status.to_string(),"detail":detail});
    if !kind.is_empty() {
        value["scimType"] = json!(kind);
    }
    reply(status, value)
}

fn resource(kind: Kind, saved: &Value) -> Value {
    let mut record = saved.clone();
    record["schemas"] = if kind == Kind::User && saved.get(EXTENSION).is_some() {
        json!([USER, EXTENSION])
    } else {
        json!([kind.schema()])
    };
    record["meta"] = json!({"resourceType": if kind == Kind::User {"User"} else {"Group"}, "location": format!("{}/{}",kind.path(),saved["id"].as_str().unwrap_or_default())});
    record
}

fn resource_location(kind: Kind, record: &Value) -> String {
    format!(
        "{}/{}",
        kind.path(),
        record["id"].as_str().unwrap_or_default()
    )
}

fn apply_field(
    kind: Kind,
    row: &mut Value,
    attr: &str,
    value: &Value,
    add: bool,
) -> Result<(), Error> {
    if kind == Kind::User && attr.eq_ignore_ascii_case("userName") {
        if !row["userName"].is_null() && row["userName"] != *value {
            return Err(Error(400, "mutability", "userName is a stable slug"));
        }
        row["userName"] = value.clone();
    } else if kind == Kind::User && attr.eq_ignore_ascii_case("active") {
        if !value.is_boolean() {
            return Err(INVALID);
        }
        row["active"] = value.clone();
    } else if attr.eq_ignore_ascii_case("displayName") {
        if !value.is_string() {
            return Err(INVALID);
        }
        row["displayName"] = value.clone();
    } else if attr.eq_ignore_ascii_case("externalId") {
        if !value.is_string() {
            return Err(INVALID);
        }
        row["externalId"] = value.clone();
    } else if kind == Kind::Group && attr.eq_ignore_ascii_case("members") {
        let mut list = if add {
            row["members"].as_array().cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        for member in value.as_array().ok_or(INVALID)? {
            let id = member["value"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or(INVALID)?;
            if !list.iter().any(|entry| entry["value"] == id) {
                list.push(json!({"value":id}));
            }
        }
        row["members"] = json!(list);
    } else if kind == Kind::User && attr == EXTENSION {
        let description = value["description"].as_str().ok_or(INVALID)?;
        row[EXTENSION] = json!({"description":description});
    } else {
        return Err(PATH);
    }
    Ok(())
}

fn fields(
    kind: Kind,
    row: &mut Value,
    input: &Value,
    add: bool,
    envelope: bool,
) -> Result<(), Error> {
    for (key, value) in input.as_object().ok_or(INVALID)? {
        if envelope && matches!(key.as_str(), "schemas" | "id" | "meta") {
            continue;
        }
        apply_field(kind, row, key, value, add)?;
    }
    Ok(())
}

fn has_schema(input: &Value, name: &str) -> bool {
    input["schemas"]
        .as_array()
        .is_some_and(|schemas| schemas.iter().any(|s| s == name))
}

fn patch(kind: Kind, row: &mut Value, input: &Value) -> Result<(), Error> {
    if !has_schema(input, PATCH) {
        return Err(INVALID);
    }
    let ops = input["Operations"]
        .as_array()
        .filter(|ops| !ops.is_empty() && ops.len() <= 64)
        .ok_or(INVALID)?;
    for entry in ops {
        let op = entry["op"].as_str().ok_or(INVALID)?.to_ascii_lowercase();
        let path = entry
            .get("path")
            .map(|value| value.as_str().ok_or(PATH))
            .transpose()?;
        match (op.as_str(), path) {
            ("add" | "replace", None) => fields(kind, row, &entry["value"], op == "add", false)?,
            ("add" | "replace", Some(attr)) => {
                apply_field(kind, row, attr, &entry["value"], op == "add")?
            }
            ("remove", Some(attr)) if attr.eq_ignore_ascii_case("externalId") => {
                row.as_object_mut().ok_or(INVALID)?.remove("externalId");
            }
            ("remove", Some(attr))
                if kind == Kind::Group && attr.eq_ignore_ascii_case("members") =>
            {
                row["members"] = json!([]);
            }
            ("remove", Some(attr)) if kind == Kind::Group => {
                let (head, quoted) = attr
                    .strip_suffix(']')
                    .and_then(|path| path.split_once('['))
                    .ok_or(PATH)?;
                let (attr, id) = parse_eq(quoted).map_err(|_| PATH)?;
                if !head.eq_ignore_ascii_case("members") || !attr.eq_ignore_ascii_case("value") {
                    return Err(PATH);
                }
                row["members"]
                    .as_array_mut()
                    .ok_or(INVALID)?
                    .retain(|member| member["value"] != id);
            }
            _ => return Err(PATH),
        }
    }
    Ok(())
}

fn parse_eq(filter: &str) -> Result<(&str, String), Error> {
    let invalid = || {
        Error(
            400,
            "invalidFilter",
            "Only a single supported eq filter is available",
        )
    };
    let mut parts = filter.trim().splitn(3, char::is_whitespace);
    let key = parts.next().ok_or_else(invalid)?;
    if !parts.next().is_some_and(|op| op.eq_ignore_ascii_case("eq")) {
        return Err(invalid());
    }
    let value = serde_json::from_str(parts.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
    Ok((key, value))
}

fn list(kind: Kind, rows: &[Value], query: &str) -> Result<Value, Error> {
    let mut filter = None;
    let mut start = 1usize;
    let mut count = 100usize;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "filter" if filter.is_none() => {
                let (key, value) = parse_eq(&value)?;
                let key = [
                    "id",
                    "externalId",
                    if kind == Kind::User {
                        "userName"
                    } else {
                        "displayName"
                    },
                ]
                .into_iter()
                .find(|attr| key.eq_ignore_ascii_case(attr))
                .ok_or(Error(
                    400,
                    "invalidFilter",
                    "Unsupported filter attribute",
                ))?;
                filter = Some((key, value));
            }
            "startIndex" => start = value.parse::<usize>().map_err(|_| INVALID)?.max(1),
            "count" => count = value.parse::<usize>().map_err(|_| INVALID)?.min(100),
            _ => return Err(INVALID),
        }
    }
    let matching = rows
        .iter()
        .filter(|row| {
            filter.as_ref().is_none_or(|(key, value)| {
                row[*key].as_str().is_some_and(|actual| {
                    if matches!(*key, "userName" | "displayName") {
                        actual.eq_ignore_ascii_case(value)
                    } else {
                        actual == value
                    }
                })
            })
        })
        .collect::<Vec<_>>();
    let resources = matching
        .iter()
        .skip(start - 1)
        .take(count)
        .map(|row| resource(kind, row))
        .collect::<Vec<_>>();
    Ok(
        json!({"schemas":["urn:ietf:params:scim:api:messages:2.0:ListResponse"],"totalResults":matching.len(),"startIndex":start,"itemsPerPage":resources.len(),"Resources":resources}),
    )
}

fn id() -> Result<String, Error> {
    let mut buffer = [0; 16];
    getrandom::fill(&mut buffer).map_err(|_| FAILURE)?;
    Ok(buffer
        .iter()
        .fold(String::with_capacity(32), |mut id, byte| {
            use std::fmt::Write;
            write!(id, "{byte:02x}").expect("string append");
            id
        }))
}

fn route(
    location: &Location,
    actor: &str,
    method: Method,
    uri: hyper::Uri,
    body: Bytes,
) -> Result<Reply, Error> {
    let path = uri.path().strip_prefix("/scim/v2/").ok_or(MISSING)?;
    if path == "ServiceProviderConfig" && method == Method::GET {
        return Ok(reply(
            200,
            json!({"schemas":["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "patch":{"supported":true},"bulk":{"supported":false,"maxOperations":0,"maxPayloadSize":0},"filter":{"supported":true,"maxResults":100},
            "changePassword":{"supported":false},"sort":{"supported":false},"etag":{"supported":false},"authenticationSchemes":[{"type":"oauthbearertoken","name":"Bearer token","description":"Admin-provisioned bearer token","primary":true}]}),
        ));
    }
    let (collection, resource_id) = path
        .split_once('/')
        .map_or((path, None), |(collection, id)| (collection, Some(id)));
    let kind = match collection {
        "Users" => Kind::User,
        "Groups" => Kind::Group,
        _ => return Err(MISSING),
    };
    let locked = location.lock().map_err(|_| FAILURE)?;
    let mut source = locked.source.clone();
    let rows = source[kind.key()].as_array_mut().ok_or(FAILURE)?;
    if method == Method::GET && resource_id.is_none() {
        return Ok(reply(
            200,
            list(kind, rows, uri.query().unwrap_or_default())?,
        ));
    }
    let index = resource_id
        .map(|id| rows.iter().position(|row| row["id"] == id).ok_or(MISSING))
        .transpose()?;
    let parse = || {
        serde_json::from_slice::<Value>(&body)
            .map_err(|_| Error(400, "invalidSyntax", "Expected SCIM JSON"))
    };
    let mut next;
    let creating = index.is_none();
    let action = match (&method, index) {
        (&Method::GET, Some(i)) => return Ok(reply(200, resource(kind, &rows[i]))),
        (&Method::POST, None) => {
            let input = parse()?;
            if !has_schema(&input, kind.schema()) {
                return Err(INVALID);
            }
            next = if kind == Kind::User {
                json!({"active":true})
            } else {
                json!({"members":[]})
            };
            fields(kind, &mut next, &input, false, true)?;
            next["id"] = json!(id()?);
            if kind == Kind::User {
                "create-user"
            } else {
                "create-group"
            }
        }
        (&Method::PATCH, Some(i)) => {
            next = rows[i].clone();
            patch(kind, &mut next, &parse()?)?;
            if kind == Kind::User {
                "patch-user"
            } else {
                "patch-group"
            }
        }
        (&Method::PUT, Some(i)) => {
            let input = parse()?;
            if !has_schema(&input, kind.schema()) {
                return Err(INVALID);
            }
            next = if kind == Kind::User {
                json!({"userName":rows[i]["userName"],"active":rows[i]["active"]})
            } else {
                json!({"members":[]})
            };
            fields(kind, &mut next, &input, false, true)?;
            next["id"] = rows[i]["id"].clone();
            if kind == Kind::User {
                "replace-user"
            } else {
                "replace-group"
            }
        }
        (&Method::DELETE, Some(i)) if kind == Kind::User => {
            next = rows[i].clone();
            next["active"] = json!(false);
            "deactivate-user"
        }
        _ => return Err(Error(405, "", "Unsupported resource method")),
    };
    if kind == Kind::User {
        let slug = next["userName"]
            .as_str()
            .filter(|name| shellboy_cgi::team_directory::slug(name))
            .ok_or(INVALID)?;
        if rows
            .iter()
            .enumerate()
            .any(|(i, row)| Some(i) != index && row["userName"] == slug)
        {
            return Err(DUPLICATE);
        }
        if next["displayName"].is_null() {
            next["displayName"] = json!(slug);
        }
    }
    if !next["displayName"]
        .as_str()
        .is_some_and(|s| !s.is_empty() && s.len() <= 128 && !s.contains(char::is_control))
    {
        return Err(INVALID);
    }
    if next["externalId"]
        .as_str()
        .is_some_and(|s| s.len() > 256 || s.contains(char::is_control))
    {
        return Err(INVALID);
    }
    if kind == Kind::Group
        && rows.iter().enumerate().any(|(i, row)| {
            Some(i) != index
                && row["displayName"].as_str().is_some_and(|s| {
                    s.eq_ignore_ascii_case(next["displayName"].as_str().unwrap_or_default())
                })
        })
    {
        return Err(DUPLICATE);
    }
    if let Some(i) = index {
        rows[i] = next.clone();
    } else {
        rows.push(next.clone());
    }
    if kind == Kind::Group
        && next["members"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|member| {
                !source["users"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|user| user["id"] == member["value"])
            })
    {
        return Err(INVALID);
    }
    // Even an unchanged request reconciles a prior incomplete publication.
    locked.write(source, actor, action).map_err(|_| FAILURE)?;
    if method == Method::DELETE {
        return Ok(reply(204, Value::Null));
    }
    let mut result = reply(if creating { 201 } else { 200 }, resource(kind, &next));
    if creating {
        result.headers_mut().insert(
            "location",
            resource_location(kind, &next)
                .parse()
                .map_err(|_| FAILURE)?,
        );
    }
    Ok(result)
}

pub async fn serve(
    location: Location,
    listen: SocketAddr,
    file: Option<&Path>,
    env: Option<&str>,
    actor: String,
) -> shellboy_cgi::team_directory::Result<()> {
    if !listen.ip().is_loopback() {
        return Err("SCIM must listen on loopback behind an HTTPS proxy");
    }
    if actor.is_empty() || actor.len() > 128 || actor.contains(char::is_control) {
        return Err("invalid SCIM actor label");
    }
    let token = match (file, env) {
        (Some(path), None) => String::from_utf8(shellboy_cgi::team_directory::read(path)?)
            .map_err(|_| "SCIM token must be UTF-8")?,
        (None, Some(key)) => {
            std::env::var(key).map_err(|_| "cannot read SCIM token environment variable")?
        }
        _ => return Err("select exactly one SCIM token source"),
    };
    let trimmed = token.trim_end_matches(['\r', '\n']);
    if !(32..=512).contains(&trimmed.len())
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
    {
        return Err("invalid SCIM bearer token");
    }
    drop(location.lock()?);
    let state = Arc::new((location, actor, trimmed.to_owned()));
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|_| "cannot bind SCIM loopback listener")?;
    println!(
        "SCIM listening on {}",
        listener
            .local_addr()
            .map_err(|_| "cannot read SCIM listener address")?
    );
    let limit = Arc::new(Semaphore::new(32));
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .map_err(|_| "cannot accept SCIM connection")?;
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let state = state.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |request: Request<Incoming>| {
                let state = state.clone();
                async move {
                    let mut headers = request.headers().get_all("authorization").iter();
                    let provided = headers
                        .next()
                        .and_then(|header| header.to_str().ok())
                        .and_then(|header| header.split_once(' '));
                    if !provided.is_some_and(|(scheme, secret)| {
                        scheme.eq_ignore_ascii_case("Bearer")
                            && bool::from(secret.as_bytes().ct_eq(state.2.as_bytes()))
                    }) || headers.next().is_some()
                    {
                        return Ok::<_, Infallible>(error(Error(
                            401,
                            "",
                            "Bearer authentication required",
                        )));
                    }
                    let (parts, body) = request.into_parts();
                    let bytes = match timeout(
                        Duration::from_secs(10),
                        Limited::new(body, 256 * 1024).collect(),
                    )
                    .await
                    {
                        Ok(Ok(data)) => data.to_bytes(),
                        _ => {
                            return Ok(error(Error(
                                400,
                                "invalidSyntax",
                                "Request body is too large or incomplete",
                            )));
                        }
                    };
                    let result = tokio::task::spawn_blocking(move || {
                        route(&state.0, &state.1, parts.method, parts.uri, bytes)
                    })
                    .await;
                    Ok(match result {
                        Ok(Ok(result)) => result,
                        Ok(Err(err)) => error(err),
                        Err(_) => error(FAILURE),
                    })
                }
            });
            let _ = timeout(
                Duration::from_secs(30),
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), service),
            )
            .await;
        });
    }
}
