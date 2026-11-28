//! `sophia doctor`: findings, each with a severity and a one-line fix. No
//! findings exits 0; any error-level finding exits 1. Reads only.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::json;

use super::identity::Identity;
use super::{home_json, DoctorArgs, Outcome};
use crate::backend::local::locate_gardend;

/// The oldest Node that chat and Compute run on.
pub const NODE_MIN: (u64, u64, u64) = (22, 19, 0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub severity: Severity,
    /// A stable id, e.g. `stale-record`.
    pub code: &'static str,
    pub message: String,
    pub fix: String,
}

/// Everything doctor looks at, passed in so tests need no real machine.
pub struct Inputs<'a> {
    pub os: &'a str,
    pub env: sophia_home::Env<'a>,
    /// The user's home directory.
    pub user_home: Option<&'a Path>,
    /// The resolved Sophia home.
    pub resolved: &'a sophia_home::Resolved,
    /// The `gardend` that would be used, if any.
    pub gardend: Option<PathBuf>,
    /// `node --version` output, or `None` when Node is not found.
    pub node_version: Option<String>,
    /// Does this pid hold the home's lock? (`sophia_home::holds_lock`.)
    pub holds_lock: &'a dyn Fn(u32, &Path) -> Option<bool>,
    /// For a record whose pid is alive and whose port accepts connections:
    /// what [`super::identity::verify`] found. `None` otherwise.
    pub identity: Option<Identity>,
}

/// Legacy env names and what replaces them.
const LEGACY_ENV: [(&str, &str); 4] = [
    ("SOPHIA_MCP_PROFILE_DIR", "SOPHIA_HOME"),
    ("GARDEN_PROFILE_DIR", "SOPHIA_HOME"),
    ("SOPHIA_MCP_BACKEND", "SOPHIA_DOOR"),
    ("SOPHIA_MCP_TOKEN", "SOPHIA_TOKEN"),
];

pub fn check(i: &Inputs) -> Vec<Finding> {
    let mut out = Vec::new();
    let home = &i.resolved.dir;

    // More than one profile on disk.
    if let Some(user_home) = i.user_home {
        let found: Vec<(&str, PathBuf)> = sophia_home::profile_candidates(i.os, i.env, user_home)
            .into_iter()
            .filter(|(_, p)| p.is_dir())
            .collect();
        if found.len() > 1 {
            let list: Vec<String> = found
                .iter()
                .map(|(label, p)| format!("{label} ({})", p.display()))
                .collect();
            out.push(Finding {
                severity: Severity::Warning,
                code: "several-profiles",
                message: format!("more than one Sophia profile on disk: {}", list.join(", ")),
                fix: format!(
                    "Sophia uses {}; move what you need into it and rename the others, or set SOPHIA_HOME to the one you mean",
                    home.display()
                ),
            });
        }
    }

    // The discovery record.
    let record_path = home.join(sophia_home::RECORD_FILE);
    match sophia_home::read_record(home) {
        Ok(None) => {}
        Err(e) => out.push(Finding {
            severity: Severity::Warning,
            code: "unreadable-record",
            message: format!("{} cannot be read: {e}", record_path.display()),
            fix: format!(
                "while no engine runs, remove {} (the next engine writes a new one)",
                record_path.display()
            ),
        }),
        Ok(Some(r)) => {
            let pid_alive = r.pid.is_some_and(sophia_home::pid_alive);
            let port_open = sophia_home::port_accepts(r.port, sophia_home::CONNECT_TIMEOUT);
            if !pid_alive {
                out.push(Finding {
                    severity: Severity::Warning,
                    code: "stale-record",
                    message: format!(
                        "{} names pid {}, which is not running (left by an engine that did not stop cleanly)",
                        record_path.display(),
                        r.pid.map(|p| p.to_string()).unwrap_or_else(|| "none".into())
                    ),
                    fix: "harmless: the next `sophia up` replaces it".into(),
                });
            } else if port_open {
                if let Some(Identity::NotEngine(why)) = &i.identity {
                    out.push(Finding {
                        severity: Severity::Warning,
                        code: "record-not-this-engine",
                        message: format!(
                            "{} names pid {} on port {}, but that is not this home's engine: {why}",
                            record_path.display(),
                            r.pid.unwrap_or_default(),
                            r.port
                        ),
                        fix: "harmless to Sophia: `sophia up` starts this home's engine on a free port"
                            .into(),
                    });
                }
            } else {
                let pid = r.pid.unwrap_or_default();
                if (i.holds_lock)(pid, home) == Some(true) {
                    out.push(Finding {
                        severity: Severity::Error,
                        code: "engine-not-answering",
                        message: format!(
                            "the engine for this home (pid {pid}) is running but port {} does not answer",
                            r.port
                        ),
                        fix: format!("stop it (`kill -TERM {pid}`), then run `sophia up`"),
                    });
                } else {
                    out.push(Finding {
                        severity: Severity::Warning,
                        code: "record-pid-reused",
                        message: format!(
                            "{} names pid {pid}, which is alive but is not serving port {} (the pid was probably reused)",
                            record_path.display(),
                            r.port
                        ),
                        fix: "harmless: the next `sophia up` replaces the record".into(),
                    });
                }
            }
        }
    }

    // Legacy environment names.
    for (old, new) in LEGACY_ENV {
        if (i.env)(old).is_some() {
            out.push(Finding {
                severity: Severity::Warning,
                code: "legacy-env",
                message: format!("{old} is set; it is an older name"),
                fix: format!("rename it to {new}"),
            });
        }
    }

    // The engine binary.
    if i.gardend.is_none() {
        out.push(Finding {
            severity: Severity::Error,
            code: "no-gardend",
            message: "no `gardend` found (beside this program, nor on PATH)".into(),
            fix: "install gardend on PATH, put it beside sophia, or pass --garden-bin <path>"
                .into(),
        });
    }

    // Node, for chat and Compute.
    let need = format!("{}.{}.{}", NODE_MIN.0, NODE_MIN.1, NODE_MIN.2);
    match i.node_version.as_deref().map(parse_node_version) {
        None => out.push(Finding {
            severity: Severity::Warning,
            code: "no-node",
            message: format!("Node is not installed; chat and Compute need Node {need} or newer"),
            fix: format!("install Node {need} or newer (https://nodejs.org)"),
        }),
        Some(Some(v)) if v >= NODE_MIN => {}
        Some(parsed) => out.push(Finding {
            severity: Severity::Warning,
            code: "old-node",
            message: format!(
                "Node {} is older than {need}, which chat and Compute need",
                parsed
                    .map(|(a, b, c)| format!("{a}.{b}.{c}"))
                    .unwrap_or_else(|| i.node_version.clone().unwrap_or_default())
            ),
            fix: format!("upgrade Node to {need} or newer"),
        }),
    }
    out
}

