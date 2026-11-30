use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

const DIRECTORY: &str = env!("CARGO_BIN_EXE_shellboy-directory");
const TEAM: &str = env!("CARGO_BIN_EXE_shellboy-team");
const TOKEN: &str = "fake-fixture-scim-bearer-token-only";
const USER: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const PATCH: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn location(command: &mut Command, root: &Path) {
    for (flag, path) in [
        ("--members", "members.json"),
        ("--policy", "team.toml"),
        ("--output", "live"),
        ("--state", "private"),
    ] {
        command.arg(flag).arg(root.join(path));
    }
}

fn admin(root: &Path, action: &str, member: &str) {
    let mut command = Command::new(DIRECTORY);
    command.args([action, member, "--actor", "test-admin"]);
    location(&mut command, root);
    assert!(command.status().unwrap().success());
}

fn read(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

async fn request(
    client: &Client,
    method: Method,
    url: &str,
    body: Value,
    expected: StatusCode,
) -> Value {
    let mut request = client.request(method, url).bearer_auth(TOKEN);
    if !body.is_null() {
        request = request
            .header("content-type", "application/scim+json")
            .body(body.to_string());
    }
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), expected, "{}", response.url());
    if expected == StatusCode::NO_CONTENT {
        return Value::Null;
    }
    assert_eq!(response.headers()["content-type"], "application/scim+json");
    if expected == StatusCode::CREATED {
        assert!(response.headers().contains_key("location"));
    }
    response.json().await.unwrap()
}

