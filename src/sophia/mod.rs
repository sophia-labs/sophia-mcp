//! `sophia`: one command for a person's Sophia. Each verb is a thin layer
//! over what sophia-mcp already does; `sophia mcp` *is* sophia-mcp.
//!
//! Exit codes: 0 done, 1 failed, 2 usage. Every verb takes `--json`.

use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use serde_json::{json, Value};

use crate::backend::local::LocalGardenOptions;
use crate::config::Cli;

mod call;
pub mod doctor;
mod down;
mod status;
mod up;

/// Your Sophia, from the command line.
#[derive(Debug, Parser)]
#[command(
    name = "sophia",
    version,
    about = "Your own Sophia from the command line: start or attach to its engine, call its tools, look for problems."
)]
pub struct SophiaCli {
    #[command(subcommand)]
    pub verb: Verb,
}

#[derive(Debug, Subcommand)]
pub enum Verb {
    /// Serve MCP over stdio for an agent: exactly `sophia-mcp` (same flags).
    Mcp(Box<Cli>),
    /// Print the Sophia home and the rule that chose it.
    Home(Common),
    /// Attach to the home's engine or start it, then print the browser link.
    Up(EngineVerb),
    /// Stop the engine serving this home (SIGTERM, up to 20 s).
    Down(Common),
    /// Home, engine, versions and number of graphs.
    Status(Common),
    /// One MCP tool call against the home's engine (started if needed).
    Call(CallArgs),
    /// Look for problems; each finding comes with a one-line fix.
    Doctor(DoctorArgs),
}

/// Options every verb takes.
#[derive(Debug, Clone, Args)]
pub struct Common {
    /// The Sophia home (default: see `sophia home`).
    #[arg(long = "profile-dir", alias = "home", value_name = "DIR")]
    pub profile_dir: Option<PathBuf>,
    /// Print one JSON object on stdout instead of text.
    #[arg(long)]
    pub json: bool,
}

/// How to find or start the engine.
#[derive(Debug, Clone, Args)]
pub struct Engine {
    /// The `gardend` binary (default: beside this program, then PATH).
    #[arg(long, env = "SOPHIA_MCP_GARDEN_BIN", value_name = "PATH")]
    pub garden_bin: Option<PathBuf>,
    /// Port for an engine this command starts (default 7674 if free, else
    /// OS-assigned). Ignored when an engine is already serving.
    #[arg(long, env = "SOPHIA_MCP_LOCAL_PORT")]
    pub local_port: Option<u16>,
    /// Seconds to wait for an engine to come up.
    #[arg(long, default_value_t = 30, env = "SOPHIA_MCP_LOCAL_HEALTH_TIMEOUT")]
    pub local_health_timeout: u64,
}

#[derive(Debug, Clone, Args)]
pub struct EngineVerb {
    #[command(flatten)]
    pub common: Common,
    #[command(flatten)]
    pub engine: Engine,
}

#[derive(Debug, Clone, Args)]
pub struct CallArgs {
    /// The tool's name, as `tools/list` gives it.
    pub tool: String,
    /// The tool's arguments as a JSON object (default `{}`).
    pub arguments: Option<String>,
    #[command(flatten)]
    pub common: Common,
    #[command(flatten)]
    pub engine: Engine,
}

#[derive(Debug, Clone, Args)]
pub struct DoctorArgs {
    #[command(flatten)]
    pub common: Common,
    /// The `gardend` binary to check for (default: beside this program, then PATH).
    #[arg(long, env = "SOPHIA_MCP_GARDEN_BIN", value_name = "PATH")]
    pub garden_bin: Option<PathBuf>,
}

/// What a verb did: its exit code, and what to print.
pub struct Outcome {
    pub code: i32,
    pub json: Value,
    pub text: String,
}

impl Outcome {
    pub fn ok(json: Value, text: impl Into<String>) -> Self {
        Outcome {
            code: 0,
            json,
            text: text.into(),
        }
    }
    pub fn failed(json: Value, text: impl Into<String>) -> Self {
        Outcome {
            code: 1,
            json,
            text: text.into(),
        }
    }
}

impl Common {
    pub fn resolved(&self) -> anyhow::Result<sophia_home::Resolved> {
        Ok(sophia_home::resolve_from_process(
            self.profile_dir.as_deref(),
        )?)
    }
}

impl Engine {
    pub fn options(&self, home: PathBuf) -> LocalGardenOptions {
        LocalGardenOptions {
            home,
            garden_bin: self.garden_bin.clone(),
            port: self.local_port,
            health_timeout: Duration::from_secs(self.local_health_timeout.max(1)),
            request_timeout: Duration::from_secs(120),
            ephemeral: false,
        }
    }
}

