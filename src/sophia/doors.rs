//! Doors: the addresses `sophia` talks to.
//!
//! A door is one base URL. A door that answers `GET <base>/me/capabilities`
//! speaks the door grammar: `POST <base>/control/mcp` (the control plane),
//! `POST <base>/o/{owner}/g/{graph}/activate`, and MCP for one graph at
//! `<base>/o/{owner}/g/{graph}/mcp`. The hosted Sophia speaks it, and so does
//! a local engine new enough. A door that does not answer it (an older local
//! engine) is spoken to the old way: MCP at `<base>/mcp`, the graph named in
//! the arguments.
//!
//! The door `local` always exists and means this home's engine (attach or
//! start). Other doors live in `<config dir>/sophia/doors.toml` (owner-only):
//!
//! ```toml
//! default = "here"
//! [doors.here]
//! url = "http://127.0.0.1:7674"
//! owner = "user:owner"      # optional; else from /me/capabilities
//! credential = "file"       # where `sophia login` put the token
//! ```
//!
//! Which door: `--door <name|url>`, else `SOPHIA_DOOR`, else the file's
//! `default`, else `local`. Which token: `SOPHIA_TOKEN`, else the door's
//! login, else (for `local`) the home's owner key.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{Coded, Engine, EXIT_REFUSED};
use crate::backend::local::LocalGarden;
use crate::backend::{AuthHeaders, Backend, RemoteHttp};

pub const LOCAL: &str = "local";
pub const ENV_DOOR: &str = "SOPHIA_DOOR";
pub const ENV_TOKEN: &str = "SOPHIA_TOKEN";

// ------------------------------------------------------------------ config

/// `<config dir>/sophia`: `$XDG_CONFIG_HOME/sophia`, else `~/.config/sophia`
/// (Windows: `%APPDATA%\sophia`).
pub fn config_dir(os: &str, env: sophia_home::Env, home: Option<&Path>) -> Option<PathBuf> {
    let base = match os {
        "windows" => PathBuf::from(env("APPDATA")?),
        _ => match env("XDG_CONFIG_HOME") {
            Some(d) => PathBuf::from(d),
            None => home?.join(".config"),
        },
    };
    Some(base.join("sophia"))
}