#[tokio::test]
async fn scim_and_admin_revoke_live_studio_and_next_ask() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for dir in ["live", "private", "alice-data", "bob-data", "bridge-state"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::write(root.join("bob-data/retained"), b"owner data").unwrap();
    fs::write(root.join("members.json"), json!({"schema":1,"users":[{"id":"alice-id","userName":"alice","displayName":"Alice","active":true}],"groups":[{"id":"askers","displayName":"Askers","members":[{"value":"alice-id"}]},{"id":"targets","displayName":"Targets","members":[]}]}).to_string()).unwrap();
    let mut policy = String::from(
        r#"schema = 1
team = "fixture"
revision = 1
[relations.ask]
transport = "restricted-ssh"
request_bytes = 4096
answer_bytes = 4096
[[tuples]]
from = "group:askers"
to = "group:targets"
relation = "ask"
[[bindings]]
from = "alice"
to = "bob"
ssh_host = "fixture-peer"
"#,
    );
    let quoted =
        |path: &str| toml::Value::String(root.join(path).to_str().unwrap().into()).to_string();
    use std::fmt::Write as _;
    writeln!(
        policy,
        "ssh_config = {}\nstate_dir = {}",
        quoted("not-used-ssh"),
        quoted("bridge-state")
    )
    .unwrap();
    for (member, uid) in [("alice", 1001), ("bob", 1002)] {
        writeln!(policy, "[owners.{member}]\nshellboy = {}\ndata_dir = {}\nthread = '00000000-0000-0000-0000-000000000001'\nview = {}\nactivity = {}\n[studio.{member}]\nidentity = '{member}-principal'\nsocket = {}\nuid = {uid}", quoted("must-not-start-core"),quoted(&format!("{member}-data")),quoted(&format!("live/{member}/view.json")),quoted(&format!("{member}-activity.jsonl")),quoted(&format!("{member}.sock"))).unwrap();
    }
    fs::write(root.join("team.toml"), policy).unwrap();
    let mut command = Command::new(DIRECTORY);
    command
        .args([
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--token-env",
            "FIXTURE_SCIM_TOKEN",
            "--actor",
            "fake-idp",
        ])
        .env("FIXTURE_SCIM_TOKEN", TOKEN)
        .stdout(Stdio::piped());
    location(&mut command, &root);
    let mut server = Server(command.spawn().unwrap());
    let mut ready = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let address = ready.trim().strip_prefix("SCIM listening on ").unwrap();
    let base = format!("http://{address}/scim/v2");
    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let users = format!("{base}/Users");
    assert_eq!(
        client.get(&users).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let bob = request(
        &client,
        Method::POST,
        &users,
        json!({"schemas":[USER],"userName":"bob","externalId":"upstream-bob"}),
        StatusCode::CREATED,
    )
    .await;
    let bob_id = bob["id"].as_str().unwrap();
    let bob_url = format!("{users}/{bob_id}");
    let filtered = request(
        &client,
        Method::GET,
        &format!("{users}?filter=userName%20eq%20%22bob%22&count=1"),
        Value::Null,
        StatusCode::OK,
    )
    .await;
    assert_eq!(filtered["Resources"], json!([bob]));
    let groups = format!("{base}/Groups");
    let group = request(
        &client,
        Method::POST,
        &groups,
        json!({"schemas":[GROUP],"displayName":"Additional group"}),
        StatusCode::CREATED,
    )
    .await;
    assert_ne!(group["id"], "targets");
    request(&client, Method::PATCH, &format!("{groups}/targets"), json!({"schemas":[PATCH],"Operations":[{"op":"add","path":"members","value":[{"value":bob_id}]}]}), StatusCode::OK).await;
    let live = root.join("live");
    let relay = live.join("alice/relay/bob.json");
    let receiver = live.join("bob/receiver/alice.json");
    let stale_receiver = root.join("old-receiver.json");
    fs::copy(&receiver, &stale_receiver).unwrap();
    let studio = || read(live.join("owners.json"));
    assert!(
        studio()
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["identity"] == "bob-principal")
    );
    assert!(relay.is_file());
    let set_active = |active| json!({"schemas":[PATCH],"Operations":[{"op":"Replace","value":{"active":active}}]});
    let wal = root.join("private/entitlements.wal");
    let marker = root.join("private/authority.json");
    let prior = read(&marker);
    // A directory at a stale route path cannot be removed as a file. This
    // fails publication after the original transition is committed to the WAL.
    fs::remove_file(&relay).unwrap();
    fs::create_dir(&relay).unwrap();
    request(
        &client,
        Method::PATCH,
        &bob_url,
        set_active(false),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    assert_eq!(read(&marker), prior);
    let committed = fs::read(&wal).unwrap();
    let records = wal_rows(&committed);
    let transition = records.last().unwrap();
    assert_eq!(transition["actor"], "fake-idp");
    assert_eq!(transition["before"]["members"]["fixture/bob"], true);
    assert_eq!(transition["after"]["members"]["fixture/bob"], false);
    fs::remove_dir(&relay).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&wal)
        .unwrap()
        .write_all(&[0, 0, 0])
        .unwrap();
    let recovered = request(&client, Method::GET, &bob_url, Value::Null, StatusCode::OK).await;
    assert_eq!(recovered["active"], false);
    assert_eq!(read(&marker)["revision"], transition["state"]["revision"]);
    assert_eq!(fs::read(&wal).unwrap(), committed);
    assert_eq!(read(live.join("bob/view.json"))["active"], false);
    assert!(
        read(live.join("alice/view.json"))["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| member["id"] == "fixture/bob" && member["active"] == false)
    );
    assert!(!relay.exists() && !receiver.exists());
    assert!(
        studio()
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["identity"] != "bob-principal")
    );
    let mut next = Command::new(TEAM)
        .arg("receive-ask")
        .arg(&stale_receiver)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    next.stdin
        .take()
        .unwrap()
        .write_all(
            br#"{"kind":"ask","ask":"00000000-0000-0000-0000-000000000003","text":"fake ask"}"#,
        )
        .unwrap();
    let result = next.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["blocked"],
        "rejected-inactive"
    );
    assert_eq!(
        fs::read(root.join("bob-data/retained")).unwrap(),
        b"owner data"
    );

    request(
        &client,
        Method::PATCH,
        &bob_url,
        set_active(true),
        StatusCode::OK,
    )
    .await;
    assert!(relay.is_file());
    admin(&root, "disable", "bob");
    assert!(!relay.exists());
    assert_eq!(read(live.join("bob/view.json"))["active"], false);

    request(
        &client,
        Method::PATCH,
        &bob_url,
        set_active(true),
        StatusCode::OK,
    )
    .await;
    assert_eq!(read(live.join("bob/view.json"))["active"], false);
    assert!(!relay.exists());
    admin(&root, "enable", "bob");
    assert!(relay.is_file());
    assert_eq!(read(live.join("bob/view.json"))["active"], true);
    request(&client, Method::PATCH, &format!("{groups}/targets"), json!({"schemas":[PATCH],"Operations":[{"op":"remove","path":format!("members[value eq \"{bob_id}\"]")}]}), StatusCode::OK).await;
    assert!(!relay.exists());
    assert_eq!(read(live.join("bob/view.json"))["active"], true);
    let audit = fs::read(wal).unwrap();
    let rows = wal_rows(&audit);
    assert!(rows.iter().any(|entry| entry["actor"] == "fake-idp"
        && entry["before"]["members"]["fixture/bob"] == true
        && entry["after"]["members"]["fixture/bob"] == false));
    assert!(rows.iter().any(|entry| entry["actor"] == "test-admin"
        && entry["change"] == "enable"
        && entry["before"]["admin_deny"] == json!(["bob"])
        && entry["after"]["admin_deny"] == json!([])));
    assert!(
        !audit
            .windows(TOKEN.len())
            .any(|bytes| bytes == TOKEN.as_bytes())
    );
}

fn wal_rows(mut bytes: &[u8]) -> Vec<Value> {
    use sha2::{Digest, Sha256};
    let mut rows = Vec::new();
    while !bytes.is_empty() {
        let size = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        let body = &bytes[36..36 + size];
        assert_eq!(&bytes[4..36], &Sha256::digest(body)[..]);
        rows.push(serde_json::from_slice(body).unwrap());
        bytes = &bytes[36 + size..];
    }
    rows
}
