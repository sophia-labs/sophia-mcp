//! `sophia connect <harness>`: mint a token for a harness (role editor by
//! default) and give the harness its MCP configuration.
//!
//! The server entry is `sophia mcp` with the home and the token in its
//! environment, not a fixed URL: `sophia mcp` attaches to whatever port the
//! home's engine has now (or starts it), so the entry keeps working when the
//! engine restarts on another port. With a token, `sophia mcp` sends that
//! token instead of the owner key, so the harness gets only its role.
//!
//! `claude`: writes (or updates) `./.mcp.json`, keeping every other server
//! in it, owner-only because it holds a token. `--print`: prints the same
//! JSON for any harness and writes nothing.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Map, Value};

use super::token::mint;
use super::{home_json, ConnectArgs, Outcome};
use crate::backend::local::find_on_path;

/// The name the server gets in `mcpServers`.
pub const SERVER_NAME: &str = "sophia";

/// The command a harness should run: `sophia` when that name on PATH is
/// this very program, else this program's absolute path.
fn command() -> String {
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok());
    let on_path = find_on_path("sophia", &std::env::var_os("PATH").unwrap_or_default())
        .and_then(|p| std::fs::canonicalize(p).ok());
    match (me, on_path) {
        (Some(me), Some(p)) if me == p => "sophia".to_string(),
        (Some(me), _) => me.display().to_string(),
        (None, _) => "sophia".to_string(),
    }
}

/// The `mcpServers.sophia` entry.
/// `SOPHIA_TOKEN_ID` names the token in the entry (not a secret), so a later
/// `connect` that replaces the entry can revoke it.
pub fn server_entry(
    command: &str,
    home: &Path,
    token: &str,
    token_id: &str,
    garden_bin: Option<&Path>,
    tools: Option<&str>,
) -> Value {
    let mut env = Map::new();
    env.insert("SOPHIA_HOME".into(), json!(home.display().to_string()));
    env.insert("SOPHIA_TOKEN".into(), json!(token));
    env.insert("SOPHIA_TOKEN_ID".into(), json!(token_id));
    if let Some(bin) = garden_bin {
        env.insert(
            "SOPHIA_MCP_GARDEN_BIN".into(),
            json!(bin.display().to_string()),
        );
    }
    json!({"command": command, "args": mcp_args(tools), "env": env})
}

/// `["mcp"]`, or `["mcp", "--tools", p]` for a profile other than all.
pub fn mcp_args(tools: Option<&str>) -> Value {
    match tools.filter(|t| *t != "all") {
        Some(p) => json!(["mcp", "--tools", p]),
        None => json!(["mcp"]),
    }
}

/// Where `--skill` writes: `--skill-dir`, else `~/.claude/skills` (`--user`;
/// `$CLAUDE_CONFIG_DIR/skills` when that is set), else `./.claude/skills`;
/// then `sophia/SKILL.md`. These are Claude Code's project and personal
/// skill folders.
pub fn skill_path(a: &ConnectArgs) -> anyhow::Result<PathBuf> {
    let dir = match (&a.skill_dir, a.user) {
        (Some(d), _) => d.clone(),
        (None, true) => match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
            Some(c) => PathBuf::from(c).join("skills"),
            None => sophia_home::home_dir_from(std::env::consts::OS, &sophia_home::process_env)
                .ok_or_else(|| anyhow!("HOME is not set"))?
                .join(".claude")
                .join("skills"),
        },
        (None, false) => std::env::current_dir()?.join(".claude").join("skills"),
    };
    Ok(dir.join("sophia").join("SKILL.md"))
}

/// Is this file a skill sophia wrote?
fn is_our_skill(text: &str) -> bool {
    text.starts_with("---\nname: sophia\n")
}

