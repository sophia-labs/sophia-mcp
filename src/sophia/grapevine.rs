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
//! What it touches: the engine's routes (`/api/services/<id>/status|start|
//! stop|logs`, `/services/grapevine/healthz`), and the profile's settings
//! files the engine reads when it starts a service, written in the engine's
//! own formats, owner-only: `services/<id>.autostart` (`on`/`off`),
//! `services/matrix.env` (`MATRIX_SERVER_NAME`, `MATRIX_CLIENT_PORT`) and
//! `services/grapevine.grant.json` (the owner's consent). It never runs
//! `gardend`. It runs Grapevine's own `local-setup` (the owner's act of
//! publishing its reply Operation).
//!
//! Never read or printed: the owner key (sent as a bearer only), the model
//! key (checked by name: `OPENROUTER_API_KEY` in `services.env` or
//! `services/choreograph.env`), the chat owner's password.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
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
    async fn post(&self, path: &str) -> anyhow::Result<(u16, Value)> {
        let r = self
            .req(reqwest::Method::POST, path)
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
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
    async fn start(&self, id: &str) -> anyhow::Result<Value> {
        Ok(self.post(&format!("/api/services/{id}/start")).await?.1)
    }
    async fn stop(&self, id: &str) -> anyhow::Result<Value> {
        Ok(self.post(&format!("/api/services/{id}/stop")).await?.1)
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

/// Write an owner-only file atomically.
fn write_private(path: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension(format!("sophia-{}", std::process::id()));
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o
            .open(&tmp)
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// `services/<id>.autostart`, as `gardend service enable|disable` writes it.
fn set_autostart(e: &Engine, id: &str, on: bool) -> anyhow::Result<()> {
    write_private(
        &e.services().join(format!("{id}.autostart")),
        if on { "on\n" } else { "off\n" },
    )
}

/// Set one KEY=VALUE in an engine settings file, keeping the others.
fn set_env(path: &Path, name: &str, value: &str) -> anyhow::Result<()> {
    let old = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = old
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .filter(|l| l.split('=').next().map(str::trim) != Some(name))
        .map(str::to_string)
        .collect();
    lines.push(format!("{name}={value}"));
    let mut text = String::from(
        "# Settings and secrets gardend gives the matrix service.\n# KEY=VALUE per line; keep it owner-only.\n",
    );
    for l in lines {
        text.push_str(&l);
        text.push('\n');
    }
    write_private(path, &text)
}

/// One setting's value from a settings file, for a setting that is not a
/// secret (a port).
fn env_value(path: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()?.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == name).then(|| v.trim().to_string())
    })
}

/// Is `name` set in a settings file? By name only: the value is not kept.
fn env_has(path: &Path, name: &str) -> bool {
    std::fs::read_to_string(path)
        .map(|t| {
            t.lines().any(|l| {
                l.split_once('=')
                    .is_some_and(|(k, v)| k.trim() == name && !v.trim().is_empty())
            })
        })
        .unwrap_or(false)
}

/// Whether Sophia Compute has a model key, by name only.
pub fn model_key_set(profile: &Path) -> bool {
    env_has(&profile.join("services.env"), MODEL_KEY)
        || env_has(&profile.join("services").join("choreograph.env"), MODEL_KEY)
}

