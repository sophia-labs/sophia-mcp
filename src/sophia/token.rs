//! `sophia token new|ls|revoke`: a thin layer over the engine binary's own
//! `gardend token create|list|revoke`, which work on the home's token store
//! whether or not an engine is running (a running engine reads the store on
//! every request).
//!
//! Roles map to today's engine grants, and the mapping is printed:
//! viewer -> read-only, editor -> member, owner -> session-all.
//! Known gap: a read-only token cannot call MCP tools on today's engine
//! (HTTP 403, missing scope `mcp.tools.call`); `new --role viewer` says so.
//!
//! `--graph` and `--expires` pass to `gardend token create` when its help
//! shows them (else exit 3: this engine cannot limit a token). With
//! `--door <door>` other than `local`, the three verbs go through that
//! door's `/me/api-keys` (POST mints, GET lists without secrets, DELETE
//! revokes): 404 there is exit 3, not offered; 403 is exit 4, refused.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

use super::doors::{self, Connected};
use super::travel::check;
use super::{
    home_json, Coded, Engine, Outcome, Role, TokenCommon, TokenNewArgs, TokenVerb, EXIT_NOT_OFFERED,
};
use crate::backend::local::locate_gardend;

pub const VIEWER_GAP: &str = "a viewer (read-only) token cannot call MCP tools on today's engine (HTTP 403, missing scope mcp.tools.call); use --role editor for an agent";

impl Role {
    pub fn grant(self) -> &'static str {
        match self {
            Role::Viewer => "read-only",
            Role::Editor => "member",
            Role::Owner => "session-all",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Editor => "editor",
            Role::Owner => "owner",
        }
    }
}

/// The role a grant stands for, if it is one of the three.
pub fn role_of_grant(grant: &str) -> Option<&'static str> {
    match grant {
        "read-only" => Some("viewer"),
        "member" => Some("editor"),
        "session-all" => Some("owner"),
        _ => None,
    }
}

/// The engine binary and the profile flag its `token` verbs take: newer
/// engines take `--profile <dir>`; older ones take `--profile-dir <dir>` and
/// read `--profile` as a GRANT, so the flag is chosen from the verb's own
/// help, never by trial.
pub struct TokenTool {
    pub bin: PathBuf,
    pub profile_flag: &'static str,
    /// `create` takes `--graph` and `--expires <duration>`.
    pub limits: bool,
}

/// What limits a new token: graphs and a lifetime (`--expires` wins over
/// `--days`; clap keeps them apart).
#[derive(Debug, Clone, Default)]
pub struct Limits {
    pub graphs: Vec<String>,
    pub expires: Option<String>,
    pub days: Option<u32>,
}

impl Limits {
    fn is_new(&self) -> bool {
        !self.graphs.is_empty() || self.expires.is_some()
    }
}

