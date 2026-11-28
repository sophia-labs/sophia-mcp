//! `sophia token new|ls|revoke`: a thin layer over the engine binary's own
//! `gardend token create|list|revoke`, which work on the home's token store
//! whether or not an engine is running (a running engine reads the store on
//! every request).
//!
//! Roles map to today's engine grants, and the mapping is printed:
//! viewer -> read-only, editor -> member, owner -> session-all.
//! Known gap: a read-only token cannot call MCP tools on today's engine
//! (HTTP 403, missing scope `mcp.tools.call`); `new --role viewer` says so.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

use super::{home_json, Outcome, Role, TokenCommon, TokenNewArgs, TokenVerb};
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
        days: Option<u32>,
    ) -> anyhow::Result<Value> {
        let days = days.map(|d| d.to_string());
        let mut args = vec![
            "create",
            "--label",
            label,
            "--grant",
            role.grant(),
            "--json",
        ];
        if let Some(d) = &days {
            args.extend(["--expires-days", d.as_str()]);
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
    days: Option<u32>,
) -> anyhow::Result<(sophia_home::Resolved, String, Value)> {
    let home = existing_home(&common.common)?;
    let tool = TokenTool::find(common.garden_bin.as_deref())?;
    let created = tool.create(&home.dir, label, role, days)?;
    let secret = created
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("gardend token create returned no token"))?
        .to_string();
    let view = record_view(created.get("record").unwrap_or(&Value::Null));
    Ok((home, secret, view))
}

pub fn run(t: &TokenVerb) -> anyhow::Result<Outcome> {
    match t {
        TokenVerb::New(a) => new(a),
        TokenVerb::Ls(c) => {
            let home = existing_home(&c.common)?;
            let tool = TokenTool::find(c.garden_bin.as_deref())?;
            let list = tool.list(&home.dir)?;
            let rows: Vec<Value> = list
                .as_array()
                .map(|a| a.iter().map(record_view).collect())
                .unwrap_or_default();
            let mut text = String::new();
            for r in &rows {
                text.push_str(&format!(
                    "{}  {:<20} {:<7} ({}){}\n",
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
            let mut out = home_json(&home);
            out["tokens"] = json!(rows);
            Ok(Outcome::ok(out, text.trim_end().to_string()))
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

fn new(a: &TokenNewArgs) -> anyhow::Result<Outcome> {
    let (home, secret, view) = mint(&a.token, &a.label, a.role, a.days)?;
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
    fn a_record_view_carries_no_secret() {
        let r = json!({"tokenId": "t1", "label": "a", "grantProfileId": "member",
                       "tokenHash": "h", "active": true});
        let v = record_view(&r);
        assert_eq!(v["role"], "editor");
        assert!(!v.to_string().contains("tokenHash"));
    }
}