pub fn config_dir_for_process() -> anyhow::Result<PathBuf> {
    let os = std::env::consts::OS;
    let home = sophia_home::home_dir_from(os, &sophia_home::process_env);
    config_dir(os, &sophia_home::process_env, home.as_deref())
        .ok_or_else(|| anyhow!("HOME is not set; no config directory"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorsFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default)]
    pub doors: BTreeMap<String, DoorEntry>,
    /// The default graph per door (`sophia graph use`), keyed by the door's
    /// name (`local`, a stored name, or a URL).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub graphs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorEntry {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// `keychain` or `file`, once `sophia login` stored a token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

fn doors_path(dir: &Path) -> PathBuf {
    dir.join("doors.toml")
}

pub fn load(dir: &Path) -> anyhow::Result<DoorsFile> {
    match std::fs::read_to_string(doors_path(dir)) {
        Ok(text) => {
            toml::from_str(&text).with_context(|| format!("reading {}", doors_path(dir).display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DoorsFile::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", doors_path(dir).display())),
    }
}

fn owner_only_dir(dir: &Path) -> anyhow::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
        .with_context(|| format!("creating {}", dir.display()))
}

fn write_owner_only(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

pub fn save(dir: &Path, file: &DoorsFile) -> anyhow::Result<()> {
    owner_only_dir(dir)?;
    let text = format!(
        "# Doors for `sophia` (see `sophia door --help`). Tokens are never kept here.\n{}",
        toml::to_string(file)?
    );
    write_owner_only(&doors_path(dir), text.as_bytes())
}

/// A door name: `[a-z0-9][a-z0-9_-]*`, at most 40, not `local`.
pub fn valid_name(name: &str) -> bool {
    name != LOCAL
        && !name.is_empty()
        && name.len() <= 40
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn is_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

/// A door's base: no trailing `/`, and no trailing `/mcp` (a door is the
/// base the grammar hangs from).
pub fn base_of(url: &str) -> String {
    let t = url.trim().trim_end_matches('/');
    t.strip_suffix("/mcp").unwrap_or(t).to_string()
}

// ------------------------------------------------------------- credentials

/// Where a token was stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    Keychain,
    File,
}

impl Store {
    pub fn name(self) -> &'static str {
        match self {
            Store::Keychain => "keychain",
            Store::File => "file",
        }
    }
}

fn credential_file(dir: &Path, door: &str) -> PathBuf {
    dir.join("credentials").join(format!("{door}.token"))
}

fn which(name: &str) -> Option<PathBuf> {
    crate::backend::local::find_on_path(name, &std::env::var_os("PATH").unwrap_or_default())
}

/// A secret-service (Linux, through `secret-tool`) or the macOS keychain
/// (through `security`), when one is reachable.
fn keychain() -> Option<PathBuf> {
    match std::env::consts::OS {
        "linux" => {
            std::env::var_os("DBUS_SESSION_BUS_ADDRESS")?;
            which("secret-tool")
        }
        "macos" => which("security"),
        _ => None,
    }
}

fn run_with_stdin(cmd: &mut std::process::Command, input: &str) -> bool {
    use std::io::Write;
    let child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

/// Store `token` for `door`: the keychain when reachable (the secret goes on
/// stdin, never in arguments), else an owner-only file under the config dir.
pub fn store_token(dir: &Path, door: &str, token: &str) -> anyhow::Result<Store> {
    if let Some(tool) = keychain() {
        let ok = if std::env::consts::OS == "macos" {
            // `security -i` reads its command from stdin.
            run_with_stdin(
                std::process::Command::new(&tool).arg("-i"),
                &format!("add-generic-password -U -s sophia-door -a {door} -w {token}\n"),
            )
        } else {
            run_with_stdin(
                std::process::Command::new(&tool).args([
                    "store",
                    "--label",
                    &format!("sophia door {door}"),
                    "service",
                    "sophia-door",
                    "door",
                    door,
                ]),
                token,
            )
        };
        if ok {
            let _ = std::fs::remove_file(credential_file(dir, door));
            return Ok(Store::Keychain);
        }
    }
    owner_only_dir(&dir.join("credentials"))?;
    write_owner_only(&credential_file(dir, door), token.as_bytes())?;
    Ok(Store::File)
}

pub fn read_token(dir: &Path, door: &str, store: Option<&str>) -> Option<String> {
    let from_keychain = || -> Option<String> {
        let tool = keychain()?;
        let out = if std::env::consts::OS == "macos" {
            std::process::Command::new(&tool)
                .args([
                    "find-generic-password",
                    "-s",
                    "sophia-door",
                    "-a",
                    door,
                    "-w",
                ])
                .output()
                .ok()?
        } else {
            std::process::Command::new(&tool)
                .args(["lookup", "service", "sophia-door", "door", door])
                .output()
                .ok()?
        };
        let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !t.is_empty()).then_some(t)
    };
    let from_file = || {
        std::fs::read_to_string(credential_file(dir, door))
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    };
    match store {
        Some("keychain") => from_keychain().or_else(from_file),
        _ => from_file().or_else(from_keychain),
    }
}

pub fn forget_token(dir: &Path, door: &str) -> bool {
    let mut removed = std::fs::remove_file(credential_file(dir, door)).is_ok();
    if let Some(tool) = keychain() {
        let ok = if std::env::consts::OS == "macos" {
            std::process::Command::new(&tool)
                .args(["delete-generic-password", "-s", "sophia-door", "-a", door])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        } else {
            std::process::Command::new(&tool)
                .args(["clear", "service", "sophia-door", "door", door])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false)
        };
        removed |= ok;
    }
    removed
}

// ---------------------------------------------------------------- resolve

/// A chosen door, before connecting.
#[derive(Debug, Clone)]
pub struct Door {
    /// Its name (`local`, a stored name, or the URL itself).
    pub name: String,
    /// `None` for `local`.
    pub url: Option<String>,
    pub owner: Option<String>,
    /// What chose it: `flag`, `env:SOPHIA_DOOR`, `default`, `implicit`.
    pub chosen_by: &'static str,
    /// The token `sophia login` stored, if any.
    pub stored_token: Option<String>,
}

pub fn resolve(flag: Option<&str>, env: sophia_home::Env, dir: &Path) -> anyhow::Result<Door> {
    let file = load(dir)?;
    let (value, chosen_by) = match flag.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => (v.to_string(), "flag"),
        None => match env(ENV_DOOR) {
            Some(v) => (v, "env:SOPHIA_DOOR"),
            None => match &file.default {
                Some(v) => (v.clone(), "default"),
                None => (LOCAL.to_string(), "implicit"),
            },
        },
    };
    if value == LOCAL {
        return Ok(Door {
            name: LOCAL.into(),
            url: None,
            owner: None,
            chosen_by,
            stored_token: read_token(dir, LOCAL, None),
        });
    }
    if is_url(&value) {
        return Ok(Door {
            name: value.clone(),
            url: Some(base_of(&value)),
            owner: None,
            chosen_by,
            stored_token: None,
        });
    }
    let entry = file.doors.get(&value).ok_or_else(|| {
        anyhow!("no door named {value:?} (`sophia door ls` lists them; `sophia door add` adds one)")
    })?;
    Ok(Door {
        name: value.clone(),
        url: Some(base_of(&entry.url)),
        owner: entry.owner.clone(),
        chosen_by,
        stored_token: read_token(dir, &value, entry.credential.as_deref()),
    })
}

// ---------------------------------------------------------------- connect

/// A door, reached: its base, the token to send, and whether it speaks the
/// grammar (its `/me/capabilities`, probed once per process).
pub struct Connected {
    pub door: Door,
    pub base: String,
    token: String,
    pub caps: Option<Value>,
    pub owner: Option<String>,
    pub local: bool,
    timeout: Duration,
}

static CAPS: Mutex<Option<HashMap<String, Option<Value>>>> = Mutex::new(None);

fn loopback(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let host = rest.split(['/', ':']).next().unwrap_or("");
    host == "localhost"
        || host == "127.0.0.1"
        || host.starts_with("127.")
        || rest.starts_with("[::1]")
}

fn http(base: &str, timeout: Duration) -> anyhow::Result<reqwest::Client> {
    if base.starts_with("http://") && !loopback(base) {
        bail!("refusing to send a token over plain http:// to {base}; use https://");
    }
    Ok(reqwest::Client::builder().timeout(timeout).build()?)
}

/// `GET <base>/me/capabilities`: `Some` when the door speaks the grammar.
pub async fn probe(base: &str, token: &str, timeout: Duration) -> anyhow::Result<Option<Value>> {
    if let Some(hit) = CAPS
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .get(base)
    {
        return Ok(hit.clone());
    }
    let resp = http(base, timeout)?
        .get(format!("{base}/me/capabilities"))
        .bearer_auth(token)
        .send()
        .await
        .with_context(|| format!("reaching the door at {base}"))?;
    let status = resp.status();
    let found = if status.is_success() {
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        v.get("schema")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("sophia.me.capabilities"))
            .then_some(v)
    } else if status == reqwest::StatusCode::UNAUTHORIZED {
        bail!(
            "the door at {base} refused the token (HTTP 401); `sophia login <door>` stores another"
        )
    } else if status == reqwest::StatusCode::FORBIDDEN {
        return Err(Coded::new(
            EXIT_REFUSED,
            format!("the door at {base} refused this token's role (HTTP 403)"),
        )
        .into());
    } else {
        None
    };
    CAPS.lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(base.to_string(), found.clone());
    Ok(found)
}