fn read_mcp_json(path: &Path) -> anyhow::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// `connect claude --remove ...`: undo what the named flags set.
fn remove(a: &ConnectArgs) -> anyhow::Result<Outcome> {
    let mut out = json!({"removed": []});
    let mut text = Vec::new();
    let mut removed = Vec::new();
    if a.skill {
        let p = skill_path(a)?;
        match std::fs::read_to_string(&p) {
            Ok(t) if is_our_skill(&t) => {
                std::fs::remove_file(&p)?;
                if let Some(dir) = p.parent() {
                    let _ = std::fs::remove_dir(dir);
                }
                text.push(format!("Removed the skill {}.", p.display()));
                removed.push(json!({"skill": p.display().to_string()}));
            }
            Ok(_) => bail!("{} is not a skill sophia wrote; left alone", p.display()),
            Err(_) => text.push(format!("No skill at {}.", p.display())),
        }
    }
    let path = std::env::current_dir()?.join(".mcp.json");
    if a.tools.is_some() || !a.skill {
        let Some(existing) = read_mcp_json(&path)? else {
            text.push(format!("No {} here.", path.display()));
            out["removed"] = json!(removed);
            return Ok(Outcome::ok(out, text.join("\n")));
        };
        let mut doc: Value = serde_json::from_str(&existing)
            .context(".mcp.json is not valid JSON; nothing was changed")?;
        let entry = doc["mcpServers"].get(SERVER_NAME).cloned();
        match entry {
            None => text.push(format!("No `{SERVER_NAME}` entry in {}.", path.display())),
            Some(old) if a.tools.is_some() => {
                doc["mcpServers"][SERVER_NAME]["args"] = mcp_args(None);
                write_owner_only(&path, &(serde_json::to_string_pretty(&doc)? + "\n"))?;
                text.push(format!(
                    "The `{SERVER_NAME}` entry serves every tool again (args: [\"mcp\"])."
                ));
                removed.push(json!({"tools": old["args"]}));
            }
            Some(old) => {
                let revoked = revoke_replaced(&old, "", a.token.garden_bin.as_deref())
                    .ok()
                    .flatten();
                if let Some(obj) = doc["mcpServers"].as_object_mut() {
                    obj.remove(SERVER_NAME);
                }
                write_owner_only(&path, &(serde_json::to_string_pretty(&doc)? + "\n"))?;
                text.push(format!(
                    "Removed the `{SERVER_NAME}` entry from {}{}.",
                    path.display(),
                    revoked
                        .as_ref()
                        .map(|id| format!(" and revoked its token {id}"))
                        .unwrap_or_default()
                ));
                removed.push(json!({"entry": path.display().to_string(), "revokedToken": revoked}));
            }
        }
    }
    out["removed"] = json!(removed);
    Ok(Outcome::ok(out, text.join("\n")))
}

/// Write the skill; `Ok(false)` when the same text was already there.
fn write_skill(p: &Path) -> anyhow::Result<bool> {
    let md = super::manifest::skill_md();
    if std::fs::read_to_string(p).is_ok_and(|t| t == md) {
        return Ok(false);
    }
    if let Ok(t) = std::fs::read_to_string(p) {
        if !is_our_skill(&t) {
            bail!(
                "{} exists and is not a skill sophia wrote; left alone",
                p.display()
            );
        }
    }
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(p, md)?;
    Ok(true)
}

/// Put `entry` under `mcpServers.sophia` in `existing` (a `.mcp.json`),
/// keeping everything else. Returns the new document and the `sophia` entry
/// it replaced, if any.
pub fn merge(existing: Option<&str>, entry: Value) -> anyhow::Result<(Value, Option<Value>)> {
    let mut doc = match existing.map(str::trim).filter(|s| !s.is_empty()) {
        Some(text) => serde_json::from_str::<Value>(text)
            .context(".mcp.json is not valid JSON; fix or move it, nothing was written")?,
        None => json!({}),
    };
    let obj = doc
        .as_object_mut()
        .ok_or_else(|| anyhow!(".mcp.json is not a JSON object; nothing was written"))?;
    let servers = obj
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow!(".mcp.json's mcpServers is not an object; nothing was written"))?;
    let replaced = servers.insert(SERVER_NAME.into(), entry);
    Ok((doc, replaced))
}