impl TokenTool {
    pub fn find(garden_bin: Option<&Path>) -> anyhow::Result<Self> {
        let bin = locate_gardend(garden_bin).ok_or_else(|| {
            anyhow!("no gardend found; run `sophia up` (it fetches one) or pass --garden-bin")
        })?;
        let help = Command::new(&bin)
            .args(["token", "create", "--help"])
            .stdin(std::process::Stdio::null())
            .output()
            .with_context(|| format!("running {} token create --help", bin.display()))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&help.stdout),
            String::from_utf8_lossy(&help.stderr)
        );
        Ok(TokenTool {
            bin,
            profile_flag: profile_flag_from_help(&text),
            limits: limits_from_help(&text),
        })
    }

    fn run(&self, home: &Path, args: &[&str]) -> anyhow::Result<std::process::Output> {
        let out = Command::new(&self.bin)
            .arg("token")
            .args(args)
            .arg(self.profile_flag)
            .arg(home)
            .stdin(std::process::Stdio::null())
            .output()
            .with_context(|| format!("running {} token", self.bin.display()))?;
        if !out.status.success() {
            bail!(
                "gardend token {} failed: {}",
                args.first().copied().unwrap_or(""),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out)
    }

    /// `gardend token create`; returns the engine's JSON (`token`, `record`).
    pub fn create(
        &self,
        home: &Path,
        label: &str,
        role: Role,
        limits: &Limits,
    ) -> anyhow::Result<Value> {
        if limits.is_new() && !self.limits {
            return Err(Coded::new(
                EXIT_NOT_OFFERED,
                format!(
                    "the engine {} cannot limit a token (its `token create` takes no --graph or --expires); use --days, or a newer engine",
                    self.bin.display()
                ),
            )
            .into());
        }
        let days = limits.days.map(|d| d.to_string());
        let mut args = vec![
            "create",
            "--label",
            label,
            "--grant",
            role.grant(),
            "--json",
        ];
        if let Some(e) = &limits.expires {
            args.extend(["--expires", e.as_str()]);
        } else if let Some(d) = &days {
            args.extend(["--expires-days", d.as_str()]);
        }
        for g in &limits.graphs {
            args.extend(["--graph", g.as_str()]);
        }
        let out = self.run(home, &args)?;
        serde_json::from_slice(&out.stdout).context("reading gardend token create --json")
    }

    pub fn list(&self, home: &Path) -> anyhow::Result<Value> {
        let out = self.run(home, &["list", "--json"])?;
        serde_json::from_slice(&out.stdout).context("reading gardend token list --json")
    }

    pub fn revoke(&self, home: &Path, id: &str) -> anyhow::Result<String> {
        let out = self.run(home, &["revoke", id])?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

/// `--profile` when the help shows `[--profile <dir>]`, else `--profile-dir`.
pub fn profile_flag_from_help(help: &str) -> &'static str {
    if help.contains("[--profile <dir>]") {
        "--profile"
    } else {
        "--profile-dir"
    }
}

/// True when `token create --help` shows `--graph` and `--expires <...>`.
pub fn limits_from_help(help: &str) -> bool {
    help.contains("[--graph <id>]") && help.contains("--expires <")
}

/// The home must exist already: tokens belong to a profile the engine made.
pub fn existing_home(common: &super::Common) -> anyhow::Result<sophia_home::Resolved> {
    let home = common.resolved()?;
    if !home.dir.is_dir() {
        bail!(
            "there is no Sophia home at {} yet; run `sophia up` first",
            home.dir.display()
        );
    }
    Ok(home)
}

/// A token record as shown: never a secret (the store holds none).
pub fn record_view(r: &Value) -> Value {
    let grant = r
        .get("grantProfileId")
        .and_then(Value::as_str)
        .unwrap_or("");
    json!({
        "tokenId": r.get("tokenId"),
        "label": r.get("label"),
        "role": role_of_grant(grant),
        "grant": grant,
        "graphs": r.get("graphs"),
        "createdAt": r.get("createdAt"),
        "expiresAt": r.get("expiresAt"),
        "revokedAt": r.get("revokedAt"),
        "active": r.get("active"),
    })
}

/// Mint a token; returns (the secret, the record view).
pub fn mint(
    common: &TokenCommon,
    label: &str,
    role: Role,
    limits: &Limits,
) -> anyhow::Result<(sophia_home::Resolved, String, Value)> {
    let home = existing_home(&common.common)?;
    let tool = TokenTool::find(common.garden_bin.as_deref())?;
    let created = tool.create(&home.dir, label, role, limits)?;
    let secret = created
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("gardend token create returned no token"))?
        .to_string();
    let view = record_view(created.get("record").unwrap_or(&Value::Null));
    Ok((home, secret, view))
}

pub async fn run(t: &TokenVerb) -> anyhow::Result<Outcome> {
    if let Some(c) = remote_door(t).await? {
        return through_door(t, &c).await;
    }
    match t {
        TokenVerb::New(a) => new(a),
        TokenVerb::Ls(a) => {
            let c = &a.token;
            let home = existing_home(&c.common)?;
            let tool = TokenTool::find(c.garden_bin.as_deref())?;
            let list = tool.list(&home.dir)?;
            let rows: Vec<Value> = list
                .as_array()
                .map(|a| a.iter().map(record_view).collect())
                .unwrap_or_default();
            let mut out = home_json(&home);
            out["tokens"] = json!(rows);
            Ok(Outcome::ok(out, rows_text(&rows)))
        }
        TokenVerb::Revoke(a) => {
            let home = existing_home(&a.token.common)?;
            let tool = TokenTool::find(a.token.garden_bin.as_deref())?;
            let said = tool.revoke(&home.dir, &a.id)?;
            let mut out = home_json(&home);
            out["revoked"] = json!(a.id);
            Ok(Outcome::ok(
                out,
                if said.is_empty() {
                    format!("Revoked {}.", a.id)
                } else {
                    said
                },
            ))
        }
    }
}

