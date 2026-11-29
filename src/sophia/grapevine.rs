//! `sophia grapevine setup|status|off`: local chat, turned on, shown and
//! turned off, through the engine's own service routes.
//!
//! Three services of the home's engine: `matrix` (a Tuwunel homeserver on
//! 127.0.0.1, federation off, configured by the service itself), `grapevine`
//! (the chat edge, which writes the conversation into the graph `grapevine`
//! and asks its Agents to answer) and `choreograph` (Sophia Compute, which
//! runs the Agent's reply). The sequence is the one in Grapevine's
//! `docs/local-first-run.md`; each step's success check and failure words
//! come from there.
//!
//! What it touches: the engine's control-plane calls (profile key, engines
//! from 50cd76d): `service_enable` (start at boot, consent recorded,
//! started), `service_disable` (off, consent withdrawn),
//! `service_grant_withdraw` (a declined consent), `service_env_set` and
//! `service_env_unset` (`MATRIX_SERVER_NAME`, `MATRIX_CLIENT_PORT`),
//! `service_settings` (names, never values); and
//! the service routes (`/api/services/<id>/status|logs`,
//! `/services/grapevine/healthz`, and the chat server's own
//! `/services/matrix/status`: its name, owner, room, client address,
//! federation and homeserver version). It writes no file of the engine's,
//! reads no file of the chat server's, and never runs `gardend`; on an
//! engine without those calls it refuses. It runs Grapevine's own
//! `local-setup` (the owner's act of publishing its reply Operation).
//!
//! Two consents, asked separately: Grapevine's (`grapevine` grant on the
//! graph `grapevine`), and the run records' (Sophia Compute's `compute`
//! grant on that graph: who answered, when, with which model, how many
//! turns; never the text of a message).
//!
//! Never read or printed: the owner key (sent as a bearer only), the model
//! key (checked by name: `OPENROUTER_API_KEY` in `services.env` or
//! `services/choreograph.env`), the chat owner's password (the verb names
//! the file that keeps it; it never opens it).

use std::io::{BufRead, IsTerminal};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

use super::{doors, Coded, Outcome, EXIT_NOT_OFFERED};

pub const GRAPH: &str = "grapevine";
pub const DEFAULT_SERVER_NAME: &str = "sophia.localhost";
pub const AGENT_LOCALPART: &str = "_grapevine_sophia";
pub const MODEL_KEY: &str = "OPENROUTER_API_KEY";
pub const CONSENT_QUESTION: &str =
    "Grapevine will write the chat into the graph `grapevine` and ask its Agents to answer. Allow?";
pub const NAME_IS_FOREVER: &str = "The chat server's name is fixed forever at the first start.";
pub const RECORDS_QUESTION: &str = "Sophia Compute can keep a record of each Agent run in the graph `grapevine`: who answered, when, with which model, how many turns. Never the text of a message. Keep run records?";
/// The grant that lets Sophia Compute file its runs' records.
pub const COMPUTE_GRANT: &str = "compute";
/// What the chat server's status route answers with.
pub const MATRIX_STATUS_SCHEMA: &str = "sophia.grapevine.matrix-status.v1";
pub const SESSIONS_QUESTION: &str = "Let people in this chat ask your agents to act for you on the graph `grapevine`, with your authority and within each agent's mode? This opens nothing else in Sophia Compute and no other graph, and it does not let the chat bridge change who it acts as or edit your settings.";
/// Grapevine's grant: the conversation into the graph, a reply per mention.
pub const GRAPEVINE_GRANT: &str = "grapevine";
/// The same, and a chat thread may drive the owner's agent session.
pub const SESSIONS_GRANT: &str = "grapevine-sessions";
const NO_SESSIONS_ENGINE: &str = "this engine cannot continue conversations (it does not offer Grapevine the grapevine-sessions grant): each mention is answered on its own";
const NO_SESSIONS_GRAPEVINE: &str = "this Grapevine cannot continue conversations (it does not take the grapevine-sessions grant): it runs on the plain grapevine grant, and each mention is answered on its own";
const NO_RECORDS_ENGINE: &str = "not kept: this engine cannot keep them (it offers Sophia Compute no `compute` grant); chat works without them";
const WAIT: Duration = Duration::from_secs(120);

/// The engine, reached with the owner key.
struct Engine {
    base: String,
    key: String,
    http: reqwest::Client,
    profile: PathBuf,
}

