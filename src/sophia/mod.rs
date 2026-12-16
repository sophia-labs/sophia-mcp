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

mod backup;
mod call;
mod connect;
mod docs;
pub mod doctor;
mod door_cmd;
pub mod doors;
mod down;
mod grapevine;
mod graph;
mod history;
pub mod identity;
mod logs;
pub mod manifest;
mod open;
mod runs;
mod search;
mod status;
mod takehome;
mod token;
mod travel;
mod trig;
mod uninstall;
mod up;
mod vehicle;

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
    /// Doors: names for the addresses sophia talks to (`local` always exists).
    #[command(subcommand)]
    Door(DoorVerb),
    /// Store a token for a door (from stdin or --token-file).
    Login(LoginArgs),
    /// Forget a door's stored token.
    Logout(LogoutArgs),
    /// Graphs, through a door.
    #[command(subcommand)]
    Graph(GraphVerb),
    /// Documents in a graph: ls, read, write, append, rm.
    #[command(subcommand)]
    Doc(DocVerb),
    /// Search document text in a graph (lexical; --semantic adds the index).
    Find(FindArgs),
    /// Run SPARQL against a graph, passed through as given.
    Query(QueryArgs),
    /// Run a plan document on Sophia Compute as it is now.
    Run(RunArgs),
    /// Watch a run until it ends (exit 0 completed, 1 failed or stopped).
    Follow(FollowArgs),
    /// Every item a run handed back, by step.
    Results(ResultsArgs),
    /// Recent runs.
    Runs(RunsArgs),
    /// Stop a run now.
    Stop(StopArgs),
    /// Chat with the graph through the `vehicle` client (`vehicle room`, or
    /// any vehicle verb: `sophia chat sessions --json`).
    Chat(VehicleArgs),
    /// The JSONL ride for agents through `vehicle ride`.
    Ride(VehicleArgs),
    /// Local chat: the chat server, Grapevine and Sophia Compute, turned on
    /// (with your consent), shown, and turned off.
    #[command(subcommand)]
    Grapevine(GrapevineVerb),
    /// The verbs, from the built-in manifest (`--json`: sophia.commands/1).
    Commands(Common),
    /// Write a SKILL.md for agents, generated from the manifest.
    Skill(SkillArgs),
}

#[derive(Debug, Clone, Args)]
pub struct SkillArgs {
    /// Write `<dir>/SKILL.md` (default: print it on stdout).
    #[arg(long, value_name = "DIR")]
    pub out: Option<PathBuf>,
    #[command(flatten)]
    pub common: Common,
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
    #[arg(long, alias = "purge-home", requires = "yes")]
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
    Ls(TokenLsArgs),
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
    #[arg(long, conflicts_with = "expires")]
    pub days: Option<u32>,
    /// How long until it expires: 90s, 10m, 12h or 30d (1 second to 365 days).
    #[arg(long, value_name = "DURATION")]
    pub expires: Option<String>,
    /// Limit the token to this graph (repeat, or a comma list): any other
    /// graph is refused, and graph lists show only these.
    #[arg(long = "graph", value_name = "ID", value_delimiter = ',')]
    pub graphs: Vec<String>,
    /// Mint through a door's `/me/api-keys` instead of the local home.
    #[arg(long, value_name = "NAME|URL")]
    pub door: Option<String>,
    #[command(flatten)]
    pub token: TokenCommon,
}

#[derive(Debug, Clone, Args)]
pub struct TokenLsArgs {
    /// List a door's keys through `/me/api-keys` instead of the local home's.
    #[arg(long, value_name = "NAME|URL")]
    pub door: Option<String>,
    #[command(flatten)]
    pub token: TokenCommon,
}