fn rows_text(rows: &[Value]) -> String {
    let mut text = String::new();
    for r in rows {
        let graphs = r["graphs"]
            .as_array()
            .map(|g| {
                let ids: Vec<&str> = g.iter().filter_map(Value::as_str).collect();
                format!("  graphs {}", ids.join(","))
            })
            .unwrap_or_default();
        text.push_str(&format!(
            "{}  {:<20} {:<7} ({}){graphs}{}\n",
            r["tokenId"].as_str().unwrap_or("?"),
            r["label"].as_str().unwrap_or(""),
            r["role"].as_str().unwrap_or("-"),
            r["grant"].as_str().unwrap_or(""),
            if r["active"] == json!(true) {
                ""
            } else {
                "  inactive"
            },
        ));
    }
    if rows.is_empty() {
        text.push_str("No tokens.");
    }
    text.trim_end().to_string()
}

/// The door a token verb names with `--door`, when it is not `local`.
/// Without `--door` the verbs work on the local home, as they always have
/// (SOPHIA_DOOR and `sophia door use` do not move them).
async fn remote_door(t: &TokenVerb) -> anyhow::Result<Option<Connected>> {
    let (flag, common) = match t {
        TokenVerb::New(a) => (a.door.as_deref(), &a.token),
        TokenVerb::Ls(a) => (a.door.as_deref(), &a.token),
        TokenVerb::Revoke(a) => (a.door.as_deref(), &a.token),
    };
    let Some(flag) = flag else { return Ok(None) };
    let dir = doors::config_dir_for_process()?;
    let door = doors::resolve(Some(flag), &sophia_home::process_env, &dir)?;
    if door.url.is_none() {
        return Ok(None);
    }
    let home = common.common.resolved()?;
    let engine = Engine {
        garden_bin: common.garden_bin.clone(),
        local_port: None,
        local_health_timeout: 30,
    };
    Ok(Some(doors::connect(door, &engine, &home.dir).await?))
}

/// A `/me/api-keys` row as `ls` shows a token: never a secret.
pub fn key_view(r: &Value) -> Value {
    let mut v = record_view(&json!({
        "tokenId": r.get("id"),
        "label": r.get("label"),
        "grantProfileId": r.get("grant"),
        "graphs": r.get("graphs"),
        "createdAt": r.get("createdAt"),
        "expiresAt": r.get("expiresAt"),
        "revokedAt": r.get("revokedAt"),
        "active": r.get("active"),
    }));
    if v["graphs"].is_null() {
        v["graphs"] = Value::Null;
    }
    v
}

fn door_out(c: &Connected) -> Value {
    json!({"door": c.door.name, "base": c.base})
}

async fn through_door(t: &TokenVerb, c: &Connected) -> anyhow::Result<Outcome> {
    let url = format!("{}/me/api-keys", c.base);
    let http = c.http_client(Duration::from_secs(60))?;
    let list = || async {
        let resp = http
            .get(&url)
            .bearer_auth(c.token())
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let body = check(resp, "api keys").await?;
        anyhow::Ok(body["keys"].as_array().cloned().unwrap_or_default())
    };
    let mut out = door_out(c);
    match t {
        TokenVerb::New(a) => {
            let mut body = json!({"label": a.label, "grant": a.role.grant()});
            if !a.graphs.is_empty() {
                body["graphs"] = json!(a.graphs);
            }
            match (&a.expires, a.days) {
                (Some(e), _) => body["expires"] = json!(e),
                (None, Some(d)) => body["expires"] = json!(format!("{d}d")),
                (None, None) => {}
            }
            let resp = http
                .post(&url)
                .bearer_auth(c.token())
                .json(&body)
                .send()
                .await
                .with_context(|| format!("POST {url}"))?;
            let row = check(resp, "api keys").await?;
            let secret = row["secret"]
                .as_str()
                .ok_or_else(|| anyhow!("the door minted no secret: {}", key_view(&row)))?
                .to_string();
            let view = key_view(&row);
            out["token"] = json!(secret);
            out["record"] = view.clone();
            out["role"] = json!(a.role.name());
            out["grant"] = json!(a.role.grant());
            let text = format!(
                "Token for {:?} at {}: role {} (grant {}), id {}, expires {}.\n  {secret}\nIt is shown once; the door keeps only its hash.",
                a.label,
                c.door.name,
                a.role.name(),
                a.role.grant(),
                view["tokenId"].as_str().unwrap_or("?"),
                view["expiresAt"].as_str().unwrap_or("?"),
            );
            Ok(Outcome::ok(out, text))
        }
        TokenVerb::Ls(_) => {
            let rows: Vec<Value> = list().await?.iter().map(key_view).collect();
            out["tokens"] = json!(rows);
            Ok(Outcome::ok(out, rows_text(&rows)))
        }
        TokenVerb::Revoke(a) => {
            // The door takes a whole id; `ls` shows whole ids, and a unique
            // prefix is resolved here, as the engine does locally.
            let keys = list().await?;
            let hits: Vec<&str> = keys
                .iter()
                .filter_map(|k| k["id"].as_str())
                .filter(|id| id.starts_with(a.id.as_str()))
                .collect();
            let id = match hits.as_slice() {
                [one] => one.to_string(),
                [] => bail!("the door {} has no api key {:?}", c.door.name, a.id),
                many => bail!(
                    "{:?} names {} keys at {}; give more of the id",
                    a.id,
                    many.len(),
                    c.door.name
                ),
            };
            let del = format!("{url}/{}", doors::segment(&id));
            let resp = http
                .delete(&del)
                .bearer_auth(c.token())
                .send()
                .await
                .with_context(|| format!("DELETE {del}"))?;
            let row = check(resp, "api keys").await?;
            out["revoked"] = json!(id);
            out["record"] = key_view(&row);
            Ok(Outcome::ok(
                out,
                format!("Revoked {id} at {}.", c.door.name),
            ))
        }
    }
}