/// The home as JSON fields.
pub fn home_json(r: &sophia_home::Resolved) -> Value {
    json!({
        "home": r.dir.display().to_string(),
        "rule": r.rule.id(),
        "reason": r.rule.describe(),
    })
}

/// A record's identity and version fields as JSON.
pub fn record_json(r: &sophia_home::Record) -> Value {
    json!({
        "pid": r.pid,
        "port": r.port,
        "engineVersion": r.engine_version,
        "storageFormat": r.storage_format,
        "engineCommit": r.engine_commit,
    })
}

/// Run `sophia` with the real command line; returns the exit code.
pub async fn main() -> i32 {
    let matches = match SophiaCli::command().try_get_matches() {
        Ok(m) => m,
        // --help / --version print and exit 0; usage errors exit 2.
        Err(e) => e.exit(),
    };
    let parsed = SophiaCli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    match parsed.verb {
        Verb::Mcp(cli) => {
            let mut cli = *cli;
            if let Some(sub) = matches.subcommand_matches("mcp") {
                cli.apply_env_names(sub, &sophia_home::process_env);
            }
            crate::app::init_tracing("info");
            match crate::app::run(cli).await {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("Error: {e:#}");
                    1
                }
            }
        }
        verb => {
            crate::app::init_tracing("warn");
            let json = verb_json(&verb);
            let outcome = match run_verb(verb).await {
                Ok(outcome) => outcome,
                Err(e) => Outcome::failed(json!({"ok": false, "error": format!("{e:#}")}), {
                    format!("sophia: {e:#}")
                }),
            };
            if json {
                println!("{}", outcome.json);
            } else if outcome.code == 0 {
                if !outcome.text.is_empty() {
                    println!("{}", outcome.text);
                }
            } else {
                eprintln!("{}", outcome.text);
            }
            outcome.code
        }
    }
}

fn verb_json(verb: &Verb) -> bool {
    match verb {
        Verb::Mcp(_) => false,
        Verb::Home(c) | Verb::Down(c) | Verb::Status(c) => c.json,
        Verb::Up(v) => v.common.json,
        Verb::Call(a) => a.common.json,
        Verb::Doctor(a) => a.common.json,
    }
}

async fn run_verb(verb: Verb) -> anyhow::Result<Outcome> {
    match verb {
        Verb::Mcp(_) => unreachable!("handled by main"),
        Verb::Home(c) => {
            let r = c.resolved()?;
            Ok(Outcome::ok(
                home_json(&r),
                format!(
                    "{}\n  chosen because: {}",
                    r.dir.display(),
                    r.rule.describe()
                ),
            ))
        }
        Verb::Up(v) => up::run(&v).await,
        Verb::Down(c) => down::run(&c).await,
        Verb::Status(c) => status::run(&c).await,
        Verb::Call(a) => call::run(&a).await,
        Verb::Doctor(a) => doctor::run(&a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_is_well_formed() {
        SophiaCli::command().debug_assert();
    }

    #[test]
    fn mcp_takes_every_sophia_mcp_flag() {
        let cli = SophiaCli::try_parse_from([
            "sophia",
            "mcp",
            "--backend",
            "local",
            "--ephemeral",
            "--profile-dir",
            "/x",
            "--local-port",
            "5",
        ])
        .unwrap();
        let Verb::Mcp(cli) = cli.verb else {
            panic!("not mcp")
        };
        assert!(cli.ephemeral && cli.is_local());
        assert_eq!(cli.local_port, Some(5));
        assert_eq!(cli.profile_dir.as_deref(), Some(std::path::Path::new("/x")));
    }

    #[test]
    fn every_verb_takes_json() {
        for verb in ["home", "up", "down", "status", "doctor"] {
            let cli = SophiaCli::try_parse_from(["sophia", verb, "--json"]).unwrap();
            assert!(verb_json(&cli.verb), "{verb}");
        }
        let cli =
            SophiaCli::try_parse_from(["sophia", "call", "list_graphs", "{}", "--json"]).unwrap();
        assert!(verb_json(&cli.verb));
    }

    #[test]
    fn usage_errors_are_exit_2() {
        let e = SophiaCli::try_parse_from(["sophia", "frobnicate"]).unwrap_err();
        assert_eq!(e.exit_code(), 2);
        let e = SophiaCli::try_parse_from(["sophia", "call"]).unwrap_err();
        assert_eq!(e.exit_code(), 2);
    }
}
