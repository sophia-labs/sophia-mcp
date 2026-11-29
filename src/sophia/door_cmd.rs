//! `sophia door add|ls|use|rm` and `sophia login|logout`.

use std::io::{IsTerminal, Read};

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

use super::doors::{self, DoorEntry, LOCAL};
use super::{DoorVerb, LoginArgs, LogoutArgs, Outcome};

pub fn run(v: &DoorVerb) -> anyhow::Result<Outcome> {
    let dir = doors::config_dir_for_process()?;
    let mut file = doors::load(&dir)?;
    match v {
        DoorVerb::Add(a) => {
            if !doors::valid_name(&a.name) {
                bail!(
                    "a door name is lowercase letters, digits, `-` and `_` (and not `local`): {:?}",
                    a.name
                );
            }
            if !doors::is_url(&a.url) {
                bail!(
                    "the door's address must start with http:// or https://: {:?}",
                    a.url
                );
            }
            let base = doors::base_of(&a.url);
            let replaced = file.doors.insert(
                a.name.clone(),
                DoorEntry {
                    url: base.clone(),
                    owner: a.owner.clone(),
                    credential: file.doors.get(&a.name).and_then(|d| d.credential.clone()),
                },
            );
            doors::save(&dir, &file)?;
            Ok(Outcome::ok(
                json!({"door": a.name, "url": base, "owner": a.owner, "replaced": replaced.is_some(),
                       "config": dir.join("doors.toml").display().to_string()}),
                format!(
                    "{} the door {} -> {base}. `sophia login {}` stores its token.",
                    if replaced.is_some() {
                        "Updated"
                    } else {
                        "Added"
                    },
                    a.name,
                    a.name
                ),
            ))
        }
        DoorVerb::Ls(c) => {
            let default = file.default.clone().unwrap_or_else(|| LOCAL.into());
            let local_login = doors::read_token(&dir, LOCAL, None).is_some();
            let mut rows = vec![json!({"door": LOCAL, "url": Value::Null,
                "what": "this home's engine (attach or start)", "default": default == LOCAL,
                "loggedIn": local_login, "graph": file.graphs.get(LOCAL)})];
            for (name, d) in &file.doors {
                rows.push(json!({"door": name, "url": d.url, "owner": d.owner,
                    "default": &default == name, "credential": d.credential,
                    "loggedIn": d.credential.is_some(), "graph": file.graphs.get(name)}));
            }
            let text = rows
                .iter()
                .map(|r| {
                    format!(
                        "{} {:<12} {}{}",
                        if r["default"] == json!(true) {
                            "*"
                        } else {
                            " "
                        },
                        r["door"].as_str().unwrap_or(""),
                        r["url"].as_str().unwrap_or("this home's engine"),
                        match r["credential"].as_str() {
                            Some(s) => format!("  (logged in, token in the {s})"),
                            None => String::new(),
                        } + &match r["graph"].as_str() {
                            Some(g) => format!("  graph {g}"),
                            None => String::new(),
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let _ = c;
            Ok(Outcome::ok(
                json!({"doors": rows, "default": default}),
                text,
            ))
        }
        DoorVerb::Use(a) => {
            if a.name != LOCAL && !file.doors.contains_key(&a.name) {
                bail!("no door named {:?} (`sophia door ls`)", a.name);
            }
            file.default = (a.name != LOCAL).then(|| a.name.clone());
            doors::save(&dir, &file)?;
            Ok(Outcome::ok(
                json!({"default": a.name}),
                format!("The default door is now {}.", a.name),
            ))
        }
        DoorVerb::Rm(a) => {
            if a.name == LOCAL {
                bail!("the door `local` always exists");
            }
            if file.doors.remove(&a.name).is_none() {
                bail!("no door named {:?}", a.name);
            }
            if file.default.as_deref() == Some(a.name.as_str()) {
                file.default = None;
            }
            let forgot = doors::forget_token(&dir, &a.name);
            doors::save(&dir, &file)?;
            Ok(Outcome::ok(
                json!({"removed": a.name, "tokenForgotten": forgot}),
                format!(
                    "Removed the door {}{}.",
                    a.name,
                    if forgot { " and its stored token" } else { "" }
                ),
            ))
        }
    }
}

/// Read the token from `--token-file`, else stdin. Never from an argument.
fn read_secret(a: &LoginArgs) -> anyhow::Result<String> {
    let raw = match &a.token_file {
        Some(p) => {
            std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?
        }
        None => {
            if std::io::stdin().is_terminal() {
                eprintln!(
                    "Paste the token for {} and press Enter (it will show):",
                    a.door
                );
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                line
            } else {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s)?;
                s
            }
        }
    };
    let token = raw.trim().to_string();
    if token.is_empty() || token.contains(char::is_whitespace) {
        bail!("no token read (one token, on stdin or in --token-file)");
    }
    Ok(token)
}

pub fn login(a: &LoginArgs) -> anyhow::Result<Outcome> {
    let dir = doors::config_dir_for_process()?;
    let mut file = doors::load(&dir)?;
    if a.door != LOCAL && !file.doors.contains_key(&a.door) {
        return Err(anyhow!(
            "no door named {:?}; `sophia door add {} <url>` first",
            a.door,
            a.door
        ));
    }
    let token = read_secret(a)?;
    let store = doors::store_token(&dir, &a.door, &token)?;
    if let Some(d) = file.doors.get_mut(&a.door) {
        d.credential = Some(store.name().into());
        doors::save(&dir, &file)?;
    }
    let where_ = match store {
        doors::Store::Keychain => "the OS keychain".to_string(),
        doors::Store::File => format!(
            "{} (owner-only; no OS keychain was reachable)",
            dir.join("credentials")
                .join(format!("{}.token", a.door))
                .display()
        ),
    };
    Ok(Outcome::ok(
        json!({"door": a.door, "stored": store.name()}),
        format!("Stored the token for {} in {where_}.", a.door),
    ))
}

pub fn logout(a: &LogoutArgs) -> anyhow::Result<Outcome> {
    let dir = doors::config_dir_for_process()?;
    let mut file = doors::load(&dir)?;
    let forgot = doors::forget_token(&dir, &a.door);
    if let Some(d) = file.doors.get_mut(&a.door) {
        d.credential = None;
        doors::save(&dir, &file)?;
    }
    Ok(Outcome::ok(
        json!({"door": a.door, "forgotten": forgot}),
        if forgot {
            format!("Forgot the token for {}.", a.door)
        } else {
            format!("No stored token for {}.", a.door)
        },
    ))
}