fn new(a: &TokenNewArgs) -> anyhow::Result<Outcome> {
    let limits = Limits {
        graphs: a.graphs.clone(),
        expires: a.expires.clone(),
        days: a.days,
    };
    let (home, secret, view) = mint(&a.token, &a.label, a.role, &limits)?;
    let mut out = home_json(&home);
    out["token"] = json!(secret);
    out["record"] = view.clone();
    out["role"] = json!(a.role.name());
    out["grant"] = json!(a.role.grant());
    let mut text = format!(
        "Token for {:?}: role {} (engine grant {}), id {}, expires {}.\n  {secret}\nIt is shown once; the home keeps only its hash.",
        a.label,
        a.role.name(),
        a.role.grant(),
        view["tokenId"].as_str().unwrap_or("?"),
        view["expiresAt"].as_str().unwrap_or("?"),
    );
    if a.role == Role::Viewer {
        out["warning"] = json!(VIEWER_GAP);
        eprintln!("warning: {VIEWER_GAP}");
        text.push_str(&format!("\nwarning: {VIEWER_GAP}"));
    }
    Ok(Outcome::ok(out, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_map_to_todays_grants_and_back() {
        for (role, grant, name) in [
            (Role::Viewer, "read-only", "viewer"),
            (Role::Editor, "member", "editor"),
            (Role::Owner, "session-all", "owner"),
        ] {
            assert_eq!(role.grant(), grant);
            assert_eq!(role_of_grant(grant), Some(name));
        }
        assert_eq!(role_of_grant("rdf-admin"), None);
    }

    #[test]
    fn the_profile_flag_comes_from_the_verbs_help() {
        let newer = "gardend token create --label <name> [--grant <grant>] [--expires-days <n>]\n                     [--profile <dir>] [--json]";
        let older = "gardend token create --label <name> [--grant <grant>] [--expires-days <n>]\n                     [--profile-dir <dir>] [--json]\nGrants (--grant, also --profile):";
        assert_eq!(profile_flag_from_help(newer), "--profile");
        assert_eq!(profile_flag_from_help(older), "--profile-dir");
        assert_eq!(profile_flag_from_help(""), "--profile-dir");
    }

    #[test]
    fn limits_come_from_the_verbs_help() {
        let r5 = "gardend token create --label <name> [--grant <grant>] [--graph <id>]...\n                     [--expires <90s|10m|12h|30d> | --expires-days <n>]";
        assert!(limits_from_help(r5));
        assert!(!limits_from_help(
            "gardend token create --label <name> [--expires-days <n>]"
        ));
    }

    #[test]
    fn a_key_row_reads_as_a_token_and_drops_the_secret() {
        let r = json!({"id": "k1", "label": "a", "grant": "member", "graphs": ["notes"],
                       "secret": "s3cr3t", "active": true});
        let v = key_view(&r);
        assert_eq!(v["tokenId"], "k1");
        assert_eq!(v["role"], "editor");
        assert_eq!(v["graphs"], json!(["notes"]));
        assert!(!v.to_string().contains("s3cr3t"));
    }

    #[test]
    fn a_record_view_carries_no_secret() {
        let r = json!({"tokenId": "t1", "label": "a", "grantProfileId": "member",
                       "tokenHash": "h", "active": true});
        let v = record_view(&r);
        assert_eq!(v["role"], "editor");
        assert!(!v.to_string().contains("tokenHash"));
    }
}
