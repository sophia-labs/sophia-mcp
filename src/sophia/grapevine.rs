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
//! from 50cd76d): `service_enable` (start at boot, consent recorded or
//! withdrawn, started), `service_disable`, `service_env_set`
//! (`MATRIX_SERVER_NAME`, `MATRIX_CLIENT_PORT`), `service_settings` (names,
//! never values); and the service routes (`/api/services/<id>/status|logs`,
//! `/services/grapevine/healthz`). It writes no file of the engine's and
//! never runs `gardend`; on an engine without those calls it refuses. It
//! runs Grapevine's own `local-setup` (the owner's act of publishing its
//! reply Operation). Of the homeserver's files it reads `owner.json` (the
//! `user_id` alone: who the person is, and the server name it carries) and
//! `provisioned.json` (whether the first run finished, and its room): the
//! engine names neither anywhere else.
//!
//! Never read or printed: the owner key (sent as a bearer only), the model
//! key (checked by name: `OPENROUTER_API_KEY` in `services.env` or
//! `services/choreograph.env`), the chat owner's password.

use std::io::{BufRead, IsTerminal};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

use super::{doors, Coded, Outcome, EXIT_NOT_OFFERED};

pub const GRAPH: &str = "grapevine";
pub const DEFAULT_SERVER_NAME: &str = "sophia.localhost";
pub const DEFAULT_CLIENT_PORT: u16 = 8008;
pub const AGENT_LOCALPART: &str = "_grapevine_sophia";
pub const MODEL_KEY: &str = "OPENROUTER_API_KEY";
pub const CONSENT_QUESTION: &str =
    "Grapevine will write the chat into the graph `grapevine` and ask its Agents to answer. Allow?";
pub const NAME_IS_FOREVER: &str = "The chat server's name is fixed forever at the first start.";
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

/// The chat owner from `owner.json` (its `user_id` alone): the one file of
/// the homeserver's this reads, for who the person is and the server name.
fn owner_user(e: &Engine) -> Option<String> {
    let v: Value = serde_json::from_slice(
        &std::fs::read(e.services().join("matrix").join("owner.json")).ok()?,
    )
    .ok()?;
    v["user_id"].as_str().map(str::to_string)
}

/// The server name, once fixed (the owner's id carries it).
fn server_name_fixed(e: &Engine) -> Option<String> {
    owner_user(e).and_then(|u| u.split_once(':').map(|(_, n)| n.to_string()))
}