impl Engine {
    fn req(&self, m: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(&self.key)
            .header("origin", "http://127.0.0.1")
    }
    async fn get(&self, path: &str) -> anyhow::Result<(u16, Value)> {
        let r = self
            .req(reqwest::Method::GET, path)
            .send()
            .await
            .with_context(|| format!("GET {path}"))?;
        let code = r.status().as_u16();
        Ok((code, r.json().await.unwrap_or(Value::Null)))
    }
    async fn status(&self, id: &str) -> anyhow::Result<Value> {
        let (code, v) = self.get(&format!("/api/services/{id}/status")).await?;
        if code != 200 {
            bail!("the status of the {id} service: HTTP {code} {v}");
        }
        Ok(v)
    }
    async fn logs(&self, id: &str, tail: usize) -> Vec<String> {
        match self
            .get(&format!("/api/services/{id}/logs?tail={tail}"))
            .await
        {
            Ok((200, v)) => v["lines"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|l| l["line"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }
    fn services(&self) -> PathBuf {
        self.profile.join("services")
    }
    /// The chat server's own account of itself, through the engine.
    async fn matrix(&self) -> anyhow::Result<Matrix> {
        let (code, v) = self.get("/services/matrix/status").await?;
        Ok(match code {
            200 if v["schema"] == MATRIX_STATUS_SCHEMA => Matrix::Status(v),
            503 => Matrix::NotRunning,
            c => Matrix::NoRoute(c),
        })
    }
}

/// What `GET /services/matrix/status` says.
enum Matrix {
    /// `sophia.grapevine.matrix-status.v1`.
    Status(Value),
    /// 503: the matrix service is not running.
    NotRunning,
    /// Any other answer: a Grapevine whose matrix service has no status
    /// route (or one not up yet: only meaningful once the server is healthy).
    NoRoute(u16),
}

/// The chat server's status, waiting (up to 30 s) while the engine says it
/// is running or restarting but its route does not answer yet (a restart
/// for a changed setting): stopped is 503 at once.
async fn matrix_settled(e: &Engine) -> anyhow::Result<Matrix> {
    let t0 = Instant::now();
    loop {
        let m = e.matrix().await?;
        if matches!(m, Matrix::Status(_)) || t0.elapsed() > Duration::from_secs(30) {
            return Ok(m);
        }
        let s = e.status("matrix").await?;
        let healthy = s["state"] == "running" && s["health"]["ok"] == json!(true);
        if !matches!(s["state"].as_str(), Some("running") | Some("restarting"))
            || (healthy && matches!(m, Matrix::NoRoute(_)))
        {
            return Ok(m);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// A Grapevine too old to describe its chat server; no file is read instead.
fn too_old(verb: &str, code: u16) -> String {
    format!("this Grapevine is too old for `sophia grapevine {verb}` to describe the chat server: its matrix service does not answer /services/matrix/status (HTTP {code}). Upgrade Grapevine")
}

/// Reach (start, if needed) the home's engine; the owner key from the home.
async fn engine(common: &super::Common, eng: &super::Engine) -> anyhow::Result<Engine> {
    let home = common.resolved()?.dir;
    let dir = doors::config_dir_for_process()?;
    let mut d = doors::resolve(Some("local"), &sophia_home::process_env, &dir)?;
    d.stored_token = None;
    let c = doors::connect(d, eng, &home).await?;
    let key = sophia_home::read_owner_key(&home)
        .ok()
        .flatten()
        .ok_or_else(|| anyhow!("no owner key in {}", home.display()))?;
    Ok(Engine {
        base: c.base.clone(),
        key,
        http: c.http_client(Duration::from_secs(60))?,
        profile: home,
    })
}

/// The control-plane tools `sophia grapevine` drives (engines from 50cd76d).
pub const CONTROL_TOOLS: [&str; 4] = [
    "service_enable",
    "service_disable",
    "service_env_set",
    "service_settings",
];

impl Engine {
    /// One control-plane tool call (`/control/mcp`, profile key). A JSON-RPC
    /// error comes back as an error naming the tool and the engine's reason.
    async fn control(&self, tool: &str, args: Value) -> anyhow::Result<Value> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
        let r = self
            .req(reqwest::Method::POST, "/control/mcp")
            .header("accept", "application/json, text/event-stream")
            .json(&body)
            .send()
            .await
            .with_context(|| format!("{tool} on the control plane"))?;
        let v: Value = r
            .json()
            .await
            .with_context(|| format!("{tool}: the answer is not JSON"))?;
        if let Some(err) = v.get("error") {
            let reason = err["data"]["reason"]
                .as_str()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default();
            bail!(
                "{tool}: {}{reason}",
                err["message"].as_str().unwrap_or("refused")
            );
        }
        let res = &v["result"];
        if res["isError"] == json!(true) {
            bail!(
                "{tool}: {}",
                res["content"][0]["text"].as_str().unwrap_or("failed")
            );
        }
        Ok(if res["structuredContent"].is_object() {
            res["structuredContent"].clone()
        } else {
            res["content"][0]["text"]
                .as_str()
                .and_then(|t| serde_json::from_str(t).ok())
                .unwrap_or(Value::Null)
        })
    }

    /// Exit 1, plainly, on an engine whose control plane lacks the tools.
    async fn require_tools(&self) -> anyhow::Result<()> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let v: Value = match self
            .req(reqwest::Method::POST, "/control/mcp")
            .header("accept", "application/json, text/event-stream")
            .json(&body)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
            _ => Value::Null,
        };
        let names: Vec<&str> = v["result"]["tools"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t["name"].as_str()).collect())
            .unwrap_or_default();
        let missing: Vec<&str> = CONTROL_TOOLS
            .iter()
            .copied()
            .filter(|t| !names.contains(t))
            .collect();
        if !missing.is_empty() {
            bail!(
                "this engine is too old for `sophia grapevine`: its control plane has no {} (the service calls for consent, settings and start-at-boot). Upgrade the engine; nothing was changed",
                missing.join(", ")
            );
        }
        Ok(())
    }

    /// The engine's settings for the services: names only, never values.
    async fn settings(&self) -> anyhow::Result<Value> {
        self.control("service_settings", json!({})).await
    }
}

/// Whether Sophia Compute has a model key: is the name among the env names
/// the engine lists (shared, or Compute's own)? Never a value.
fn model_key_in(settings: &Value) -> bool {
    let has = |v: &Value| {
        v.as_array()
            .is_some_and(|a| a.iter().any(|n| n == MODEL_KEY))
    };
    has(&settings["sharedEnv"])
        || settings["services"].as_array().is_some_and(|a| {
            a.iter()
                .any(|s| s["serviceId"] == "choreograph" && has(&s["env"]))
        })
}

/// The settings row of one service (`service_settings`).
fn row<'a>(settings: &'a Value, id: &str) -> &'a Value {
    settings["services"]
        .as_array()
        .and_then(|a| a.iter().find(|s| s["serviceId"] == id))
        .unwrap_or(&Value::Null)
}

/// Whether the owner has consented to Sophia Compute keeping run records.
fn records_kept(settings: &Value) -> bool {
    row(settings, "choreograph")["grant"]["grant"] == COMPUTE_GRANT
}

/// Whether this engine can give Sophia Compute the `compute` grant at all.
fn records_offered(settings: &Value) -> bool {
    row(settings, "choreograph")["requestsGrant"] == COMPUTE_GRANT
}

/// The engine's refusal of a grant it does not offer (an engine before the
/// `compute` grant answers `grant_not_requested`).
fn grant_refused(err: &anyhow::Error) -> bool {
    let s = err.to_string();
    s.contains("grant_not_requested") || s.contains("unknown grant")
}