/// How the project in `dir` reaches Sophia: its `.mcp.json` `sophia` entry
/// (and its tool profile) and a sophia skill in the project or the user's
/// skills folder. `recommended` is the skill plus the `daily` profile.
pub fn project_setup(dir: &Path) -> serde_json::Value {
    let entry = std::fs::read_to_string(dir.join(".mcp.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["mcpServers"].get("sophia").cloned());
    let profile = entry.as_ref().map(|e| {
        let args: Vec<String> = e["args"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        args.windows(2)
            .find(|w| w[0] == "--tools")
            .map(|w| w[1].clone())
            .or_else(|| e["env"]["SOPHIA_MCP_TOOLS"].as_str().map(str::to_string))
            .unwrap_or_else(|| "all".into())
    });
    let ours = |p: PathBuf| {
        std::fs::read_to_string(&p)
            .is_ok_and(|t| t.starts_with("---\nname: sophia\n"))
            .then(|| p.display().to_string())
    };
    let project_skill = ours(dir.join(".claude/skills/sophia/SKILL.md"));
    let user_skill = sophia_home::home_dir_from(std::env::consts::OS, &sophia_home::process_env)
        .and_then(|h| ours(h.join(".claude/skills/sophia/SKILL.md")));
    let skill = project_skill.clone().or(user_skill.clone());
    let recommended = skill.is_some() && profile.as_deref() == Some("daily");
    let summary = match (&profile, &skill) {
        (None, None) => "no sophia MCP entry and no sophia skill here (`sophia connect claude --skill --tools daily` sets both up)".to_string(),
        (Some(p), None) => format!("MCP entry with the {p:?} tool profile, no skill{}", if p == "all" { " (every tool in context: consider `sophia connect claude --skill --tools daily`)" } else { "" }),
        (None, Some(s)) => format!("the sophia skill ({s}), no MCP entry"),
        (Some(p), Some(s)) if recommended => format!("the recommended setup: the skill ({s}) and an MCP entry with the {p:?} profile"),
        (Some(p), Some(s)) => format!("the skill ({s}) and an MCP entry with the {p:?} profile"),
    };
    json!({
        "mcpEntry": entry.is_some(),
        "toolsProfile": profile,
        "projectSkill": project_skill,
        "userSkill": user_skill,
        "recommended": recommended,
        "summary": summary,
    })
}

/// `v22.19.0` -> `(22, 19, 0)`. Missing minor/patch count as 0.
pub fn parse_node_version(raw: &str) -> Option<(u64, u64, u64)> {
    let raw = raw.trim().trim_start_matches('v');
    let mut parts = raw.split(['.', '-', '+']).map(|p| p.parse::<u64>());
    let major = parts.next()?.ok()?;
    let minor = parts.next().and_then(Result::ok).unwrap_or(0);
    let patch = parts.next().and_then(Result::ok).unwrap_or(0);
    Some((major, minor, patch))
}

fn node_version() -> Option<String> {
    let out = std::process::Command::new("node")
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub async fn run(a: &DoctorArgs) -> anyhow::Result<Outcome> {
    if a.wiped {
        let home = a.common.resolved()?;
        let dir = super::doors::config_dir_for_process()?;
        let d = super::doors::resolve(a.door.as_deref(), &sophia_home::process_env, &dir)?;
        let engine = super::Engine {
            garden_bin: a.garden_bin.clone(),
            local_port: None,
            local_health_timeout: 30,
        };
        let c = super::doors::connect(d, &engine, &home.dir).await?;
        return super::history::run_wiped(&c, a.graph.as_deref(), a.all_graphs, a.ledger).await;
    }
    let resolved = a.common.resolved()?;
    let identity = match sophia_home::read_record(&resolved.dir) {
        Ok(Some(r)) if r.is_live() => Some(super::identity::verify(&resolved.dir, &r).await),
        _ => None,
    };
    let os = std::env::consts::OS;
    let user_home = sophia_home::home_dir_from(os, &sophia_home::process_env);
    let inputs = Inputs {
        os,
        env: &sophia_home::process_env,
        user_home: user_home.as_deref(),
        resolved: &resolved,
        gardend: locate_gardend(a.garden_bin.as_deref()),
        node_version: node_version(),
        holds_lock: &sophia_home::holds_lock,
        identity,
    };
    let findings = check(&inputs);
    let errors = findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    let mut out = home_json(&resolved);
    out["gardend"] = json!(inputs.gardend.as_ref().map(|p| p.display().to_string()));
    out["node"] = json!(inputs.node_version);
    out["findings"] = json!(findings);
    let setup = project_setup(&std::env::current_dir().unwrap_or_default());
    let vehicle = super::vehicle::find();
    let vehicle_version = vehicle.as_deref().and_then(super::vehicle::version);
    out["setup"] = setup.clone();
    let vehicle_sha = vehicle
        .as_ref()
        .and_then(|p| std::fs::read(p).ok())
        .map(|b| {
            use sha2::Digest;
            sha2::Sha256::digest(&b)
                .iter()
                .take(6)
                .map(|x| format!("{x:02x}"))
                .collect::<String>()
        });
    out["vehicle"] = json!({
        "path": vehicle.as_ref().map(|p| p.display().to_string()),
        "version": vehicle_version,
        "sha256Prefix": vehicle_sha,
    });
    let mut info = vec![format!(
        "setup: {}",
        setup["summary"].as_str().unwrap_or("")
    )];
    info.push(match (&vehicle, &vehicle_version) {
        (Some(p), Some(v)) => format!("vehicle: {v} ({})", p.display()),
        (Some(p), None) => format!(
            "vehicle: {} (it reports no version; sha256 {}…)",
            p.display(),
            vehicle_sha.as_deref().unwrap_or("?")
        ),
        (None, _) => "vehicle: not installed (sophia chat and sophia ride need it)".into(),
    });
    let text = if findings.is_empty() {
        format!(
            "No problems found for {}.\n{}",
            resolved.dir.display(),
            info.join("\n")
        )
    } else {
        findings
            .iter()
            .map(|f| {
                let sev = match f.severity {
                    Severity::Error => "error",
                    Severity::Warning => "warning",
                };
                format!("{sev}: {}\n  fix: {}", f.message, f.fix)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok(if errors > 0 {
        // Findings are the verb's result: stdout, with exit 1.
        Outcome::result(1, out, text)
    } else {
        Outcome::ok(out, text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "sophia-doctor-{tag}-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let t: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k: &str| t.get(k).cloned()
    }

    fn codes(
        user_home: &Path,
        env: &dyn Fn(&str) -> Option<String>,
        gardend: bool,
        node: Option<&str>,
        holds: Option<bool>,
    ) -> Vec<(&'static str, Severity)> {
        let resolved = sophia_home::resolve(None, env, Some(user_home), "linux").unwrap();
        let holds_lock = move |_: u32, _: &Path| holds;
        let i = Inputs {
            os: "linux",
            env,
            user_home: Some(user_home),
            resolved: &resolved,
            gardend: gardend.then(|| PathBuf::from("/bin/gardend")),
            node_version: node.map(str::to_string),
            holds_lock: &holds_lock,
            identity: None,
        };
        check(&i)
            .into_iter()
            .map(|f| (f.code, f.severity))
            .collect()
    }

    #[test]
    fn a_clean_machine_has_no_findings() {
        let s = Scratch::new("clean");
        assert_eq!(
            codes(&s.0, &env_of(&[]), true, Some("v22.19.0"), None),
            vec![]
        );
    }

    #[test]
    fn several_profiles_on_disk() {
        let s = Scratch::new("several");
        std::fs::create_dir_all(s.0.join("sophia")).unwrap();
        std::fs::create_dir_all(s.0.join(".sophia-mcp/profile")).unwrap();
        assert_eq!(
            codes(&s.0, &env_of(&[]), true, Some("v24.0.0"), None),
            vec![("several-profiles", Severity::Warning)]
        );
    }

    fn write_record(home: &Path, pid: u32, port: u16) {
        std::fs::create_dir_all(home).unwrap();
        std::fs::write(
            home.join(sophia_home::RECORD_FILE),
            format!(r#"{{"port":{port},"pid":{pid}}}"#),
        )
        .unwrap();
    }

    fn closed_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn a_stale_record() {
        let s = Scratch::new("stale");
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        write_record(&s.0.join("sophia"), dead, closed_port());
        assert_eq!(
            codes(&s.0, &env_of(&[]), true, Some("v22.19.0"), None),
            vec![("stale-record", Severity::Warning)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_live_pid_with_a_dead_port() {
        let s = Scratch::new("deadport");
        // Our parent is alive for the whole test.
        let pid = std::os::unix::process::parent_id();
        write_record(&s.0.join("sophia"), pid, closed_port());
        let env = env_of(&[]);
        assert_eq!(
            codes(&s.0, &env, true, Some("v22.19.0"), Some(false)),
            vec![("record-pid-reused", Severity::Warning)]
        );
        assert_eq!(
            codes(&s.0, &env, true, Some("v22.19.0"), Some(true)),
            vec![("engine-not-answering", Severity::Error)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_live_record_that_is_not_this_homes_engine() {
        let s = Scratch::new("not-engine");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let pid = std::os::unix::process::parent_id();
        write_record(&s.0.join("sophia"), pid, port);
        let env = env_of(&[]);
        let resolved = sophia_home::resolve(None, &env, Some(&s.0), "linux").unwrap();
        let holds_lock = |_: u32, _: &Path| None;
        let mut i = Inputs {
            os: "linux",
            env: &env,
            user_home: Some(&s.0),
            resolved: &resolved,
            gardend: Some(PathBuf::from("/bin/gardend")),
            node_version: Some("v22.19.0".into()),
            holds_lock: &holds_lock,
            identity: Some(Identity::NotEngine("port does not answer /health".into())),
        };
        let codes: Vec<_> = check(&i).into_iter().map(|f| f.code).collect();
        assert_eq!(codes, vec!["record-not-this-engine"]);
        i.identity = Some(Identity::Confirmed("ok".into()));
        assert!(check(&i).is_empty());
        drop(listener);
    }

    #[test]
    fn legacy_env_names() {
        let s = Scratch::new("legacy");
        let home = s.0.join("h");
        let env = env_of(&[
            ("SOPHIA_MCP_PROFILE_DIR", home.to_str().unwrap()),
            ("SOPHIA_MCP_TOKEN", "x"),
        ]);
        assert_eq!(
            codes(&s.0, &env, true, Some("v22.19.0"), None),
            vec![
                ("legacy-env", Severity::Warning),
                ("legacy-env", Severity::Warning)
            ]
        );
    }

    #[test]
    fn no_gardend_is_an_error() {
        let s = Scratch::new("nogardend");
        assert_eq!(
            codes(&s.0, &env_of(&[]), false, Some("v22.19.0"), None),
            vec![("no-gardend", Severity::Error)]
        );
    }

    #[test]
    fn node_missing_or_old_is_a_warning() {
        let s = Scratch::new("node");
        let env = env_of(&[]);
        assert_eq!(
            codes(&s.0, &env, true, None, None),
            vec![("no-node", Severity::Warning)]
        );
        assert_eq!(
            codes(&s.0, &env, true, Some("v22.18.9"), None),
            vec![("old-node", Severity::Warning)]
        );
        assert_eq!(
            codes(&s.0, &env, true, Some("v20.11.1"), None),
            vec![("old-node", Severity::Warning)]
        );
        assert_eq!(codes(&s.0, &env, true, Some("v23.0.0"), None), vec![]);
    }

    #[test]
    fn node_versions_parse() {
        assert_eq!(parse_node_version("v22.19.0\n"), Some((22, 19, 0)));
        assert_eq!(parse_node_version("v24.1.0-nightly"), Some((24, 1, 0)));
        assert_eq!(parse_node_version("23"), Some((23, 0, 0)));
        assert_eq!(parse_node_version("garbage"), None);
    }
}