/// The port the chat server listens on for Matrix apps: the one sophia set
/// (remembered), else the default; the engine lists settings by name only.
fn client_port(e: &Engine, settings: &Value) -> (u16, bool) {
    let set = settings["services"].as_array().is_some_and(|a| {
        a.iter().any(|s| {
            s["serviceId"] == "matrix"
                && s["env"]
                    .as_array()
                    .is_some_and(|n| n.iter().any(|x| x == "MATRIX_CLIENT_PORT"))
        })
    });
    let noted = crate::cli_state::data_dir_for_process()
        .and_then(|d| crate::cli_state::note(&d, &e.profile))
        .and_then(|n| n.grapevine_client_port);
    match (set, noted) {
        (true, Some(p)) => (p, true),
        (true, None) => (DEFAULT_CLIENT_PORT, false),
        (false, _) => (DEFAULT_CLIENT_PORT, true),
    }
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

/// `service_enable`: on at boot, consent recorded (or an earlier one
/// withdrawn when `grant` is None), a needs-owner state cleared, started.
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
    // Consent first, in words, before anything starts.
    let consent = if a.allow {
        true
    } else if a.decline {
        false
    } else if std::io::stdin().is_terminal() {
        eprint!("{CONSENT_QUESTION} [y/N] ");
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    } else {
        return Ok(Outcome::result(
            2,
            json!({"question": CONSENT_QUESTION, "answer": ["--allow-grapevine", "--no-grapevine"]}),
            format!("{CONSENT_QUESTION}\nAnswer with --allow-grapevine or --no-grapevine (nothing was changed)."),
        ));
    };
    let e = engine(&a.common, &a.engine).await?;
    let (_, _, compute_installed) = require_installed(&e).await?;
    let mut out = json!({"home": e.profile.display().to_string(), "consent": consent});

    // 0. The permanent name, said before the first start.
    let name = match server_name_fixed(&e) {
        Some(fixed) => {
            if let Some(asked) = &a.server_name {
                if asked != &fixed {
                    bail!("the chat server's name is already {fixed}, fixed forever at its first start; it cannot become {asked}");
                }
            }
            say(
                json_out,
                &format!("Chat server name: {fixed} (fixed at its first start)."),
            );
            fixed
        }
        None => {
            let name = a
                .server_name
                .clone()
                .unwrap_or_else(|| DEFAULT_SERVER_NAME.into());
            if name.is_empty() || name.contains(char::is_whitespace) {
                bail!("{name:?} is not a server name");
            }
            say(json_out, &format!("{NAME_IS_FOREVER} It will be {name}. (Choose another with --server-name before the first start.)"));
            if a.server_name.is_some() {
                e.control(
                    "service_env_set",
                    json!({"serviceId": "matrix", "name": "MATRIX_SERVER_NAME", "value": name}),
                )
                .await?;
            }
            out["nameIsForever"] = json!(NAME_IS_FOREVER);
            name
        }
    };
    if let Some(p) = a.client_port {
        e.control(
            "service_env_set",
            json!({"serviceId": "matrix", "name": "MATRIX_CLIENT_PORT", "value": p.to_string()}),
        )
        .await?;
        if let Some(d) = crate::cli_state::data_dir_for_process() {
            crate::cli_state::update_note(&d, &e.profile, |n| n.grapevine_client_port = Some(p));
        }
    }
    let port = client_port(&e, &e.settings().await?).0;

    // 1. The chat server.
    say(json_out, "1. Starting the chat server …");
    enable(&e, "matrix", None).await?;
    let provisioned = e.services().join("matrix").join("provisioned.json");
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
        let healthy = s["state"] == "running" && s["health"]["ok"] == json!(true);
        Ok((healthy && provisioned.is_file()).then_some(s))
    })
    .await
    .map_err(|err| anyhow!("{err}"));
    let st = match st {
        Ok(s) => s,
        Err(err) => {
            let s = e.status("matrix").await.unwrap_or(Value::Null);
            let logs = last_lines(&e.logs("matrix", 20).await, 20);
            let lead = match s["state"].as_str() {
                Some("restarting") | Some("error") => "The chat server keeps stopping".to_string(),
                Some("running") if !provisioned.is_file() => {
                    "The chat server started but did not finish its first run".to_string()
                }
                _ => format!("The chat server did not start: {err}"),
            };
            bail!("{lead}\n{logs}");
        }
    };
    out["matrix"] = json!({"state": st["state"], "healthy": true});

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

    // 4. Sophia Compute: a warning when it does not run.
    let mut compute = false;
    if compute_installed {
        say(json_out, "3. Starting Sophia Compute …");
        if let Err(err) = enable(&e, "choreograph", None).await {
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
        let w = "Sophia Compute (services/choreograph) is not installed with this engine; chat works without it";
        say(json_out, &format!("3. warning: {w}"));
        out["computeWarning"] = json!(w);
    }
    out["compute"] = json!(compute);

    // 5. Grapevine, with the consent given above.
    if consent {
        say(json_out, "4. Starting Grapevine (you allowed it) …");
        // The engine records the consent, restarts Grapevine if it changed
        // (a running one holds the token it started with), and starts it.
        let started = enable(&e, "grapevine", Some(("grapevine", &[GRAPH]))).await?;
        if started.to_string().contains("starts after matrix") {
            bail!("the chat server is not healthy yet: wait for it, then run this again");
        }
        let ready = until("Grapevine", || async {
            let s = e.status("grapevine").await?;
            needs_owner(&s, "Grapevine")?;
            if s["state"] == "unavailable" {
                bail!(
                    "{}",
                    s["reason"].as_str().unwrap_or("Grapevine is unavailable")
                );
            }
            if s["state"] == "stopped"
                && e.logs("grapevine", 50)
                    .await
                    .iter()
                    .any(|l| l.contains("has not been given its grant"))
            {
                bail!("the consent was not recorded: run this again");
            }
            let (code, h) = e.get("/services/grapevine/healthz").await?;
            Ok((code == 200 && h["ready"] == json!(true)).then_some(h))
        })
        .await;
        if let Err(err) = ready {
            bail!(
                "Grapevine did not become ready ({err})\n{}",
                last_lines(&e.logs("grapevine", 20).await, 20)
            );
        }
        out["grapevine"] = json!({"state": "running", "ready": true, "grant": {"grant": "grapevine", "graphs": [GRAPH]}});
    } else {
        e.control("service_disable", json!({"serviceId": "grapevine"}))
            .await?;
        out["grapevine"] = json!({"state": "stopped", "declined": true});
    }

    // 6. Tell the person.
    let (model_backed, words) = reply_words(&reply, key, compute);
    out["replies"] = json!({"modelBacked": model_backed, "words": words});
    let (text, info) = tell(&e, &name, port, consent, &words);
    out["chat"] = info;
    Ok(Outcome::ok(out, text))
}