#[derive(Debug, Clone, Args)]
pub struct TokenRevokeArgs {
    pub id: String,
    /// Revoke through a door's `/me/api-keys` instead of the local home.
    #[arg(long, value_name = "NAME|URL")]
    pub door: Option<String>,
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
    /// Also write the generated skill, so an agent uses the CLI:
    /// ./.claude/skills/sophia/SKILL.md (with --user: ~/.claude/skills/...).
    #[arg(long)]
    pub skill: bool,
    /// With --skill: the user's skills directory instead of the project's.
    #[arg(long, requires = "skill")]
    pub user: bool,
    /// With --skill: the skills directory to use (default: ./.claude/skills,
    /// or ~/.claude/skills with --user).
    #[arg(long, value_name = "DIR", requires = "skill")]
    pub skill_dir: Option<PathBuf>,
    /// The MCP tool profile for the server entry: all, daily or read
    /// (with --remove, the value may be left out).
    #[arg(long, value_name = "PROFILE", num_args = 0..=1, default_missing_value = "all",
          value_parser = |s: &str| crate::backend::profile::Profile::parse(s).map(|p| p.name().to_string()))]
    pub tools: Option<String>,
    /// Undo: with --skill, remove the skill; with --tools, drop the profile
    /// from the entry; with neither, remove the entry and revoke its token.
    #[arg(long, conflicts_with = "print")]
    pub remove: bool,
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
    /// Send the call to this graph's own address (a door that speaks the
    /// grammar), or name it as `graph_id` (one that does not).
    #[arg(long, value_name = "GRAPH")]
    pub graph: Option<String>,
    #[command(flatten)]
    pub door: DoorArgs,
}

/// Which door, and how to reach the `local` one.
#[derive(Debug, Clone, Args)]
pub struct DoorArgs {
    /// The door: a name from `sophia door ls`, `local`, or a URL (default:
    /// SOPHIA_DOOR, else `sophia door use`, else local).
    #[arg(long, value_name = "NAME|URL")]
    pub door: Option<String>,
    #[command(flatten)]
    pub common: Common,
    #[command(flatten)]
    pub engine: Engine,
}

#[derive(Debug, Subcommand)]
pub enum DoorVerb {
    /// Add (or update) a door: a name for a base URL.
    Add(DoorAddArgs),
    /// List the doors (`local` always exists).
    Ls(Common),
    /// Make a door the default.
    Use(DoorNameArgs),
    /// Remove a door and its stored token.
    Rm(DoorNameArgs),
}

#[derive(Debug, Clone, Args)]
pub struct DoorAddArgs {
    pub name: String,
    /// The door's base URL, e.g. https://sophia.example.com or http://127.0.0.1:7674.
    pub url: String,
    /// The owner its graphs live under (default: what the door says).
    #[arg(long)]
    pub owner: Option<String>,
    #[command(flatten)]
    pub common: Common,
}

#[derive(Debug, Clone, Args)]
pub struct DoorNameArgs {
    pub name: String,
    #[command(flatten)]
    pub common: Common,
}

#[derive(Debug, Clone, Args)]
pub struct LoginArgs {
    /// The door to store a token for.
    pub door: String,
    /// Read the token from this file (default: stdin). Never an argument.
    #[arg(long, value_name = "PATH")]
    pub token_file: Option<PathBuf>,
    #[command(flatten)]
    pub common: Common,
}

#[derive(Debug, Clone, Args)]
pub struct LogoutArgs {
    pub door: String,
    #[command(flatten)]
    pub common: Common,
}

#[derive(Debug, Subcommand)]
pub enum GraphVerb {
    /// The graphs this door shows you.
    Ls(DoorArgs),
    /// One graph: owner, role, state and (grammar doors) its address.
    Info(GraphIdArgs),
    /// Create a graph through a door (exit 3 if the door offers none).
    New(GraphNewArgs),
    /// Write a graph to a file: v0, the engine's own export, untouched.
    Export(GraphExportArgs),
    /// Make a graph this door's default for the graph verbs.
    Use(GraphUseArgs),
    /// Create a graph from a file: v0, the engine's own import routes.
    Import(GraphImportArgs),
    /// Back up a local graph's whole folder (history, restore points,
    /// artifacts, folders) to a .tar.gz; a running engine makes the copy.
    Backup(GraphBackupArgs),
    /// Restore a `graph backup` archive into the local home, under its own
    /// id; the engine must be stopped, and an existing graph is refused.
    Restore(GraphRestoreArgs),
}

#[derive(Debug, Clone, Args)]
pub struct GraphBackupArgs {
    pub graph: String,
    /// The archive to write (.tar.gz; atomically: a temporary file, then a rename).
    #[arg(long, value_name = "FILE")]
    pub out: PathBuf,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Clone, Args)]
