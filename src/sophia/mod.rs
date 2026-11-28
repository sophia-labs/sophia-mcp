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
mod connect;
pub mod doctor;
mod down;
pub mod identity;
mod logs;
mod open;
mod status;
mod takehome;
mod token;
mod uninstall;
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
    /// With no gardend anywhere, fetch the newest engine release first.
    Up(UpArgs),
    /// Stop the engine serving this home (SIGTERM, up to 20 s).
    Down(Common),
    /// Home, engine, versions and number of graphs.
    Status(Common),
    /// One MCP tool call against the home's engine (started if needed).
    Call(CallArgs),
    /// Look for problems; each finding comes with a one-line fix.
    Doctor(DoctorArgs),
    /// Tokens for agents, people and devices (roles: viewer -> read-only,
    /// editor -> member, owner -> session-all).
    #[command(subcommand)]
    Token(TokenVerb),
    /// Mint a token for a harness and give it its MCP configuration:
    /// `claude` writes ./.mcp.json; `--print` prints it for any harness.
    Connect(ConnectArgs),
    /// Bring the engine up and open the link in a browser (or print it when
    /// there is no display; the key only with --show-key).
    Open(UpArgs),
    /// The tail of the log of the engine sophia started for this home.
    Logs(LogsArgs),
    /// Remove fetched engines, logs and notes; with --purge --yes, the home.
    Uninstall(UninstallArgs),
}

#[derive(Debug, Clone, Args)]
pub struct LogsArgs {
    #[command(flatten)]
    pub common: Common,
    /// How many lines from the end.
    #[arg(long, short = 'n', default_value_t = 50)]
    pub lines: usize,
}

#[derive(Debug, Clone, Args)]
pub struct UninstallArgs {
    #[command(flatten)]
    pub common: Common,
    /// Also remove the home and every graph in it. Needs --yes.
    #[arg(long, requires = "yes")]
    pub purge: bool,
    /// Confirm --purge.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum TokenVerb {
    /// Mint a token (shown once; the home keeps only its hash).
    New(TokenNewArgs),
    /// List the home's tokens (never their secrets).
    Ls(TokenCommon),
    /// Revoke a token by id (or the first characters `ls` shows).
    Revoke(TokenRevokeArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Role {
    /// The engine's `read-only` grant. Cannot call MCP tools on today's engine.
    Viewer,
    /// The engine's `member` grant: reads, authoring writes, MCP tools.
    Editor,
    /// The engine's `session-all` grant: everything, like the master key.
    Owner,
}

#[derive(Debug, Clone, Args)]
pub struct TokenCommon {
    #[command(flatten)]
    pub common: Common,
    /// The `gardend` binary whose `token` verbs do the work.
    #[arg(long, env = "SOPHIA_MCP_GARDEN_BIN", value_name = "PATH")]
    pub garden_bin: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
pub struct TokenNewArgs {
    /// Who or what the token is for.
    #[arg(long)]
    pub label: String,
    #[arg(long, value_enum, default_value_t = Role::Viewer)]
    pub role: Role,
    /// Days until it expires (1 to 365; the engine's default is 30).
    #[arg(long)]
    pub days: Option<u32>,
    #[command(flatten)]
    pub token: TokenCommon,
}

#[derive(Debug, Clone, Args)]
pub struct TokenRevokeArgs {
    pub id: String,
    #[command(flatten)]
    pub token: TokenCommon,
}

#[derive(Debug, Clone, Args)]
pub struct ConnectArgs {
    /// The harness: `claude` (writes ./.mcp.json), or any name with --print.
    pub harness: String,
    #[arg(long, value_enum, default_value_t = Role::Editor)]
    pub role: Role,
    /// Days until the token expires (default: the engine's 30).
    #[arg(long)]
    pub days: Option<u32>,
    /// Print the configuration (it holds the token) and write nothing.
    #[arg(long)]
    pub print: bool,
    #[command(flatten)]
    pub token: TokenCommon,
}

#[derive(Debug, Clone, Args)]
pub struct UpArgs {
    #[command(flatten)]
    pub common: Common,
    #[command(flatten)]
    pub engine: Engine,
    /// Print the link with its key even when stdout is not a terminal.
    #[arg(long)]
    pub show_key: bool,
    /// Unpack this take-home archive (README.md + graphs/) into the home
    /// first. The home must not have graphs/ yet.
    #[arg(long, value_name = "GARDEN.TAR")]
    pub from: Option<PathBuf>,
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
            token: None,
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
        Verb::Token(TokenVerb::New(a)) => a.token.common.json,
        Verb::Token(TokenVerb::Ls(a)) => a.common.json,
        Verb::Token(TokenVerb::Revoke(a)) => a.token.common.json,
        Verb::Connect(a) => a.token.common.json,
        Verb::Open(v) => v.common.json,
        Verb::Logs(a) => a.common.json,
        Verb::Uninstall(a) => a.common.json,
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
        Verb::Doctor(a) => doctor::run(&a).await,
        Verb::Token(t) => token::run(&t),
        Verb::Connect(a) => connect::run(&a),
        Verb::Open(v) => open::run(&v).await,
        Verb::Logs(a) => logs::run(&a),
        Verb::Uninstall(a) => uninstall::run(&a).await,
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
        for verb in [
            "home",
            "up",
            "down",
            "status",
            "doctor",
            "open",
            "logs",
            "uninstall",
        ] {
            let cli = SophiaCli::try_parse_from(["sophia", verb, "--json"]).unwrap();
            assert!(verb_json(&cli.verb), "{verb}");
        }
        for args in [
            vec!["sophia", "token", "new", "--label", "x", "--json"],
            vec!["sophia", "token", "ls", "--json"],
            vec!["sophia", "token", "revoke", "abc", "--json"],
            vec!["sophia", "connect", "claude", "--json"],
        ] {
            let cli = SophiaCli::try_parse_from(args.clone()).unwrap();
            assert!(verb_json(&cli.verb), "{args:?}");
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
        // --purge without --yes is a usage error: nothing runs.
        let e = SophiaCli::try_parse_from(["sophia", "uninstall", "--purge"]).unwrap_err();
        assert_eq!(e.exit_code(), 2);
        assert!(SophiaCli::try_parse_from(["sophia", "uninstall", "--purge", "--yes"]).is_ok());
    }
}