/// Run records, in words, for status and setup.
fn records_words(settings: &Value, reply: &str) -> (&'static str, String) {
    if records_kept(settings) {
        let mut w = "kept: Sophia Compute files who answered, when, with which model and how many turns in the graph `grapevine` (never the text of a message)".to_string();
        if reply != "agent" {
            w.push_str("; the program reply runs no model and makes no run records");
        }
        ("kept", w)
    } else if row(settings, "choreograph")["configured"] != json!(true) {
        (
            "unavailable",
            "not kept: Sophia Compute is not installed with this engine".into(),
        )
    } else if records_offered(settings) {
        (
            "off",
            "not kept (you did not consent; `sophia grapevine setup --keep-run-records` keeps them)"
                .into(),
        )
    } else {
        ("unavailable", NO_RECORDS_ENGINE.into())
    }
}

/// Whether the owner has let chat threads drive agent sessions.
fn sessions_allowed(settings: &Value) -> bool {
    row(settings, "grapevine")["grant"]["grant"] == SESSIONS_GRANT
}

/// The consent to agent sessions, in words, for setup.
fn sessions_words(state: &str) -> String {
    match state {
        "on" => "allowed: a chat thread can be one continuing conversation with an agent, which acts for you on the graph `grapevine` within its mode (`sophia grapevine status` says how replies go right now)".into(),
        "off" => "not allowed: each mention is answered on its own (`sophia grapevine setup --allow-agent-sessions` allows them)".into(),
        "grapevine" => format!("not available: {NO_SESSIONS_GRAPEVINE}"),
        _ => format!("not available: {NO_SESSIONS_ENGINE}"),
    }
}

/// How Grapevine says it replies (`/healthz`: `replies`, `replies_reason`).
fn replies_now(h: &Value) -> String {
    let why = h["replies_reason"]
        .as_str()
        .map(|r| format!(" ({r})"))
        .unwrap_or_default();
    match h["replies"].as_str() {
        Some("sessions") => format!("each thread is one continuing conversation{why}"),
        Some("operations") => format!("each mention is answered on its own{why}"),
        Some(other) => format!("{other}{why}"),
        None => "this Grapevine does not say how it replies".into(),
    }
}

/// Yes, no, or (no flag, no terminal) not answered.
fn answer(yes: bool, no: bool, question: &str) -> anyhow::Result<Option<bool>> {
    if yes {
        return Ok(Some(true));
    }
    if no {
        return Ok(Some(false));
    }
    if !std::io::stdin().is_terminal() {
        return Ok(None);
    }
    eprint!("{question} [y/N] ");
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(Some(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    )))
}

/// A service that stopped itself for its owner: say its reason and stop.
fn needs_owner(s: &Value, label: &str) -> anyhow::Result<()> {
    if s["state"] == "needs_owner" {
        bail!(
            "{label} needs you: {} (fix that, then run `sophia grapevine setup` again; it clears this state)",
            s["reason"].as_str().unwrap_or("it stopped and asked for its owner")
        );
    }
    Ok(())
}

/// `service_enable`: on at boot, consent recorded (with `grant`), a
/// needs-owner state cleared, started. Without a grant an earlier consent
/// stands on engines from c047347 and is withdrawn on older ones: callers
/// pass the grant to keep one and call `service_grant_withdraw` to end one.
async fn enable(e: &Engine, id: &str, grant: Option<(&str, &[&str])>) -> anyhow::Result<Value> {
    let mut args = json!({"serviceId": id});
    if let Some((g, graphs)) = grant {
        args["grant"] = json!(g);
        args["graphs"] = json!(graphs);
    }
    let r = e.control("service_enable", args).await?;
    if let Some(err) = r["error"].as_str().filter(|x| !x.is_empty()) {
        bail!("the {id} service did not start: {err}");
    }
    Ok(r)
}

/// Grapevine's own program: the services folder the engine reads
/// (`GARDEN_SERVICES_DIR`, else `services/` beside gardend).
fn grapevine_program(eng: &super::Engine) -> Option<PathBuf> {
    let dir = std::env::var_os("GARDEN_SERVICES_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            crate::backend::local::locate_gardend(eng.garden_bin.as_deref())
                .and_then(|b| b.parent().map(|p| p.join("services")))
        })?;
    let p = dir.join("grapevine").join("bin").join("grapevine");
    p.is_file().then_some(p)
}