fn write_owner_only(path: &Path, text: &str) -> anyhow::Result<()> {
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .with_context(|| format!("writing {}", tmp.display()))?;
        std::io::Write::write_all(&mut f, text.as_bytes())?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

pub fn run(a: &ConnectArgs) -> anyhow::Result<Outcome> {
    let harness = a.harness.trim().to_ascii_lowercase();
    if harness != "claude" && !a.print {
        bail!("`sophia connect` writes configuration only for `claude` today; use `sophia connect {harness} --print` and paste it where {harness} reads MCP servers");
    }
    if a.remove {
        return remove(a);
    }
    let path: PathBuf = std::env::current_dir()?.join(".mcp.json");
    let existing = if a.print {
        None
    } else {
        match std::fs::read_to_string(&path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        }
    };
    // Check the file can be kept before minting a token for it.
    merge(existing.as_deref(), Value::Null)?;
    let label = format!("connect {harness}");
    let limits = super::token::Limits {
        days: a.days,
        ..Default::default()
    };
    let (home, secret, view) = mint(&a.token, &label, a.role, &limits)?;
    let token_id = view["tokenId"].as_str().unwrap_or_default().to_string();
    let entry = server_entry(
        &command(),
        &home.dir,
        &secret,
        &token_id,
        a.token.garden_bin.as_deref(),
        a.tools.as_deref(),
    );
    let mut out = home_json(&home);
    out["tokenId"] = view["tokenId"].clone();
    out["role"] = json!(a.role.name());
    out["grant"] = json!(a.role.grant());
    out["server"] = json!(SERVER_NAME);
    out["tools"] = json!(a.tools.as_deref().unwrap_or("all"));
    if a.skill && !a.print {
        let p = skill_path(a)?;
        let wrote = write_skill(&p)?;
        out["skill"] = json!({"path": p.display().to_string(), "written": wrote});
    }
    let config = json!({"mcpServers": {SERVER_NAME: entry.clone()}});

    if a.print {
        // The one place the token is shown: inside the configuration.
        out["config"] = config.clone();
        out["written"] = Value::Null;
        let text = serde_json::to_string_pretty(&config)?;
        return Ok(Outcome::ok(out, text));
    }

    let (doc, replaced) = merge(existing.as_deref(), entry)?;
    write_owner_only(&path, &(serde_json::to_string_pretty(&doc)? + "\n"))?;
    out["written"] = json!(path.display().to_string());
    out["replaced"] = json!(replaced.is_some());
    let mut text = vec![format!(
        "Wrote the `{SERVER_NAME}` server into {} (a token for role {} = engine grant {}, id {token_id}).",
        path.display(),
        a.role.name(),
        a.role.grant(),
    )];

    // The entry this one replaced: revoke its token when it names one.
    if let Some(old) = &replaced {
        match revoke_replaced(old, &token_id, a.token.garden_bin.as_deref()) {
            Ok(Some(id)) => {
                out["revokedOld"] = json!(id);
                text.push(format!(
                    "Revoked the token of the entry it replaced ({id})."
                ));
            }
            Ok(None) => {
                out["revokedOld"] = Value::Null;
                text.push("It replaced an earlier entry whose token it cannot identify; revoke that one with `sophia token ls` / `sophia token revoke`.".into());
            }
            Err(e) => {
                out["revokedOld"] = Value::Null;
                text.push(format!(
                    "It replaced an earlier entry, but revoking that entry's token failed: {e:#}"
                ));
            }
        }
    }

    // Keep the token out of version control.
    let cwd = std::env::current_dir()?;
    match ensure_gitignored(&cwd)? {
        Gitignore::Added(p) => {
            out["gitignore"] = json!(p.display().to_string());
            text.push(format!(
                "Added .mcp.json to {} (the file holds a token).",
                p.display()
            ));
        }
        Gitignore::Already(p) => {
            out["gitignore"] = json!(p.display().to_string());
        }
        Gitignore::NotACheckout => {
            out["gitignore"] = Value::Null;
            text.push("The file holds that token: keep it out of version control.".into());
        }
    }
    if let Some(tools) = a.tools.as_deref().filter(|t| *t != "all") {
        text.push(format!(
            "The server serves the MCP tool profile {tools:?} (`--tools all` for every tool)."
        ));
    }
    if let Some(sk) = out.get("skill").cloned() {
        text.push(format!(
            "{} the skill {}.",
            if sk["written"] == json!(true) {
                "Wrote"
            } else {
                "Unchanged:"
            },
            sk["path"].as_str().unwrap_or("")
        ));
    }
    text.push(format!("Revoke it with `sophia token revoke {token_id}`."));
    Ok(Outcome::ok(out, text.join("\n  ")))
}

/// Revoke the token a replaced entry names (`env.SOPHIA_TOKEN_ID`, in the
/// home it names). `Ok(None)`: the entry names no token id.
fn revoke_replaced(
    old: &Value,
    new_id: &str,
    garden_bin: Option<&Path>,
) -> anyhow::Result<Option<String>> {
    let env = &old["env"];
    let (Some(id), Some(home)) = (
        env["SOPHIA_TOKEN_ID"].as_str().filter(|s| !s.is_empty()),
        env["SOPHIA_HOME"].as_str(),
    ) else {
        return Ok(None);
    };
    if id == new_id {
        return Ok(None);
    }
    let tool = super::token::TokenTool::find(garden_bin)?;
    tool.revoke(Path::new(home), id)?;
    Ok(Some(id.to_string()))
}

pub enum Gitignore {
    Added(PathBuf),
    Already(PathBuf),
    NotACheckout,
}

/// In a git checkout, make sure `<dir>/.gitignore` lists `.mcp.json`.
pub fn ensure_gitignored(dir: &Path) -> anyhow::Result<Gitignore> {
    if !dir.ancestors().any(|d| d.join(".git").exists()) {
        return Ok(Gitignore::NotACheckout);
    }
    let path = dir.join(".gitignore");
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    if current
        .lines()
        .map(str::trim)
        .any(|l| l == ".mcp.json" || l == "/.mcp.json")
    {
        return Ok(Gitignore::Already(path));
    }
    let mut add = String::new();
    if !current.is_empty() && !current.ends_with('\n') {
        add.push('\n');
    }
    add.push_str("# written by `sophia connect`: it holds a token\n.mcp.json\n");
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("updating {}", path.display()))?;
    std::io::Write::write_all(&mut f, add.as_bytes())?;
    Ok(Gitignore::Added(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_other_servers_and_replaces_ours() {
        let before = r#"{"mcpServers": {"other": {"command": "x"}, "sophia": {"command": "old"}}, "extra": 1}"#;
        let (doc, replaced) = merge(Some(before), json!({"command": "new"})).unwrap();
        assert_eq!(replaced, Some(json!({"command": "old"})));
        assert_eq!(doc["mcpServers"]["other"], json!({"command": "x"}));
        assert_eq!(doc["mcpServers"]["sophia"], json!({"command": "new"}));
        assert_eq!(doc["extra"], 1);
        let (doc, replaced) = merge(None, json!({"command": "new"})).unwrap();
        assert!(replaced.is_none());
        assert_eq!(doc, json!({"mcpServers": {"sophia": {"command": "new"}}}));
    }

    #[test]
    fn merge_refuses_what_it_cannot_keep() {
        assert!(merge(Some("{not json"), json!({})).is_err());
        assert!(merge(Some("[1]"), json!({})).is_err());
        assert!(merge(Some(r#"{"mcpServers": 3}"#), json!({})).is_err());
    }

    #[test]
    fn the_entry_is_sophia_mcp_with_home_and_token_in_env() {
        let e = server_entry("sophia", Path::new("/h"), "tok", "id1", None, None);
        assert_eq!(
            server_entry("sophia", Path::new("/h"), "t", "i", None, Some("daily"))["args"],
            json!(["mcp", "--tools", "daily"])
        );
        assert_eq!(
            e,
            json!({"command": "sophia", "args": ["mcp"],
                   "env": {"SOPHIA_HOME": "/h", "SOPHIA_TOKEN": "tok", "SOPHIA_TOKEN_ID": "id1"}})
        );
    }

    #[test]
    fn gitignore_is_added_once_and_only_in_a_checkout() {
        let d = std::env::temp_dir().join(format!("sophia-connect-gi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let proj = d.join("repo/sub");
        std::fs::create_dir_all(&proj).unwrap();
        assert!(matches!(
            ensure_gitignored(&proj).unwrap(),
            Gitignore::NotACheckout
        ));
        std::fs::create_dir_all(d.join("repo/.git")).unwrap();
        std::fs::write(proj.join(".gitignore"), "target").unwrap();
        assert!(matches!(
            ensure_gitignored(&proj).unwrap(),
            Gitignore::Added(_)
        ));
        assert!(matches!(
            ensure_gitignored(&proj).unwrap(),
            Gitignore::Already(_)
        ));
        let text = std::fs::read_to_string(proj.join(".gitignore")).unwrap();
        assert!(
            text.starts_with("target\n") && text.trim_end().ends_with(".mcp.json"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