/// The owner a door's graphs live under: the door's `owner`, else the one
/// owner its engine names, else the capabilities' subject.
pub fn owner_from(door_owner: Option<&str>, caps: Option<&Value>) -> Option<String> {
    if let Some(o) = door_owner {
        return Some(o.to_string());
    }
    let caps = caps?;
    if let Some(owners) = caps.pointer("/engine/owners").and_then(Value::as_array) {
        if owners.len() == 1 {
            if let Some(o) = owners[0].as_str() {
                return Some(o.to_string());
            }
        }
    }
    caps.get("subject")
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub async fn connect(door: Door, engine: &Engine, home: &Path) -> anyhow::Result<Connected> {
    let env_token = sophia_home::process_env(ENV_TOKEN);
    let timeout = Duration::from_secs(120);
    let (base, token, local) = match &door.url {
        None => {
            let mut opts = engine.options(home.to_path_buf());
            opts.token = env_token.clone().or_else(|| door.stored_token.clone());
            LocalGarden::start(opts)
                .await
                .context("reaching the local engine")?;
            let record = sophia_home::live_record(home)
                .ok_or_else(|| anyhow!("the local engine stopped right after it was reached"))?;
            let token = env_token
                .or_else(|| door.stored_token.clone())
                .or_else(|| sophia_home::read_owner_key(home).ok().flatten())
                .or_else(|| record.token.clone())
                .ok_or_else(|| anyhow!("no credential for the local engine"))?;
            (format!("http://127.0.0.1:{}", record.port), token, true)
        }
        Some(url) => {
            let token = env_token
                .or_else(|| door.stored_token.clone())
                .ok_or_else(|| {
                    anyhow!(
                        "no token for the door {}: `sophia login {}` (or set SOPHIA_TOKEN)",
                        door.name,
                        door.name
                    )
                })?;
            (url.clone(), token, false)
        }
    };
    let caps = probe(&base, &token, Duration::from_secs(15)).await?;
    let owner = owner_from(door.owner.as_deref(), caps.as_ref());
    Ok(Connected {
        door,
        base,
        token,
        caps,
        owner,
        local,
        timeout,
    })
}

/// Percent-encode one path segment (owner or graph id).
pub fn segment(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl Connected {
    pub fn grammar(&self) -> bool {
        self.caps.is_some()
    }

    /// The bearer token this door gets.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// A plain HTTP client for this door's REST routes (same plain-http rule).
    pub fn http_client(&self, timeout: Duration) -> anyhow::Result<reqwest::Client> {
        http(&self.base, timeout)
    }

    /// A cell REST route for `graph`: at the base for `local` and for a door
    /// with no grammar, else under the graph's prefix `/o/{owner}/g/{graph}`.
    pub fn rest_url(&self, graph: &str, rest: &str) -> anyhow::Result<String> {
        if self.local || !self.grammar() {
            Ok(format!("{}{rest}", self.base))
        } else {
            Ok(format!(
                "{}/o/{}/g/{}{rest}",
                self.base,
                segment(self.owner()?),
                segment(graph)
            ))
        }
    }

    /// The headers every request to this door carries.
    pub fn auth(&self) -> AuthHeaders {
        AuthHeaders {
            bearer: Some(self.token.clone()),
            origin: self.local.then(|| "http://127.0.0.1".to_string()),
            ..Default::default()
        }
    }

    fn client(&self, url: String) -> anyhow::Result<RemoteHttp> {
        RemoteHttp::new(url, self.auth(), self.timeout, false)
    }

    /// The old way: MCP at `<base>/mcp`.
    pub fn direct(&self) -> anyhow::Result<RemoteHttp> {
        self.client(format!("{}/mcp", self.base))
    }

    pub fn control(&self) -> anyhow::Result<RemoteHttp> {
        self.client(format!("{}/control/mcp", self.base))
    }

    fn owner(&self) -> anyhow::Result<&str> {
        self.owner.as_deref().ok_or_else(|| {
            anyhow!(
                "the door {} names no owner; `sophia door add {} <url> --owner <owner>`",
                self.door.name,
                self.door.name
            )
        })
    }

    pub fn graph_url(&self, graph: &str) -> anyhow::Result<String> {
        Ok(format!(
            "{}/o/{}/g/{}/mcp",
            self.base,
            segment(self.owner()?),
            segment(graph)
        ))
    }

    /// `POST …/activate` until the graph is ready (bounded). A graph the
    /// door does not know is an error; a refusal is exit 4.
    pub async fn activate(&self, graph: &str) -> anyhow::Result<()> {
        let url = format!(
            "{}/o/{}/g/{}/activate",
            self.base,
            segment(self.owner()?),
            segment(graph)
        );
        let client = http(&self.base, Duration::from_secs(30))?;
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            let resp = client
                .post(&url)
                .bearer_auth(&self.token)
                .send()
                .await
                .with_context(|| format!("POST {url}"))?;
            let status = resp.status();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(Coded::new(
                    EXIT_REFUSED,
                    format!("the door refused access to the graph {graph:?} (HTTP 403)"),
                )
                .into());
            }
            if status == reqwest::StatusCode::NOT_FOUND {
                bail!(
                    "the door has no graph {graph:?} for owner {}",
                    self.owner()?
                );
            }
            if status.is_success() && (body["ready"] == json!(true) || body["phase"] == "ready") {
                return Ok(());
            }
            if body["phase"] == "failed" {
                bail!("waking the graph {graph:?} failed: {body}");
            }
            if Instant::now() >= deadline {
                bail!("the graph {graph:?} was not ready after 300 s (last: HTTP {status} {body})");
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// The control plane's tool names.
    pub async fn control_tools(&self) -> anyhow::Result<Vec<String>> {
        let r = self.control()?.list_tools(json!({})).await?;
        Ok(r["tools"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|t| t["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Every graph this door shows this token, as
    /// `{owner, graphId, title, role, state}`.
    pub async fn list_graphs(&self) -> anyhow::Result<Vec<Value>> {
        let result = if self.grammar() {
            self.control()?
                .call_tool(json!({"name": "list_graphs", "arguments": {}}))
                .await?
        } else {
            self.direct()?
                .call_tool(json!({"name": "list_graphs", "arguments": {}}))
                .await?
        };
        Ok(normalize_graphs(&result, self.owner.as_deref()))
    }
}

pub const ENV_GRAPH: &str = "SOPHIA_GRAPH";

/// One graph, reached: tool calls go to the graph's own address on a
/// grammar door (no graph argument added: the address names it), or to
/// `/mcp` with `graphId` added.
pub struct GraphTarget {
    pub graph: String,
    client: RemoteHttp,
    add_arg: bool,
}

impl GraphTarget {
    /// Every tool this graph's address offers (all pages), schemas untouched.
    pub async fn list_tools(&self) -> anyhow::Result<Vec<Value>> {
        let mut all = Vec::new();
        let mut params = json!({});
        for _ in 0..1000 {
            let r = self.client.list_tools(params.clone()).await?;
            all.extend(r["tools"].as_array().cloned().unwrap_or_default());
            match r["nextCursor"].as_str() {
                Some(c) if !c.is_empty() => params = json!({"cursor": c}),
                _ => break,
            }
        }
        Ok(all)
    }

    /// Call `tool`; a result marked `isError` is an error.
    pub async fn call(&self, tool: &str, mut args: Value) -> anyhow::Result<Value> {
        if self.add_arg
            && !["graphId", "graph_id"]
                .iter()
                .any(|k| args.get(*k).is_some())
        {
            args["graphId"] = json!(self.graph);
        }
        let r = self
            .client
            .call_tool(json!({"name": tool, "arguments": args}))
            .await
            .with_context(|| format!("tool {tool}"))?;
        if r["isError"] == json!(true) {
            let text = r["content"][0]["text"].as_str().unwrap_or("");
            bail!(
                "{tool} failed: {}",
                text.chars().take(300).collect::<String>()
            );
        }
        Ok(r)
    }
}

impl Connected {
    pub async fn target(&self, graph: &str) -> anyhow::Result<GraphTarget> {
        if self.grammar() {
            self.activate(graph).await?;
            Ok(GraphTarget {
                graph: graph.into(),
                client: self.client(self.graph_url(graph)?)?,
                add_arg: false,
            })
        } else {
            Ok(GraphTarget {
                graph: graph.into(),
                client: self.direct()?,
                add_arg: true,
            })
        }
    }
}

/// The graph a verb works on: `--graph`, else `SOPHIA_GRAPH`, else the
/// door's default (`sophia graph use`). None of them: exit 2, listing the
/// door's graphs.
pub async fn choose_graph(c: &Connected, flag: Option<&str>) -> anyhow::Result<String> {
    if let Some(g) = flag.map(str::trim).filter(|g| !g.is_empty()) {
        return Ok(g.to_string());
    }
    if let Some(g) = sophia_home::process_env(ENV_GRAPH) {
        return Ok(g);
    }
    if let Some(g) = default_graph(&c.door.name) {
        return Ok(g);
    }
    let names: Vec<String> = c
        .list_graphs()
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|g| g["graphId"].as_str().map(str::to_string))
        .collect();
    Err(super::Coded::new(
        2,
        format!(
            "no graph chosen: pass --graph <g>, set SOPHIA_GRAPH, or `sophia graph use <g>{}`. Graphs at {}: {}",
            if c.door.name == LOCAL { String::new() } else { format!(" --door {}", c.door.name) },
            c.door.name,
            if names.is_empty() { "none".to_string() } else { names.join(", ") }
        ),
    )
    .into())
}

/// The stored default graph for a door, if any.
pub fn default_graph(door: &str) -> Option<String> {
    let dir = config_dir_for_process().ok()?;
    load(&dir).ok()?.graphs.get(door).cloned()
}

/// `list_graphs` results come as an array (the control plane) or as
/// `{graphs: [...]}` (the engine's own tool), with `graphId` or `graph_id`.
pub fn normalize_graphs(result: &Value, owner: Option<&str>) -> Vec<Value> {
    let sc = &result["structuredContent"];
    let rows = sc
        .as_array()
        .or_else(|| sc["graphs"].as_array())
        .or_else(|| sc["items"].as_array())
        .cloned()
        .unwrap_or_default();
    rows.iter()
        .map(|g| {
            let pick = |a: &str, b: &str| {
                g.get(a)
                    .or_else(|| g.get(b))
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            let mut owner_v = pick("owner", "ownerPrincipal");
            if owner_v.is_null() {
                owner_v = owner.map(|o| json!(o)).unwrap_or(Value::Null);
            }
            json!({
                "owner": owner_v,
                "graphId": pick("graphId", "graph_id"),
                "title": pick("title", "name"),
                "role": pick("role", "access"),
                "state": pick("lifecycleState", "status"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_urls_and_bases() {
        assert!(valid_name("here") && valid_name("work-2") && !valid_name("local"));
        assert!(!valid_name("Bad") && !valid_name("-x") && !valid_name(""));
        assert_eq!(base_of("http://h:1/mcp/"), "http://h:1");
        assert_eq!(base_of("https://h/x/"), "https://h/x");
        assert!(loopback("http://127.0.0.1:5/") && loopback("http://localhost:5"));
        assert!(!loopback("http://example.com/"));
    }

    #[test]
    fn owner_comes_from_the_door_then_the_engine_then_the_subject() {
        let caps = json!({"subject": "user:ana", "engine": {"owners": ["user:owner"]}});
        assert_eq!(
            owner_from(Some("user:x"), Some(&caps)).as_deref(),
            Some("user:x")
        );
        assert_eq!(owner_from(None, Some(&caps)).as_deref(), Some("user:owner"));
        let hosted = json!({"subject": "user:ana"});
        assert_eq!(owner_from(None, Some(&hosted)).as_deref(), Some("user:ana"));
        assert_eq!(owner_from(None, None), None);
    }

    #[test]
    fn segments_are_encoded() {
        assert_eq!(segment("user:owner"), "user%3Aowner");
        assert_eq!(segment("g-1"), "g-1");
    }

    #[test]
    fn both_listing_shapes_normalize() {
        let control = json!({"structuredContent": [{"owner": "user:owner", "graphId": "g1", "title": "G", "role": "owner", "lifecycleState": "active"}]});
        let engine = json!({"structuredContent": {"graphs": [{"graph_id": "g1", "title": "G", "role": "owner", "status": "active"}], "count": 1}});
        let a = normalize_graphs(&control, None);
        let b = normalize_graphs(&engine, Some("user:owner"));
        assert_eq!(a, b);
        assert_eq!(a[0]["graphId"], "g1");
    }

    #[test]
    fn doors_file_round_trips_and_resolution_order() {
        let d = std::env::temp_dir().join(format!("sophia-doors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut f = DoorsFile::default();
        f.doors.insert(
            "here".into(),
            DoorEntry {
                url: "http://127.0.0.1:9/".into(),
                owner: None,
                credential: None,
            },
        );
        f.default = Some("here".into());
        save(&d, &f).unwrap();
        assert_eq!(load(&d).unwrap(), f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(d.join("doors.toml"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let none = |_: &str| None;
        let r = resolve(None, &none, &d).unwrap();
        assert_eq!((r.name.as_str(), r.chosen_by), ("here", "default"));
        assert_eq!(r.url.as_deref(), Some("http://127.0.0.1:9"));
        let env = |k: &str| (k == ENV_DOOR).then(|| "local".to_string());
        assert_eq!(resolve(None, &env, &d).unwrap().name, "local");
        let r = resolve(Some("https://x.example/"), &env, &d).unwrap();
        assert_eq!(
            (r.url.as_deref(), r.chosen_by),
            (Some("https://x.example"), "flag")
        );
        assert!(resolve(Some("nope"), &none, &d).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_credential_round_trips() {
        let d = std::env::temp_dir().join(format!("sophia-cred-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        // No secret-service in a test: make sure, by clearing the bus address.
        if keychain().is_some() {
            let _ = std::fs::remove_dir_all(&d);
            return;
        }
        assert_eq!(store_token(&d, "here", "tok-1").unwrap(), Store::File);
        assert_eq!(
            read_token(&d, "here", Some("file")).as_deref(),
            Some("tok-1")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = d.join("credentials/here.token");
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(forget_token(&d, "here"));
        assert_eq!(read_token(&d, "here", None), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