/// What the person needs to use chat: never the password.
fn tell(e: &Engine, name: &str, port: u16, consent: bool, replies: &str) -> (String, Value) {
    // provisioned.json: the room the first run made; the engine names it
    // nowhere else.
    let prov: Value = std::fs::read(e.services().join("matrix").join("provisioned.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let user = owner_user(e).unwrap_or_else(|| "?".into());
    let agent = format!("@{AGENT_LOCALPART}:{name}");
    let client = format!("http://127.0.0.1:{port}");
    let mut t = vec![
        format!("Your chat user is {user}."),
        format!("Its first password is kept in {}, which only you can read. Change it in your Matrix app.", e.services().join("matrix").join("owner.json").display()),
        format!("Point a Matrix app at {client} on this computer."),
    ];
    if consent {
        t.push(format!("In the space Sophia, the room General: mention {agent} to ask the Agent. It answers in a thread."));
        t.push(format!("Replies: {replies}."));
    } else {
        t.push("Grapevine is off (you did not allow it): the chat server runs, but nothing answers in it and nothing is written into the graph.".into());
    }
    t.push(format!("The server name {name} is fixed forever."));
    t.push("Chat is reachable from this computer only.".into());
    (
        t.join("\n"),
        json!({"user": user, "client": client, "room": prov["room_id"], "space": prov["space_id"],
               "agent": agent, "serverName": name}),
    )
}

async fn status(a: &super::GrapevineArgs) -> anyhow::Result<Outcome> {
    let e = engine(&a.common, &a.engine).await?;
    require_installed(&e).await?;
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
        text.push(format!(
            "{label:<15} {:<11}{}{}",
            s["state"].as_str().unwrap_or("?"),
            if healthy { " healthy" } else { "" },
            s["reason"]
                .as_str()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default()
        ));
        rows.push(json!({"service": id, "state": s["state"], "healthy": healthy, "pid": s["pid"], "configured": s["configured"], "reason": s["reason"], "lastError": s["lastError"]}));
    }
    let name = server_name_fixed(&e);
    let settings = e.settings().await?;
    let (port, port_known) = client_port(&e, &settings);
    let prov: Value = std::fs::read(e.services().join("matrix").join("provisioned.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let reply = crate::cli_state::data_dir_for_process()
        .and_then(|d| crate::cli_state::note(&d, &e.profile))
        .and_then(|n| n.grapevine_reply)
        .unwrap_or_else(|| "program".into());
    let key = model_key_in(&settings);
    let (model_backed, words) = reply_words(&reply, key, running["choreograph"]);
    let client = if port_known {
        format!("http://127.0.0.1:{port}")
    } else {
        "http://127.0.0.1:<the MATRIX_CLIENT_PORT you set>".to_string()
    };
    let consented = settings["services"].as_array().is_some_and(|a| {
        a.iter()
            .any(|s| s["serviceId"] == "grapevine" && s["grant"].is_object())
    });
    match (&name, prov["room_id"].as_str()) {
        (Some(n), Some(room)) => {
            text.push(format!("room: {room} (space Sophia, room General) on {n}, at {client} from a Matrix app on this computer"));
            text.push(format!("ask: mention @{AGENT_LOCALPART}:{n}"));
        }
        _ => text.push(
            "room: none yet (the chat server has not had its first run: `sophia grapevine setup`)"
                .into(),
        ),
    }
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
    text.push("reach: 127.0.0.1 only, federation off (as the chat service configures it)".into());
    Ok(Outcome::ok(
        json!({"home": e.profile.display().to_string(), "services": rows, "serverName": name,
               "client": client, "room": prov["room_id"], "space": prov["space_id"],
               "agent": name.as_ref().map(|n| format!("@{AGENT_LOCALPART}:{n}")),
               "consent": consented, "modelBacked": model_backed && consented, "replies": words,
               "modelKeySet": key, "localOnly": true}),
        text.join("\n"),
    ))
}

async fn off(a: &super::GrapevineArgs) -> anyhow::Result<Outcome> {
    let e = engine(&a.common, &a.engine).await?;
    require_installed(&e).await?;
    let mut stopped = Vec::new();
    // Grapevine first (disabling withdraws its grant), then Compute, then
    // the server: each off at boot and stopped.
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
    let p = e.services();
    let stays = [
        (p.join("matrix"), "the homeserver's database, its secrets, owner.json, the configuration"),
        (p.join("grapevine").join("grapevine.sqlite"), "Grapevine's ledger of the conversation"),
        (p.join("choreograph"), "Compute's run journal"),
        (p.clone(), "*.autostart, matrix.env and ../services.env: your settings (services.env holds the model key)"),
    ];
    let mut text = vec!["Chat is off: Grapevine (its grant withdrawn), Sophia Compute and the chat server are stopped and will not start with the engine.".to_string(), "What stays on disk:".to_string()];
    let mut kept = Vec::new();
    for (path, what) in &stays {
        if path.exists() {
            text.push(format!("  {}  {what}", path.display()));
            kept.push(json!({"path": path.display().to_string(), "holds": what}));
        }
    }
    text.push(format!(
        "  the graph {GRAPH}  the conversation as testimony"
    ));
    text.push("`sophia grapevine setup` turns it back on (the server name and the owner are kept). Removing chat entirely means deleting those folders, and with them the conversation history.".into());
    Ok(Outcome::ok(
        json!({"home": e.profile.display().to_string(), "stopped": stopped, "stays": kept, "graph": GRAPH}),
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