fn server_name_fixed(e: &Engine) -> Option<String> {
    std::fs::read_to_string(e.services().join("matrix").join("server_name"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn client_port(e: &Engine) -> u16 {
    env_value(&e.services().join("matrix.env"), "MATRIX_CLIENT_PORT")
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_CLIENT_PORT)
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
                set_env(
                    &e.services().join("matrix.env"),
                    "MATRIX_SERVER_NAME",
                    &name,
                )?;
            }
            out["nameIsForever"] = json!(NAME_IS_FOREVER);
            name
        }
    };
    if let Some(p) = a.client_port {
        set_env(
            &e.services().join("matrix.env"),
            "MATRIX_CLIENT_PORT",
            &p.to_string(),
        )?;
    }
    let port = client_port(&e);

    // 1. The chat server.
    say(json_out, "1. Starting the chat server …");
    set_autostart(&e, "matrix", true)?;
    e.start("matrix").await?;
    let provisioned = e.services().join("matrix").join("provisioned.json");
    let st = until("the chat server", || async {
        let s = e.status("matrix").await?;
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
    let key = model_key_set(&e.profile);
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
        set_autostart(&e, "choreograph", true)?;
        e.start("choreograph").await?;
        match until("Sophia Compute", || async {
            let s = e.status("choreograph").await?;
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
    let grant = e.services().join("grapevine.grant.json");
    if consent {
        say(json_out, "4. Starting Grapevine (you allowed it) …");
        let was = e.status("grapevine").await?;
        write_private(
            &grant,
            &format!("{}\n", json!({"grant": "grapevine", "graphs": [GRAPH]})),
        )?;
        set_autostart(&e, "grapevine", true)?;
        if was["state"] == "running" || was["state"] == "restarting" {
            // A running Grapevine holds the token it started with.
            e.stop("grapevine").await?;
        }
        let started = e.start("grapevine").await?;
        if started.to_string().contains("starts after matrix") {
            bail!("the chat server is not healthy yet: wait for it, then run this again");
        }
        let ready = until("Grapevine", || async {
            let s = e.status("grapevine").await?;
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
        set_autostart(&e, "grapevine", false)?;
        let _ = std::fs::remove_file(&grant);
        e.stop("grapevine").await?;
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
    let owner: Value = std::fs::read(e.services().join("matrix").join("owner.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let prov: Value = std::fs::read(e.services().join("matrix").join("provisioned.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let user = owner["user_id"].as_str().unwrap_or("?").to_string();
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

/// The homeserver's configuration says 127.0.0.1 only and no federation
/// (read for those lines alone: the file holds secrets).
fn local_only(e: &Engine) -> Option<bool> {
    let t = std::fs::read_to_string(e.services().join("matrix").join("tuwunel.toml")).ok()?;
    let mut addr_ok = None;
    let mut fed_off = None;
    let mut section = String::new();
    for l in t.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            section = l.to_string();
        } else if section == "[global.http.listen]" && l.starts_with("address") {
            addr_ok = Some(l.replace(' ', "") == "address=[\"127.0.0.1\"]");
        } else if section == "[global.federation]" && l.starts_with("enable") {
            fed_off = Some(l.replace(' ', "") == "enable=false");
        }
    }
    Some(addr_ok? && fed_off?)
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
    let port = client_port(&e);
    let prov: Value = std::fs::read(e.services().join("matrix").join("provisioned.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null);
    let reply = crate::cli_state::data_dir_for_process()
        .and_then(|d| crate::cli_state::note(&d, &e.profile))
        .and_then(|n| n.grapevine_reply)
        .unwrap_or_else(|| "program".into());
    let key = model_key_set(&e.profile);
    let (model_backed, words) = reply_words(&reply, key, running["choreograph"]);
    let client = format!("http://127.0.0.1:{port}");
    let consented = e.services().join("grapevine.grant.json").is_file();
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
    let lo = local_only(&e);
    if let Some(lo) = lo {
        text.push(format!(
            "reach: {}",
            if lo {
                "127.0.0.1 only, federation off"
            } else {
                "NOT local-only: check the chat server's configuration"
            }
        ));
    }
    Ok(Outcome::ok(
        json!({"home": e.profile.display().to_string(), "services": rows, "serverName": name,
               "client": client, "room": prov["room_id"], "space": prov["space_id"],
               "agent": name.as_ref().map(|n| format!("@{AGENT_LOCALPART}:{n}")),
               "consent": consented, "modelBacked": model_backed && consented, "replies": words,
               "modelKeySet": key, "localOnly": lo}),
        text.join("\n"),
    ))
}

async fn off(a: &super::GrapevineArgs) -> anyhow::Result<Outcome> {
    let e = engine(&a.common, &a.engine).await?;
    require_installed(&e).await?;
    let mut stopped = Vec::new();
    // Grapevine first (it also loses its grant), then Compute, then the server.
    let _ = std::fs::remove_file(e.services().join("grapevine.grant.json"));
    for id in ["grapevine", "choreograph", "matrix"] {
        set_autostart(&e, id, false)?;
        e.stop(id).await?;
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
    fn settings_are_set_by_name_and_keys_checked_by_name_only() {
        let d = std::env::temp_dir().join(format!("sophia-gv-{}", std::process::id()));
        std::fs::create_dir_all(d.join("services")).unwrap();
        let env = d.join("services").join("matrix.env");
        set_env(&env, "MATRIX_CLIENT_PORT", "8010").unwrap();
        set_env(&env, "MATRIX_SERVER_NAME", "chat.example").unwrap();
        set_env(&env, "MATRIX_CLIENT_PORT", "8011").unwrap();
        assert_eq!(
            env_value(&env, "MATRIX_CLIENT_PORT").as_deref(),
            Some("8011")
        );
        assert_eq!(
            env_value(&env, "MATRIX_SERVER_NAME").as_deref(),
            Some("chat.example")
        );
        assert!(!model_key_set(&d));
        std::fs::write(
            d.join("services.env"),
            "# x\nOPENROUTER_API_KEY=sk-not-real\n",
        )
        .unwrap();
        assert!(model_key_set(&d));
        let _ = std::fs::remove_dir_all(&d);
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