pub struct GraphRestoreArgs {
    /// An archive `sophia graph backup` wrote.
    pub file: PathBuf,
    /// Restore it under this id instead, beside the graph it came from if
    /// that is here: the engine copies it from a temporary folder (restore
    /// points and creation time kept, and Operations published in the graph
    /// on engines from b6e11a4). An engine too old to copy from a folder
    /// needs the archive's own id free here.
    #[arg(long = "as", value_name = "GRAPH")]
    pub as_graph: Option<String>,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Subcommand)]
pub enum GrapevineVerb {
    /// Turn local chat on: the chat server (its name is fixed forever at the
    /// first start), the chat graph, Sophia Compute (keeping run records only
    /// with your consent), and Grapevine with your consent (and, by a third
    /// consent, agent sessions). Safe to run again.
    Setup(GrapevineSetupArgs),
    /// The three services, the chat server's own account (room, owner,
    /// address, homeserver version), whether replies are model-backed, how
    /// Grapevine replies now and whether agent sessions are allowed, and
    /// whether run records are kept.
    Status(GrapevineArgs),
    /// Stop the three services (Grapevine's grant, agent sessions with it,
    /// and the run records' consent withdrawn) and say what stays on disk.
    Off(GrapevineArgs),
}

#[derive(Debug, Clone, Args)]
pub struct GrapevineArgs {
    #[command(flatten)]
    pub common: Common,
    #[command(flatten)]
    pub engine: Engine,
}

#[derive(Debug, Clone, Args)]
pub struct GrapevineSetupArgs {
    /// The chat server's name (default sophia.localhost). Fixed forever at
    /// its first start: every user and room id carries it.
    #[arg(long, value_name = "NAME")]
    pub server_name: Option<String>,
    /// The port a Matrix app connects to on 127.0.0.1 (default 8008).
    #[arg(long, value_name = "PORT")]
    pub client_port: Option<u16>,
    /// Publish the model-backed reply on this model (needs a model key set
    /// for Sophia Compute; without one, the program reply, and it says so).
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Your answer to "Grapevine will write the chat into the graph
    /// `grapevine` and ask its Agents to answer. Allow?": yes.
    #[arg(long = "allow-grapevine", conflicts_with = "decline")]
    pub allow: bool,
    /// The same question: no (the chat server runs; nothing answers).
    #[arg(long = "no-grapevine")]
    pub decline: bool,
    /// Your answer to the agent-sessions question (asked once Grapevine is
    /// allowed): "Let people in this chat ask your agents to act for you on
    /// the graph `grapevine`, with your authority and within each agent's
    /// mode? This opens nothing else in Sophia Compute and no other graph,
    /// and it does not let the chat bridge change who it acts as or edit
    /// your settings.": yes (a chat thread becomes one continuing
    /// conversation). Without either flag and without a terminal, the
    /// earlier answer stands.
    #[arg(long = "allow-agent-sessions", conflicts_with = "no_sessions")]
    pub allow_sessions: bool,
    /// The same question: no (the plain grapevine grant: each mention is
    /// answered on its own).
    #[arg(long = "no-agent-sessions")]
    pub no_sessions: bool,
    /// Your answer to the second question, "Sophia Compute can keep a record
    /// of each Agent run in the graph `grapevine`: who answered, when, with
    /// which model, how many turns. Never the text of a message. Keep run
    /// records?": yes. Without either flag and without a terminal, the
    /// earlier answer stands.
    #[arg(long = "keep-run-records", conflicts_with = "no_records")]
    pub keep_records: bool,
    /// The same question: no (an earlier consent is withdrawn; chat and the
    /// Agent's replies work the same).
    #[arg(long = "no-run-records")]
    pub no_records: bool,
    #[command(flatten)]
    pub common: Common,
    #[command(flatten)]
    pub engine: Engine,
}

#[derive(Debug, Clone, Args)]
pub struct VehicleArgs {
    /// The graph to bind (default: SOPHIA_GRAPH, else `sophia graph use`).
    #[arg(long, value_name = "GRAPH")]
    pub graph: Option<String>,
    #[command(flatten)]
    pub door: DoorArgs,
    /// Passed to vehicle as they are: a vehicle verb and its flags. sophia's
    /// own flags (--door, --graph, ...) go before the vehicle verb.
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "VEHICLE ARGS"
    )]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct GraphUseArgs {
    pub graph: String,
    #[command(flatten)]
    pub door: DoorArgs,
}