async fn until<F, Fut>(what: &str, mut check: F) -> anyhow::Result<Value>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Option<Value>>>,
{
    let t0 = Instant::now();
    loop {
        if let Some(v) = check().await? {
            return Ok(v);
        }
        if t0.elapsed() > WAIT {
            bail!("{what}: not after {} s", WAIT.as_secs());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn last_lines(lines: &[String], n: usize) -> String {
    let from = lines.len().saturating_sub(n);
    lines[from..].join("\n")
}

fn say(json: bool, line: &str) {
    if !json {
        eprintln!("{line}");
    }
}

/// The Agent's reply, in words, from what is there.
fn reply_words(reply: &str, key: bool, compute: bool) -> (bool, String) {
    if !compute {
        return (false, "Sophia Compute is not running, so the Agent answers each mention with \"I can't answer right now: Sophia Compute … is not running\" until it runs".into());
    }
    match (reply, key) {
        ("agent", true) => (true, "model-backed: an Agent answers on the model you chose, with your key".into()),
        ("agent", false) => (false, "the model-backed reply is published, but Sophia Compute has no model key, so the Agent answers that it needs one (set yours with `gardend chat key set`)".into()),
        _ => (false, "a program answers each mention (no model runs), and it says so in the reply; `sophia grapevine setup --model <id>` with a model key set makes it model-backed".into()),
    }
}

pub async fn run(v: &super::GrapevineVerb) -> anyhow::Result<Outcome> {
    match v {
        super::GrapevineVerb::Setup(a) => setup(a).await,
        super::GrapevineVerb::Status(a) => status(a).await,
        super::GrapevineVerb::Off(a) => off(a).await,
    }
}

/// Stop with "not installed" when the chat services are not there.
async fn require_installed(e: &Engine) -> anyhow::Result<(bool, bool, bool)> {
    e.require_tools().await?;
    let mut have = [false; 3];
    for (i, id) in ["matrix", "grapevine", "choreograph"].iter().enumerate() {
        have[i] = e.status(id).await?["configured"] == json!(true);
    }
    if !have[0] || !have[1] {
        let missing: Vec<&str> = [("matrix", have[0]), ("grapevine", have[1])]
            .iter()
            .filter(|(_, h)| !h)
            .map(|(id, _)| *id)
            .collect();
        return Err(Coded::new(
            EXIT_NOT_OFFERED,
            format!(
                "local chat is not installed with this engine: the service folder(s) {} are missing (services/<id>/service.json beside gardend, or under GARDEN_SERVICES_DIR). No release carries them yet; nothing was changed",
                missing.join(" and ")
            ),
        )
        .into());
    }
    Ok((have[0], have[1], have[2]))
}

async fn setup(a: &super::GrapevineSetupArgs) -> anyhow::Result<Outcome> {
    let json_out = a.common.json;
    // Both consents first, in words, before anything starts.
    let Some(consent) = answer(a.allow, a.decline, CONSENT_QUESTION)? else {
        return Ok(Outcome::result(
            2,
            json!({"question": CONSENT_QUESTION, "answer": ["--allow-grapevine", "--no-grapevine"]}),
            format!("{CONSENT_QUESTION}\nAnswer with --allow-grapevine or --no-grapevine (nothing was changed)."),
        ));
    };
    // None (no flag, no terminal): the earlier answer stands.
    // Asked only when Grapevine runs: it is Grapevine's grant.
    let sessions = if consent {
        answer(a.allow_sessions, a.no_sessions, SESSIONS_QUESTION)?
    } else {
        None
    };
    let records = answer(a.keep_records, a.no_records, RECORDS_QUESTION)?;
    let e = engine(&a.common, &a.engine).await?;
    let (_, _, compute_installed) = require_installed(&e).await?;
    let mut out = json!({"home": e.profile.display().to_string(), "consent": consent});
    let settings = e.settings().await?;

    // 0. The permanent name, said before the first start. The chat server
    // names itself once it runs; before that its route answers 503.
    match matrix_settled(&e).await? {
        Matrix::Status(m) => {
            let fixed = m["serverName"].as_str().unwrap_or("?").to_string();
            if let Some(asked) = &a.server_name {
                if asked != &fixed {
                    bail!("the chat server's name is already {fixed}, fixed forever at its first start; it cannot become {asked}");
                }
            }
            say(
                json_out,
                &format!("Chat server name: {fixed} (fixed at its first start)."),
            );
        }
        _ => {
            let name = a
                .server_name
                .clone()
                .unwrap_or_else(|| DEFAULT_SERVER_NAME.into());
            if name.is_empty() || name.contains(char::is_whitespace) {
                bail!("{name:?} is not a server name");
            }
            let named = row(&settings, "matrix")["env"]
                .as_array()
                .is_some_and(|n| n.iter().any(|x| x == "MATRIX_SERVER_NAME"));
            let will = if a.server_name.is_none() && named {
                "the MATRIX_SERVER_NAME you set".to_string()
            } else {
                name.clone()
            };
            say(json_out, &format!("{NAME_IS_FOREVER} At its first start it will be {will}; a chat server that has started before keeps the name it has. (Choose another with --server-name before the first start.)"));
            if a.server_name.is_some() {
                e.control(
                    "service_env_set",
                    json!({"serviceId": "matrix", "name": "MATRIX_SERVER_NAME", "value": name}),
                )
                .await?;
            }
            out["nameIsForever"] = json!(NAME_IS_FOREVER);
        }
    }
    if let Some(p) = a.client_port {
        e.control(
            "service_env_set",
            json!({"serviceId": "matrix", "name": "MATRIX_CLIENT_PORT", "value": p.to_string()}),
        )
        .await?;
    }

    // 1. The chat server: healthy, then its own status says the first run
    // finished.
    say(json_out, "1. Starting the chat server …");
    enable(&e, "matrix", None).await?;
    let st = until("the chat server", || async {
        let s = e.status("matrix").await?;
        needs_owner(&s, "the chat server")?;
        match s["state"].as_str() {
            Some("unavailable") => bail!(
                "{}",
                s["reason"]
                    .as_str()
                    .unwrap_or("the chat server is unavailable")
            ),
            Some("stopped") => {
                let logs = e.logs("matrix", 50).await;
                if let Some(l) = logs.iter().rev().find_map(|l| l.strip_prefix("matrix: ")) {
                    bail!("{l}");
                }
            }
            _ => {}
        }
        if !(s["state"] == "running" && s["health"]["ok"] == json!(true)) {
            return Ok(None);
        }
        match e.matrix().await? {
            Matrix::Status(m) if m["provisioned"] == json!(true) => Ok(Some(m)),
            Matrix::Status(_) | Matrix::NotRunning => Ok(None),
            Matrix::NoRoute(code) => Err(Coded::new(1, too_old("setup", code)).into()),
        }
    })
    .await;
    let m = match st {
        Ok(m) => m,
        Err(err) if err.downcast_ref::<Coded>().is_some() => return Err(err),
        Err(err) => {
            let said = err.to_string();
            if a.server_name.is_some() && said.contains("cannot change to") {
                // The server kept its name; take back the name asked for, so
                // the next start is not refused too.
                let _ = e
                    .control(
                        "service_env_unset",
                        json!({"serviceId": "matrix", "name": "MATRIX_SERVER_NAME"}),
                    )
                    .await;
                bail!("the chat server's name is fixed forever at its first start: {said}. The name you asked for was taken back; run this again without --server-name");
            }
            let s = e.status("matrix").await.unwrap_or(Value::Null);
            let logs = last_lines(&e.logs("matrix", 20).await, 20);
            let unfinished = matches!(e.matrix().await, Ok(Matrix::Status(m)) if m["provisioned"] != json!(true));
            let lead = match s["state"].as_str() {
                Some("restarting") | Some("error") => "The chat server keeps stopping".to_string(),
                Some("running") if unfinished => {
                    "The chat server started but did not finish its first run".to_string()
                }
                _ => format!("The chat server did not start: {err}"),
            };
            bail!("{lead}\n{logs}");
        }
    };
    out["matrix"] = json!({"state": "running", "healthy": true, "homeserver": m["homeserver"]});

    // 2. The model key, by name only.
    let key = model_key_in(&e.settings().await?);
    out["modelKeySet"] = json!(key);

    // 3. The owner's set-up of the graph and the reply Operation.
    say(json_out, "2. Setting up the chat graph …");
    let prog = grapevine_program(&a.engine).ok_or_else(|| anyhow!("Grapevine's program (services/grapevine/bin/grapevine) was not found beside the engine or in GARDEN_SERVICES_DIR"))?;
    let mut cmd = tokio::process::Command::new(&prog);
    cmd.args(["local-setup", "--profile"])
        .arg(&e.profile)
        .stdin(std::process::Stdio::null());
    let mut model_note = None;
    if let Some(m) = &a.model {
        if key {
            cmd.args(["--model", m, "--no-key-check"]);
        } else {
            model_note = Some(format!("A model key is needed for the model-backed reply on {m}, and Sophia Compute has none: the program reply is published instead. Set yours with `gardend chat key set`, then run this again"));
        }
    }
    let done = cmd
        .output()
        .await
        .with_context(|| format!("running {}", prog.display()))?;
    if !done.status.success() {
        bail!(
            "Setting up the chat graph failed: {}",
            String::from_utf8_lossy(&done.stderr).trim()
        );
    }
    let report: Value = serde_json::from_slice(&done.stdout)
        .context("Setting up the chat graph failed: its report is not JSON")?;
    let reply = report["reply"].as_str().unwrap_or("program").to_string();
    if let Some(d) = crate::cli_state::data_dir_for_process() {
        crate::cli_state::update_note(&d, &e.profile, |n| n.grapevine_reply = Some(reply.clone()));
    }
    out["graph"] =
        json!({"graph": report["graph"], "created": report["graph_created"], "reply": reply});
    if let Some(n) = &model_note {
        say(json_out, n);
        out["modelNote"] = json!(n);
    }

    // 4. Sophia Compute, with the run records' consent, or with it
    // withdrawn (`service_grant_withdraw`: since c047347 an enable without a
    // grant keeps an earlier consent, so a decline is said as such); a
    // warning when it does not run.
    let had = records_kept(&settings);
    let keep = records.unwrap_or(had);
    let graphs = [GRAPH];
    let mut compute = false;
    if records == Some(false) {
        e.control(
            "service_grant_withdraw",
            json!({"serviceId": "choreograph"}),
        )
        .await?;
    }
    if compute_installed {
        say(
            json_out,
            if keep {
                "3. Starting Sophia Compute, keeping run records (you allowed it) …"
            } else {
                "3. Starting Sophia Compute, without run records …"
            },
        );
        let started = match enable(
            &e,
            "choreograph",
            keep.then_some((COMPUTE_GRANT, &graphs[..])),
        )
        .await
        {
            Err(err) if keep && grant_refused(&err) => {
                say(json_out, &format!("   Run records: {NO_RECORDS_ENGINE}."));
                out["runRecordsRefused"] = json!(err.to_string());
                enable(&e, "choreograph", None).await
            }
            r => r,
        };
        if let Err(err) = started {
            say(json_out, &format!("   warning: {err}"));
        }
        match until("Sophia Compute", || async {
            let s = e.status("choreograph").await?;
            needs_owner(&s, "Sophia Compute")?;
            if s["state"] == "unavailable" {
                bail!(
                    "{}",
                    s["reason"]
                        .as_str()
                        .unwrap_or("Sophia Compute is unavailable")
                );
            }
            Ok((s["state"] == "running" && s["health"]["ok"] == json!(true)).then_some(s))
        })
        .await
        {
            Ok(_) => compute = true,
            Err(err) => {
                let w = format!(
                    "Sophia Compute did not start ({err}); chat works without it.\n{}",
                    last_lines(&e.logs("choreograph", 20).await, 20)
                );
                say(json_out, &format!("   warning: {w}"));
                out["computeWarning"] = json!(w);
            }
        }
    } else {
        let w = "Sophia Compute (services/choreograph) is not installed with this engine; chat works without it, and no run records are kept";
        say(json_out, &format!("3. warning: {w}"));
        out["computeWarning"] = json!(w);
    }
    out["compute"] = json!(compute);
    let (records_state, mut records_said) = records_words(&e.settings().await?, &reply);
    if records.is_none() {
        records_said.push_str(
            " (not asked: no terminal; answer with --keep-run-records or --no-run-records)",
        );
    }
    out["runRecords"] =
        json!({"state": records_state, "words": records_said, "asked": records.is_some()});

    // 5. Grapevine, with the consent given above: the grapevine-sessions
    // grant when agent sessions are allowed (or were, and the question was
    // not asked), else the plain grapevine grant, which replaces it.
    let mut sessions_state = "off";
    if consent {
        say(json_out, "4. Starting Grapevine (you allowed it) …");
        let want = sessions.unwrap_or_else(|| sessions_allowed(&settings));
        // The engine records the consent, restarts Grapevine if it changed
        // (a running one holds the token it started with), and starts it.
        let mut grant = if want {
            SESSIONS_GRANT
        } else {
            GRAPEVINE_GRANT
        };
        let mut started = match enable(&e, "grapevine", Some((grant, &graphs[..]))).await {
            Err(err) if want && grant_refused(&err) => {
                say(
                    json_out,
                    &format!("   Agent sessions: {NO_SESSIONS_ENGINE}."),
                );
                out["agentSessionsRefused"] = json!(err.to_string());
                sessions_state = "unavailable";
                grant = GRAPEVINE_GRANT;
                grapevine_ready(&e).await?
            }
            r => {
                if r?.to_string().contains("starts after matrix") {
                    bail!("the chat server is not healthy yet: wait for it, then run this again");
                }
                grapevine_ready(&e).await?
            }
        };
        if !started && grant == SESSIONS_GRANT {
            // This Grapevine does not take the grapevine-sessions grant:
            // the plain grant, said plainly.
            say(
                json_out,
                &format!("   Agent sessions: {NO_SESSIONS_GRAPEVINE}."),
            );
            sessions_state = "grapevine";
            grant = GRAPEVINE_GRANT;
            enable(&e, "grapevine", Some((grant, &graphs[..]))).await?;
            started = grapevine_ready(&e).await?;
        }
        if !started {
            bail!("the consent was not recorded: run this again");
        }
        if want && sessions_state == "off" {
            sessions_state = "on";
        }
        out["grapevine"] = json!({"state": "running", "ready": true, "grant": {"grant": grant, "graphs": [GRAPH]}});
    } else {
        e.control("service_disable", json!({"serviceId": "grapevine"}))
            .await?;
        out["grapevine"] = json!({"state": "stopped", "declined": true});
    }

    // 6. Tell the person, from the chat server's own status.
    let (model_backed, words) = reply_words(&reply, key, compute);
    out["replies"] = json!({"modelBacked": model_backed, "words": words});
    let mut sessions_said = sessions_words(sessions_state);
    if consent && sessions.is_none() {
        sessions_said.push_str(
            " (not asked: no terminal; answer with --allow-agent-sessions or --no-agent-sessions)",
        );
    }
    out["agentSessions"] =
        json!({"state": sessions_state, "words": sessions_said, "asked": sessions.is_some()});
    let (text, info) = tell(&e, &m, consent, &words, &records_said, &sessions_said);
    out["chat"] = info;
    Ok(Outcome::ok(out, text))
}

/// Wait for Grapevine, just enabled with a grant, to be ready. `Ok(false)`: it
/// stopped saying it has not been given its grant (a Grapevine that does
/// not take this grant, or a consent not recorded).
async fn grapevine_ready(e: &Engine) -> anyhow::Result<bool> {
    let ready = until("Grapevine", || async {
        let s = e.status("grapevine").await?;
        needs_owner(&s, "Grapevine")?;
        if s["state"] == "unavailable" {
            bail!(
                "{}",
                s["reason"].as_str().unwrap_or("Grapevine is unavailable")
            );
        }
        let (code, h) = e.get("/services/grapevine/healthz").await?;
        if code == 200 && h["ready"] == json!(true) {
            return Ok(Some(json!(true)));
        }
        // Its last words, when it stopped: the grant it was given is not one
        // it takes (or no consent was recorded).
        if s["state"] == "stopped" {
            let logs = e.logs("grapevine", 5).await;
            if logs
                .iter()
                .any(|l| l.contains("has not been given its grant"))
            {
                return Ok(Some(json!(false)));
            }
        }
        Ok(None)
    })
    .await;
    match ready {
        Ok(v) => Ok(v == json!(true)),
        Err(err) => bail!(
            "Grapevine did not become ready ({err})\n{}",
            last_lines(&e.logs("grapevine", 20).await, 20)
        ),
    }
}

/// Where chat is reachable, as the chat server reports it.
fn reach_words(m: &Value) -> (bool, String) {
    let local = m["client"]["address"] == "127.0.0.1" && m["federationOff"] == json!(true);
    if local {
        (true, "127.0.0.1 only, federation off".into())
    } else {
        (
            false,
            format!(
                "not this computer only: the chat server listens on {} with federation {}",
                m["client"]["address"].as_str().unwrap_or("?"),
                if m["federationOff"] == json!(true) {
                    "off"
                } else {
                    "not off"
                }
            ),
        )
    }
}

/// What the person needs to use chat: never the password.
fn tell(
    e: &Engine,
    m: &Value,
    consent: bool,
    replies: &str,
    records: &str,
    sessions: &str,
) -> (String, Value) {
    let name = m["serverName"].as_str().unwrap_or("?");
    let user = m["ownerUserId"].as_str().unwrap_or("?");
    let client = m["client"]["url"].as_str().unwrap_or("?");
    let agent = format!("@{AGENT_LOCALPART}:{name}");
    let mut t = vec![
        format!("Your chat user is {user}."),
        format!("Its first password is kept in {}, which only you can read. Change it in your Matrix app.", e.services().join("matrix").join("owner.json").display()),
        format!("Point a Matrix app at {client} on this computer."),
    ];
    if m["client"]["stable"] != json!(true) {
        t.push("That port changes at each start of the chat server (no MATRIX_CLIENT_PORT is set); `sophia grapevine setup --client-port <port>` fixes it.".into());
    }
    if consent {
        t.push(format!("In the space Sophia, the room General: mention {agent} to ask the Agent. It answers in a thread."));
        t.push(format!("Replies: {replies}."));
        t.push(format!("Agent sessions: {sessions}."));
    } else {
        t.push("Grapevine is off (you did not allow it): the chat server runs, but nothing answers in it and nothing is written into the graph.".into());
    }
    t.push(format!("Run records: {records}."));
    t.push(format!("The server name {name} is fixed forever."));
    let (local, reach) = reach_words(m);
    t.push(if local {
        "Chat is reachable from this computer only.".to_string()
    } else {
        format!("Chat is {reach}.")
    });
    (
        t.join("\n"),
        json!({"user": user, "client": client, "clientStable": m["client"]["stable"],
               "room": m["roomId"], "space": m["spaceId"], "agent": agent, "serverName": name,
               "homeserver": m["homeserver"], "localOnly": local}),
    )
}

async fn status(a: &super::GrapevineArgs) -> anyhow::Result<Outcome> {
    let e = engine(&a.common, &a.engine).await?;
    require_installed(&e).await?;
    let matrix = e.matrix().await?;
    let mut rows = Vec::new();
    let mut text = Vec::new();
    let mut running = std::collections::BTreeMap::new();
    for (id, label) in [
        ("matrix", "chat server"),
        ("grapevine", "Grapevine"),
        ("choreograph", "Sophia Compute"),
    ] {
        let s = e.status(id).await?;
        let healthy = s["health"]["ok"] == json!(true);
        running.insert(
            id,
            s["state"] == "running" && (healthy || id == "grapevine"),
        );
        let version = match (&matrix, id) {
            (Matrix::Status(m), "matrix") => m["homeserver"]["version"].as_str().map(|v| {
                format!(
                    " ({} {v})",
                    m["homeserver"]["name"].as_str().unwrap_or("homeserver")
                )
            }),
            _ => None,
        };
        text.push(format!(
            "{label:<15} {:<11}{}{}{}",
            s["state"].as_str().unwrap_or("?"),
            if healthy { " healthy" } else { "" },
            version.unwrap_or_default(),
            s["reason"]
                .as_str()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default()
        ));
        rows.push(json!({"service": id, "state": s["state"], "healthy": healthy, "pid": s["pid"], "configured": s["configured"], "reason": s["reason"], "lastError": s["lastError"]}));
    }
    let settings = e.settings().await?;
    let reply = crate::cli_state::data_dir_for_process()
        .and_then(|d| crate::cli_state::note(&d, &e.profile))
        .and_then(|n| n.grapevine_reply)
        .unwrap_or_else(|| "program".into());
    let key = model_key_in(&settings);
    let (model_backed, words) = reply_words(&reply, key, running["choreograph"]);
    let consented = row(&settings, "grapevine")["grant"].is_object();
    let (records_state, records_said) = records_words(&settings, &reply);
    // How Grapevine replies now, as its health says; the consent from the
    // engine's settings.
    let allowed = sessions_allowed(&settings);
    let health = if running["grapevine"] {
        match e.get("/services/grapevine/healthz").await {
            Ok((200, h)) => h,
            _ => Value::Null,
        }
    } else {
        Value::Null
    };
    let conversations = if !consented {
        "none: Grapevine has no consent".to_string()
    } else if health.is_null() {
        "not known while Grapevine is not answering".to_string()
    } else {
        replies_now(&health)
    };
    let mut code = 0;
    let mut out = json!({"home": e.profile.display().to_string(), "services": rows,
        "consent": consented, "modelBacked": model_backed && consented, "replies": words,
        "modelKeySet": key, "runRecords": {"state": records_state, "words": records_said},
        "agentSessions": {"allowed": allowed, "grant": row(&settings, "grapevine")["grant"]["grant"],
            "replies": health.get("replies"), "repliesReason": health.get("replies_reason"),
            "words": conversations},
        "serverName": null, "client": null, "room": null, "space": null, "owner": null,
        "agent": null, "homeserver": null, "localOnly": null});
    let reach = match &matrix {
        Matrix::Status(m) => {
            let name = m["serverName"].as_str().unwrap_or("?");
            let client = m["client"]["url"].as_str().unwrap_or("?");
            let (local, reach) = reach_words(m);
            let reach = format!("{reach} (as the chat server reports it)");
            out["matrixStatus"] = json!("answered");
            out["serverName"] = m["serverName"].clone();
            out["client"] = m["client"]["url"].clone();
            out["clientStable"] = m["client"]["stable"].clone();
            out["homeserver"] = m["homeserver"].clone();
            out["localOnly"] = json!(local);
            if m["provisioned"] == json!(true) {
                out["room"] = m["roomId"].clone();
                out["space"] = m["spaceId"].clone();
                out["owner"] = m["ownerUserId"].clone();
                out["agent"] = json!(format!("@{AGENT_LOCALPART}:{name}"));
                text.push(format!(
                    "room: {} (space Sophia, room General) on {name}, at {client} from a Matrix app on this computer{}",
                    m["roomId"].as_str().unwrap_or("?"),
                    if m["client"]["stable"] == json!(true) { "" } else { " (that port changes at each start: no MATRIX_CLIENT_PORT is set)" }
                ));
                text.push(format!(
                    "owner: {}",
                    m["ownerUserId"].as_str().unwrap_or("?")
                ));
                text.push(format!("ask: mention @{AGENT_LOCALPART}:{name}"));
            } else {
                text.push("room: none yet (the chat server has not finished its first run: `sophia grapevine setup`)".into());
            }
            reach
        }
        Matrix::NotRunning => {
            out["matrixStatus"] = json!("not running");
            text.push("room: not shown while the chat server is not running (`sophia grapevine setup` starts it)".into());
            "not known while the chat server is not running".to_string()
        }
        Matrix::NoRoute(c) if running["matrix"] => {
            out["matrixStatus"] = json!("no status route");
            let said = too_old("status", *c);
            out["error"] = json!(said);
            text.push(said);
            code = 1;
            "not known: this Grapevine does not say".to_string()
        }
        Matrix::NoRoute(_) => {
            out["matrixStatus"] = json!("not answering");
            text.push("room: not shown: the chat server is not answering yet".into());
            "not known while the chat server is not answering".to_string()
        }
    };
    text.push(format!(
        "replies: {}",
        if !consented {
            "none: Grapevine has no consent (`sophia grapevine setup --allow-grapevine`)"
                .to_string()
        } else if model_backed {
            format!("model-backed ({words})")
        } else {
            format!("not model-backed: {words}")
        }
    ));
    text.push(format!("conversations: {conversations}"));
    if consented {
        text.push(format!(
            "agent sessions: {}",
            if allowed {
                "allowed (Grapevine holds the grapevine-sessions grant on the graph `grapevine`)"
            } else {
                "not allowed (the plain grapevine grant; `sophia grapevine setup --allow-agent-sessions` allows them)"
            }
        ));
    }
    text.push(format!("run records: {records_said}"));
    text.push(format!("reach: {reach}"));
    Ok(Outcome::result(code, out, text.join("\n")))
}

async fn off(a: &super::GrapevineArgs) -> anyhow::Result<Outcome> {
    let e = engine(&a.common, &a.engine).await?;
    require_installed(&e).await?;
    let mut stopped = Vec::new();
    // Grapevine first (disabling withdraws its grant), then Compute (its
    // run records' consent withdrawn the same way), then the server: each
    // off at boot and stopped.
    for id in ["grapevine", "choreograph", "matrix"] {
        e.control("service_disable", json!({"serviceId": id}))
            .await?;
        let s = until(&format!("the {id} service to stop"), || async {
            let s = e.status(id).await?;
            Ok((s["state"] != "running" && s["state"] != "restarting").then_some(s))
        })
        .await?;
        stopped.push(json!({"service": id, "state": s["state"]}));
    }
    let records_left = records_kept(&e.settings().await?);
    let p = e.services();
    let stays = [
        (p.join("matrix"), "the homeserver's database, its secrets, owner.json, the configuration"),
        (p.join("grapevine").join("grapevine.sqlite"), "Grapevine's ledger of the conversation"),
        (p.join("choreograph"), "Compute's run journal"),
        (p.clone(), "*.autostart, matrix.env and ../services.env: your settings (services.env holds the model key)"),
    ];
    let mut text = vec![
        "Chat is off: Grapevine (its grant withdrawn, agent sessions with it), Sophia Compute (no run records kept from now on) and the chat server are stopped and will not start with the engine.".to_string(),
        "What stays on disk:".to_string(),
    ];
    if records_left {
        text[0] = "Chat is off, but the engine still records Sophia Compute's consent to keep run records: `sophia grapevine setup --no-run-records` withdraws it.".into();
    }
    let mut kept = Vec::new();
    for (path, what) in &stays {
        if path.exists() {
            text.push(format!("  {}  {what}", path.display()));
            kept.push(json!({"path": path.display().to_string(), "holds": what}));
        }
    }
    text.push(format!(
        "  the graph {GRAPH}  the conversation as testimony, and the run records kept while you allowed them"
    ));
    text.push("`sophia grapevine setup` turns it back on (the server name and the owner are kept). Removing chat entirely means deleting those folders, and with them the conversation history.".into());
    Ok(Outcome::ok(
        json!({"home": e.profile.display().to_string(), "stopped": stopped, "stays": kept, "graph": GRAPH, "runRecordsKept": records_left}),
        text.join("\n"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_key_is_found_by_name_among_the_env_names() {
        let none = json!({"sharedEnv": [], "services": [{"serviceId": "choreograph", "env": []}]});
        assert!(!model_key_in(&none));
        assert!(model_key_in(
            &json!({"sharedEnv": ["OPENROUTER_API_KEY"], "services": []})
        ));
        assert!(model_key_in(
            &json!({"sharedEnv": [], "services": [{"serviceId": "choreograph", "env": ["OPENROUTER_API_KEY"]}]})
        ));
        assert!(!model_key_in(
            &json!({"sharedEnv": [], "services": [{"serviceId": "matrix", "env": ["OPENROUTER_API_KEY"]}]})
        ));
    }

    /// The refusal an engine without the `compute` grant gives (engines from
    /// 50cd76d to before b690fc0), as `control` words it from the JSON-RPC
    /// error's message and `data.reason`.
    #[test]
    fn an_engine_without_the_compute_grant_is_recognised_by_its_refusal() {
        let older = anyhow!(
            "service_enable: choreograph's manifest requests no grant (grant_not_requested)"
        );
        assert!(grant_refused(&older));
        let other = anyhow!("service_enable: choreograph's manifest requests the grapevine grant, not compute (grant_not_requested)");
        assert!(grant_refused(&other));
        assert!(!grant_refused(&anyhow!(
            "the choreograph service did not start: node is missing"
        )));
    }

    #[test]
    fn run_records_are_said_from_the_engines_settings() {
        let with = |grant: Value, requests: Value| json!({"services": [{"serviceId": "choreograph", "configured": true, "grant": grant, "requestsGrant": requests}]});
        let kept = with(
            json!({"grant": "compute", "graphs": ["grapevine"]}),
            json!("compute"),
        );
        assert_eq!(records_words(&kept, "agent").0, "kept");
        assert!(records_words(&kept, "agent").1.contains("never the text"));
        assert!(records_words(&kept, "program")
            .1
            .contains("makes no run records"));
        assert_eq!(
            records_words(&with(Value::Null, json!("compute")), "agent").0,
            "off"
        );
        assert_eq!(
            records_words(&with(Value::Null, Value::Null), "agent").0,
            "unavailable"
        );
        assert!(records_words(&json!({"services": []}), "agent")
            .1
            .contains("not installed"));
    }

    #[test]
    fn how_grapevine_replies_is_said_from_its_health() {
        assert!(
            replies_now(&json!({"replies": "sessions", "replies_reason": "r"}))
                .starts_with("each thread is one continuing conversation (r)")
        );
        assert_eq!(
            replies_now(
                &json!({"replies": "operations", "replies_reason": "Sophia Compute is not running"})
            ),
            "each mention is answered on its own (Sophia Compute is not running)"
        );
        assert!(replies_now(&json!({"ready": true})).contains("does not say"));
        let s = |g: &str| json!({"services": [{"serviceId": "grapevine", "grant": {"grant": g, "graphs": ["grapevine"]}}]});
        assert!(sessions_allowed(&s("grapevine-sessions")));
        assert!(!sessions_allowed(&s("grapevine")));
        assert!(grant_refused(&anyhow!("service_enable: grapevine's manifest requests the grapevine grant, not grapevine-sessions (grant_not_requested)")));
    }

    #[test]
    fn the_reply_is_said_in_words() {
        assert!(reply_words("agent", true, true).0);
        assert!(!reply_words("agent", false, true).0);
        assert!(reply_words("program", true, true).1.contains("program"));
        assert!(reply_words("agent", true, false)
            .1
            .contains("Sophia Compute"));
    }
}