/// A door and a graph: `--graph`, else SOPHIA_GRAPH, else the door's
/// default (`sophia graph use`).
#[derive(Debug, Clone, Args)]
pub struct GraphArgs {
    /// The graph (default: SOPHIA_GRAPH, else `sophia graph use`).
    #[arg(long, value_name = "GRAPH")]
    pub graph: Option<String>,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum DocFormat {
    Markdown,
    Xml,
}

impl DocFormat {
    pub fn name(self) -> &'static str {
        match self {
            DocFormat::Markdown => "markdown",
            DocFormat::Xml => "xml",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum DocVerb {
    /// The graph's documents (or one folder's).
    Ls(DocLsArgs),
    /// Print a document (markdown by default) and nothing else.
    Read(DocReadArgs),
    /// Create or replace a document from stdin or --file.
    Write(DocWriteArgs),
    /// Append to a document from stdin or --file.
    Append(DocAppendArgs),
    /// Delete a document (needs --yes).
    Rm(DocRmArgs),
    /// The document's snapshots, newest first, each wipe marked.
    History(DocHistoryArgs),
    /// Write a snapshot's content back as a new revision (needs --yes;
    /// without it, shows what would change and exits 2).
    Restore(DocRestoreArgs),
}

#[derive(Debug, Clone, Args)]
pub struct DocHistoryArgs {
    pub id: String,
    /// At most this many snapshots (1 to 200).
    #[arg(long, default_value_t = 50)]
    pub limit: u32,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct DocRestoreArgs {
    pub id: String,
    /// The snapshot to bring back (an id from `sophia doc history`).
    #[arg(long, value_name = "SNAPSHOT")]
    pub at: String,
    /// Write it. Without --yes: show what would change and the command
    /// that confirms it, exit 2. --yes alone replaces only an empty note.
    #[arg(long)]
    pub yes: bool,
    /// With --yes: write only while the note is still at this revision
    /// (the one the preview printed); a note that has moved on is refused.
    #[arg(long, value_name = "N", requires = "yes")]
    pub revision: Option<u64>,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct DocLsArgs {
    /// Only this folder's documents.
    #[arg(long, value_name = "FOLDER")]
    pub folder: Option<String>,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct DocReadArgs {
    pub id: String,
    #[arg(long, value_enum, default_value_t = DocFormat::Markdown)]
    pub format: DocFormat,
    /// Read this snapshot (an id from `sophia doc history`) instead of now.
    #[arg(long, value_name = "SNAPSHOT")]
    pub at: Option<String>,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct DocWriteArgs {
    pub id: String,
    /// The title (default: kept when replacing; the id when creating).
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long, value_enum, default_value_t = DocFormat::Markdown)]
    pub format: DocFormat,
    /// Read the body from this file (default: stdin).
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct DocAppendArgs {
    pub id: String,
    #[arg(long, value_enum, default_value_t = DocFormat::Markdown)]
    pub format: DocFormat,
    /// Read the text from this file (default: stdin).
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct DocRmArgs {
    pub id: String,
    /// Confirm the deletion.
    #[arg(long)]
    pub yes: bool,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct FindArgs {
    /// The words to look for.
    pub text: String,
    #[arg(long, default_value_t = 10)]
    pub limit: u32,
    /// Also use the semantic index (needs the embedding service to have built one).
    #[arg(long)]
    pub semantic: bool,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct RunArgs {
    /// The plan document's id.
    pub document: String,
    /// The run's model, provider/model (a step's own model wins):
    /// llamacpp/qwen3.8-27b, anthropic/claude-opus-5-5.
    #[arg(long, value_name = "PROVIDER/MODEL")]
    pub model: Option<String>,
    /// Refuse to start unless the plan's digest is still this one.
    #[arg(long)]
    pub digest: Option<String>,
    /// The plan's inputs, a JSON object.
    #[arg(long, value_name = "JSON")]
    pub inputs: Option<String>,
    /// Follow the run until it ends, as `sophia follow` does.
    #[arg(long)]
    pub follow: bool,
    /// With --follow, print only the end.
    #[arg(long, short = 'q')]
    pub quiet: bool,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct FollowArgs {
    /// The run's id.
    pub run: String,
    /// Print only the end (no progress on stderr).
    #[arg(long, short = 'q')]
    pub quiet: bool,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Clone, Args)]
pub struct ResultsArgs {
    /// The run's id.
    pub run: String,
    /// Only this step (its id or label).
    #[arg(long)]
    pub step: Option<String>,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Clone, Args)]
pub struct RunsArgs {
    /// Only this plan document's runs.
    #[arg(long, value_name = "DOCUMENT")]
    pub doc: Option<String>,
    #[arg(long, default_value_t = 10)]
    pub limit: u32,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct StopArgs {
    /// The run's id.
    pub run: String,
    /// Why, recorded with the run.
    #[arg(long)]
    pub reason: Option<String>,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Clone, Args)]
pub struct QueryArgs {
    /// The SPARQL (or use --file).
    pub sparql: Option<String>,
    /// Read the SPARQL from this file.
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    #[command(flatten)]
    pub graph: GraphArgs,
}

#[derive(Debug, Clone, Args)]
pub struct GraphExportArgs {
    pub graph: String,
    /// The file to write (atomically: a temporary file, then a rename).
    #[arg(long, value_name = "FILE")]
    pub out: PathBuf,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Clone, Args)]
pub struct GraphImportArgs {
    /// An export (RDF) or a "mnemosyne-graph-export" archive (.tar.gz).
    pub file: PathBuf,
    /// The new graph's id (default: the one the file names).
    #[arg(long = "as", value_name = "GRAPH")]
    pub as_graph: Option<String>,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Clone, Args)]
pub struct GraphIdArgs {
    pub id: String,
    #[command(flatten)]
    pub door: DoorArgs,
}

#[derive(Debug, Clone, Args)]
pub struct GraphNewArgs {
    pub id: String,
    #[arg(long)]
    pub title: Option<String>,
    #[command(flatten)]
    pub door: DoorArgs,
}

/// Not offered by this door.
pub const EXIT_NOT_OFFERED: i32 = 3;
/// Refused by a role or a binding.
pub const EXIT_REFUSED: i32 = 4;

/// An error that carries its exit code.
#[derive(Debug)]
pub struct Coded {
    pub code: i32,
    pub message: String,
}

impl Coded {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Coded {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Coded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Coded {}

/// The exit code for a failed verb, from typed errors only:
/// - a [`Coded`] error's own code;
/// - an [`UpstreamError`](crate::backend::UpstreamError) from the remote
///   layer: HTTP 403, JSON-RPC -32003 (missing scope) and -32004 (bound to
///   another graph) are 4, refused by a role or a binding; JSON-RPC -32601
///   (method not found) is 3, not offered by this door;
/// - else 1. No message text is matched.
pub fn exit_code_for(err: &anyhow::Error) -> i32 {
    for cause in err.chain() {
        if let Some(c) = cause.downcast_ref::<Coded>() {
            return c.code;
        }
        if let Some(u) = cause.downcast_ref::<crate::backend::UpstreamError>() {
            return match (u.http_status, u.rpc_code) {
                (Some(403), _) => EXIT_REFUSED,
                (None, Some(-32003 | -32004)) => EXIT_REFUSED,
                (None, Some(-32601)) => EXIT_NOT_OFFERED,
                _ => 1,
            };
        }
    }
    1
}

/// Write to stdout; a closed pipe (`sophia call ... | head`) is not an error.
fn print_out(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{text}").and_then(|()| out.flush());
}

#[derive(Debug, Clone, Args)]
pub struct DoctorArgs {
    #[command(flatten)]
    pub common: Common,
    /// The `gardend` binary to check for (default: beside this program, then PATH).
    #[arg(long, env = "SOPHIA_MCP_GARDEN_BIN", value_name = "PATH")]
    pub garden_bin: Option<PathBuf>,
    /// Find documents whose newest revision removed everything while an
    /// earlier one had content (the 0.1.4 wipe). Exit 0 when none are
    /// flagged, 1 when some are (the findings are on stdout either way).
    #[arg(long)]
    pub wiped: bool,
    /// With --wiped: this graph (default: SOPHIA_GRAPH, else `sophia graph use`).
    #[arg(
        long,
        value_name = "GRAPH",
        requires = "wiped",
        conflicts_with = "all_graphs"
    )]
    pub graph: Option<String>,
    /// With --wiped: every graph the door shows.
    #[arg(long, requires = "wiped")]
    pub all_graphs: bool,
    /// With --wiped: also read the receipt ledger (source_pull) for stuck
    /// creates. Not on the released 0.1.4 engine: a pull there wipes again.
    #[arg(long, requires = "wiped")]
    pub ledger: bool,
    /// With --wiped: the door (default: SOPHIA_DOOR, else `sophia door use`, else local).
    #[arg(long, value_name = "NAME|URL", requires = "wiped")]
    pub door: Option<String>,
}

/// What a verb did: its exit code, and what to print.
pub struct Outcome {
    pub code: i32,
    pub json: Value,
    pub text: String,
    /// The text is the verb's result (stdout, whatever the code); false for
    /// a failure to do the work (stderr).
    pub result: bool,
}

impl Outcome {
    pub fn ok(json: Value, text: impl Into<String>) -> Self {
        Outcome {
            code: 0,
            json,
            text: text.into(),
            result: true,
        }
    }
    pub fn failed(json: Value, text: impl Into<String>) -> Self {
        Outcome {
            code: 1,
            json,
            text: text.into(),
            result: false,
        }
    }
    /// A result with a non-zero exit code a script branches on (findings,
    /// a preview that needs --yes): printed on stdout like any result.
    pub fn result(code: i32, json: Value, text: impl Into<String>) -> Self {
        Outcome {
            code,
            json,
            text: text.into(),
            result: true,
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
            agent: None,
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
    let matches = match manifest::apply(SophiaCli::command()).try_get_matches() {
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
            if let Err(e) = door_for_mcp(&mut cli).await {
                eprintln!("Error: {e:#}");
                return 1;
            }
            match crate::app::run(cli).await {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("Error: {e:#}");
                    1
                }
            }
        }
        Verb::Chat(a) if !a.door.common.json => dispatch_vehicle(&a, false).await,
        Verb::Ride(a) if !a.door.common.json => dispatch_vehicle(&a, true).await,
        verb => {
            crate::app::init_tracing("warn");
            let json = verb_json(&verb);
            let outcome = match run_verb(verb).await {
                Ok(outcome) => outcome,
                Err(e) => {
                    let code = exit_code_for(&e);
                    Outcome {
                        code,
                        json: json!({"ok": false, "exitCode": code, "error": format!("{e:#}")}),
                        text: format!("sophia: {e:#}"),
                        result: false,
                    }
                }
            };
            if json {
                print_out(&outcome.json.to_string());
            } else if outcome.code == 0 || outcome.result {
                if !outcome.text.is_empty() {
                    print_out(&outcome.text);
                }
            } else {
                eprintln!("{}", outcome.text);
            }
            outcome.code
        }
    }
}

async fn dispatch_vehicle(a: &VehicleArgs, ride: bool) -> i32 {
    crate::app::init_tracing("warn");
    match vehicle::run(a, ride).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("sophia: {e:#}");
            exit_code_for(&e)
        }
    }
}

/// `sophia mcp --backend <door name>` (or SOPHIA_DOOR naming one): use that
/// door's URL, its owner when `--owner` is not given, and its stored token
/// when no `--token` / SOPHIA_TOKEN is. With `--graph` and still no owner
/// (for a door name or a base URL), the owner comes from the door's
/// `/me/capabilities`, the way the `sophia` verbs choose it.
async fn door_for_mcp(cli: &mut Cli) -> anyhow::Result<()> {
    let name = cli.backend.trim().to_string();
    if cli.is_local() {
        return Ok(());
    }
    if !doors::is_url(&name) {
        let dir = doors::config_dir_for_process()?;
        let door = doors::resolve(Some(&name), &|_| None, &dir)?;
        cli.backend = door.url.clone().unwrap_or_default();
        if cli.owner.is_none() {
            cli.owner = door.owner.clone();
        }
        // A personal API key is the credential; a stored login is not added
        // beside it. (The door refuses keys on /me/capabilities, so with a key
        // the owner comes from list_graphs when the backend connects.)
        if cli.token.is_none() && cli.api_key.is_none() {
            cli.token = door.stored_token.clone();
        }
    }
    let base = cli.backend.trim().trim_end_matches('/').to_string();
    if cli.owner.is_none() && cli.graph.is_some() && !base.ends_with("/mcp") {
        if let Some(token) = cli.token.clone() {
            let caps = doors::probe(&base, &token, std::time::Duration::from_secs(15)).await?;
            cli.owner = doors::owner_from(None, caps.as_ref());
            if let Some(o) = &cli.owner {
                tracing::info!(owner = %o, "owner from the door's /me/capabilities");
            }
        }
    }
    Ok(())
}

fn verb_json(verb: &Verb) -> bool {
    match verb {
        Verb::Mcp(_) => false,
        Verb::Home(c) | Verb::Down(c) | Verb::Status(c) => c.json,
        Verb::Up(v) => v.common.json,
        Verb::Doctor(a) => a.common.json,
        Verb::Token(TokenVerb::New(a)) => a.token.common.json,
        Verb::Token(TokenVerb::Ls(a)) => a.token.common.json,
        Verb::Token(TokenVerb::Revoke(a)) => a.token.common.json,
        Verb::Connect(a) => a.token.common.json,
        Verb::Open(v) => v.common.json,
        Verb::Logs(a) => a.common.json,
        Verb::Uninstall(a) => a.common.json,
        Verb::Door(DoorVerb::Add(a)) => a.common.json,
        Verb::Door(DoorVerb::Ls(c)) => c.json,
        Verb::Door(DoorVerb::Use(a)) | Verb::Door(DoorVerb::Rm(a)) => a.common.json,
        Verb::Login(a) => a.common.json,
        Verb::Logout(a) => a.common.json,
        Verb::Graph(GraphVerb::Ls(a)) => a.common.json,
        Verb::Graph(GraphVerb::Info(a)) => a.door.common.json,
        Verb::Graph(GraphVerb::New(a)) => a.door.common.json,
        Verb::Graph(GraphVerb::Export(a)) => a.door.common.json,
        Verb::Graph(GraphVerb::Use(a)) => a.door.common.json,
        Verb::Doc(DocVerb::Ls(a)) => a.graph.door.common.json,
        Verb::Doc(DocVerb::Read(a)) => a.graph.door.common.json,
        Verb::Doc(DocVerb::Write(a)) => a.graph.door.common.json,
        Verb::Doc(DocVerb::Append(a)) => a.graph.door.common.json,
        Verb::Doc(DocVerb::Rm(a)) => a.graph.door.common.json,
        Verb::Doc(DocVerb::History(a)) => a.graph.door.common.json,
        Verb::Doc(DocVerb::Restore(a)) => a.graph.door.common.json,
        Verb::Find(a) => a.graph.door.common.json,
        Verb::Query(a) => a.graph.door.common.json,
        Verb::Run(a) => a.graph.door.common.json,
        Verb::Follow(a) => a.door.common.json,
        Verb::Results(a) => a.door.common.json,
        Verb::Runs(a) => a.graph.door.common.json,
        Verb::Stop(a) => a.door.common.json,
        Verb::Chat(a) | Verb::Ride(a) => a.door.common.json,
        Verb::Grapevine(GrapevineVerb::Setup(a)) => a.common.json,
        Verb::Grapevine(GrapevineVerb::Status(a)) | Verb::Grapevine(GrapevineVerb::Off(a)) => {
            a.common.json
        }
        Verb::Graph(GraphVerb::Import(a)) => a.door.common.json,
        Verb::Graph(GraphVerb::Backup(a)) => a.door.common.json,
        Verb::Graph(GraphVerb::Restore(a)) => a.door.common.json,
        Verb::Call(a) => a.door.common.json,
        Verb::Commands(c) => c.json,
        Verb::Skill(a) => a.common.json,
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
        Verb::Token(t) => token::run(&t).await,
        Verb::Connect(a) => connect::run(&a),
        Verb::Open(v) => open::run(&v).await,
        Verb::Logs(a) => logs::run(&a),
        Verb::Uninstall(a) => uninstall::run(&a).await,
        Verb::Door(d) => door_cmd::run(&d),
        Verb::Login(a) => door_cmd::login(&a),
        Verb::Logout(a) => door_cmd::logout(&a),
        Verb::Graph(GraphVerb::Export(a)) => travel::export(&a).await,
        Verb::Doc(d) => docs::run(&d).await,
        Verb::Find(a) => search::find(&a).await,
        Verb::Query(a) => search::query(&a).await,
        Verb::Run(a) => runs::run(&a).await,
        Verb::Follow(a) => runs::follow(&a).await,
        Verb::Results(a) => runs::results(&a).await,
        Verb::Runs(a) => runs::runs(&a).await,
        Verb::Stop(a) => runs::stop(&a).await,
        Verb::Grapevine(g) => grapevine::run(&g).await,
        Verb::Chat(_) | Verb::Ride(_) => Err(Coded::new(
            2,
            "put --json after the vehicle verb (`sophia chat sessions --json`); it is vehicle's flag",
        )
        .into()),
        Verb::Graph(GraphVerb::Import(a)) => travel::import(&a).await,
        Verb::Graph(GraphVerb::Backup(a)) => backup::backup(&a).await,
        Verb::Graph(GraphVerb::Restore(a)) => backup::restore(&a).await,
        Verb::Graph(g) => graph::run(&g).await,
        Verb::Commands(_) => {
            let m = manifest::manifest();
            let unproven = manifest::COMMANDS
                .iter()
                .filter(|c| c.proofs.is_empty())
                .count();
            let mut text = manifest::COMMANDS
                .iter()
                .map(|c| {
                    format!(
                        "{:<16} {:<11} {}",
                        c.path.join(" "),
                        c.hosts.join(","),
                        manifest::help_line(c)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            text.push_str(&format!(
                "\n{} verbs, {unproven} unproven.",
                manifest::COMMANDS.len()
            ));
            Ok(Outcome::ok(m, text))
        }
        Verb::Skill(a) => {
            let md = manifest::skill_md();
            match &a.out {
                None => Ok(Outcome::ok(json!({"skill": md}), md.trim_end().to_string())),
                Some(dir) => {
                    std::fs::create_dir_all(dir)?;
                    let path = dir.join("SKILL.md");
                    std::fs::write(&path, &md)?;
                    Ok(Outcome::ok(
                        json!({"written": path.display().to_string(), "lines": md.lines().count()}),
                        format!("Wrote {} ({} lines).", path.display(), md.lines().count()),
                    ))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upstream(http: Option<u16>, rpc: Option<i64>) -> anyhow::Error {
        anyhow::Error::from(crate::backend::UpstreamError {
            http_status: http,
            rpc_code: rpc,
            method: "tools/call".into(),
            message: "refused".into(),
        })
        // As it reaches main: wrapped in context, like `call` does.
        .context("tool read_document")
    }

    #[test]
    fn exit_codes_come_from_the_typed_upstream_error() {
        assert_eq!(exit_code_for(&upstream(Some(403), None)), EXIT_REFUSED);
        assert_eq!(exit_code_for(&upstream(None, Some(-32003))), EXIT_REFUSED);
        assert_eq!(exit_code_for(&upstream(None, Some(-32004))), EXIT_REFUSED);
        assert_eq!(
            exit_code_for(&upstream(None, Some(-32601))),
            EXIT_NOT_OFFERED
        );
        assert_eq!(exit_code_for(&upstream(Some(500), None)), 1);
        assert_eq!(exit_code_for(&upstream(None, Some(-32602))), 1);
        assert_eq!(exit_code_for(&upstream(Some(401), None)), 1);
        // Text alone decides nothing.
        let text_only = anyhow::anyhow!("backend returned HTTP 403 for tools/call: x");
        assert_eq!(exit_code_for(&text_only), 1);
        assert_eq!(
            exit_code_for(&Coded::new(EXIT_NOT_OFFERED, "no create").into()),
            EXIT_NOT_OFFERED
        );
    }

    #[test]
    fn the_upstream_error_prints_as_before() {
        let e = crate::backend::UpstreamError {
            http_status: Some(403),
            rpc_code: None,
            method: "tools/call".into(),
            message: "nope".into(),
        };
        assert_eq!(
            e.to_string(),
            "backend returned HTTP 403 Forbidden for tools/call: nope"
        );
        let e = crate::backend::UpstreamError {
            http_status: None,
            rpc_code: Some(-32004),
            method: "tools/call".into(),
            message: "bound".into(),
        };
        assert_eq!(
            e.to_string(),
            "backend JSON-RPC error -32004 for tools/call: bound"
        );
    }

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
