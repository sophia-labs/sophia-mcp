//! CLI + configuration.
//!
//! `sophia-mcp` with no args aims at a LOCAL headless garden (the out-of-the-box
//! hero). `sophia-mcp --backend <url>` points at an existing backend (a platform-next
//! gateway cell `/o/{owner}/g/{id}/mcp`, or any garden loopback `/mcp`).

use std::path::PathBuf;

use clap::parser::ValueSource;
use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand};
use reqwest::header::{HeaderName, HeaderValue};

/// Stdio MCP server that proxies to a Mnemosyne/garden backend.
///
/// Graph tools are autopopulated from the backend (tools/list + tools/call
/// passthrough). Sophia MCP also owns optional process-local mode controls.
#[derive(Debug, Clone, Parser)]
#[command(name = "sophia-mcp", version, about, long_about = None)]
pub struct Cli {
    /// Optional subcommand. With none, sophia-mcp serves MCP over stdio.
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Backend selector. Either the literal `local` (start + proxy to a headless
    /// garden on this machine) or a URL to an existing backend's MCP endpoint
    /// (e.g. `https://gw.example` with `--owner` + `--graph`, or
    /// `http://127.0.0.1:8086/mcp`). Defaults to `local`. Env `SOPHIA_DOOR`
    /// (or the older `SOPHIA_MCP_BACKEND`; `SOPHIA_DOOR` wins).
    #[arg(long, default_value = "local", env = "SOPHIA_MCP_BACKEND")]
    pub backend: String,

    /// Bearer token for a REMOTE backend. For a platform-next gateway this is a
    /// Cognito JWT, a dev token, or the shared service token (`PN_SERVICE_TOKEN`
    /// / `MNEMOSYNE_SERVICE_TOKEN`). For `--backend local` it is the client
    /// token to attach with (e.g. from `sophia token new`); without one the
    /// home's owner key is used.
    ///
    /// Env `SOPHIA_TOKEN` (or the older `SOPHIA_MCP_TOKEN`; `SOPHIA_TOKEN`
    /// wins). Prefer an env var over this flag: a token passed on the command
    /// line is visible to anyone who can list this machine's processes (`ps`,
    /// `/proc`, a process-list API) for as long as sophia-mcp runs, and often
    /// ends up in shell history too. The flag keeps working — for one-off
    /// local testing, or an environment that already isolates argv — but the
    /// env var is the one to reach for by default.
    #[arg(long, env = "SOPHIA_MCP_TOKEN", hide_env_values = true)]
    pub token: Option<String>,

    /// A personal API key for the hosted door (`sph_ak1_…`, made by
    /// `POST /me/api-keys`), sent as `Authorization: Bearer <key>`. With it,
    /// `--backend` defaults to `https://api.garden.sophia-labs.com`, `--owner`
    /// may be left out when `--graph` is listed under one owner, nothing is
    /// sent to the graph at start, and the graph wakes on its first tool call.
    /// Env `SOPHIA_API_KEY`. Prefer the env var: a key on the command line is
    /// visible to anyone who can list this machine's processes. Not for
    /// `--backend local`; do not combine with `--token` or `--on-behalf-of`.
    #[arg(
        long,
        env = "SOPHIA_API_KEY",
        hide_env_values = true,
        value_name = "KEY"
    )]
    pub api_key: Option<String>,

    /// Extra HTTP header for a REMOTE backend, as `'Name: value'`. Repeatable.
    /// Sent on every request to the `--backend` (a direct `/mcp`, or every
    /// gateway path) and nowhere else: not to `--sub` MCPs, and never across
    /// a redirect, since sophia-mcp follows none. Env `SOPHIA_MCP_HEADERS`
    /// adds more, one `Name: value` per line or `;`-separated (use `--header`
    /// for a value that contains `;`). A name given twice across all sources
    /// is refused, as are the headers sophia-mcp sets itself (`Authorization`:
    /// use `SOPHIA_MCP_TOKEN`; `Origin`, `x-pn-on-behalf-of`, `X-User-ID`) and
    /// HTTP framing headers. Values are never logged. Ignored for
    /// `--backend local`.
    #[arg(long = "header", value_name = "NAME: VALUE")]
    pub headers: Vec<String>,

    /// Cloudflare Access service-token Client ID, sent as
    /// `CF-Access-Client-Id` to a REMOTE backend behind Cloudflare Access.
    /// Needs `--cf-access-client-secret` too. The Access application needs a
    /// policy with action Service Auth that includes this token.
    #[arg(long, env = "CF_ACCESS_CLIENT_ID", value_name = "ID")]
    pub cf_access_client_id: Option<String>,

    /// Cloudflare Access service-token Client Secret, sent as
    /// `CF-Access-Client-Secret`. Prefer the env var: a secret on the command
    /// line is visible to anyone who can list this machine's processes.
    #[arg(
        long,
        env = "CF_ACCESS_CLIENT_SECRET",
        value_name = "SECRET",
        hide_env_values = true
    )]
    pub cf_access_client_secret: Option<String>,

    /// A short name for this agent (for example `Reviewer-2`), sent as
    /// `x-sophia-agent` on every request so that its writes, comments and
    /// history entries say which agent made them. It is a claim, not a proof:
    /// the server records the label beside the user and the connected app it
    /// knows, shows it as claimed, and never lets it change what you may do. Use
    /// it when several agents share one credential. A single call can still pass
    /// its own `agentLabel` argument, which wins.
    #[arg(long, env = "SOPHIA_MCP_AGENT", value_name = "LABEL")]
    pub agent: Option<String>,

    /// Service-auth "on behalf of" subject. When set against a gateway, sophia-mcp
    /// sends `x-pn-on-behalf-of: <sub>` and the gateway runs its own per-graph
    /// ACL for that end-user. Use with a service token in `--token`.
    #[arg(long, env = "SOPHIA_MCP_ON_BEHALF_OF")]
    pub on_behalf_of: Option<String>,

    /// Fallback user id side-channel (`X-User-ID`) for hosted/sidecar auth modes
    /// where the bearer is opaque. Only sent when `--on-behalf-of` is NOT set.
    #[arg(long, env = "SOPHIA_MCP_USER_ID")]
    pub user_id: Option<String>,

    /// Local graph id. A remote cloud-2 gateway requires this together with
    /// `--owner`; sophia-mcp proves discovery via `/control/mcp`, activates the
    /// tuple, and binds `<base>/o/<owner>/g/<graph>/mcp`. For
    /// LOCAL it selects the default graph the agent operates on (advisory;
    /// graph selection inside one local profile is via the graph tools).
    #[arg(long, env = "SOPHIA_MCP_GRAPH")]
    pub graph: Option<String>,

    /// Stable typed graph owner (`user:<subject>`) for a remote cloud-2
    /// gateway. Remote base URLs require both owner and graph so a local graph
    /// name is never treated as globally unique.
    #[arg(long, env = "SOPHIA_MCP_OWNER")]
    pub owner: Option<String>,

    /// Optional preset: declare a canonical agt:Agent (`agent-<hex>`) in
    /// `--graph` at startup, exactly as if the client called
    /// `sophia_agent_declare` first. Without it, any graph-bound session can
    /// declare (or clear) an agent at runtime. Requires --graph.
    #[arg(long, env = "SOPHIA_MCP_AGENT_ID")]
    pub agent_id: Option<String>,

    /// Milliseconds a read of the declared agent's modes counts as current;
    /// tools/list and tools/call re-read the graph once it is older.
    #[arg(long, default_value_t = 3000, env = "SOPHIA_MCP_MODE_CACHE_TTL_MS")]
    pub mode_cache_ttl_ms: u64,

    /// Milliseconds between background re-reads of the declared agent's
    /// modes, so graph edits reach the client as tools/list_changed without a
    /// call. 0 disables the poller.
    /// Unset: 15000 for the local backend, 0 for a remote one (a poll would
    /// hold a hosted graph awake; modes are re-read on `tools/list` and
    /// `tools/call` within the cache TTL instead).
    #[arg(long, env = "SOPHIA_MCP_MODE_POLL_MS")]
    pub mode_poll_ms: Option<u64>,

    /// Allow sending a bearer token (`--token`/`SOPHIA_MCP_TOKEN`, a sub's
    /// `--sub-token`, or the gateway service token) over plain `http://` to a
    /// non-loopback host. Default `false`: sophia-mcp refuses to build a
    /// client that would ship a real credential in the clear to anything
    /// that isn't 127.0.0.0/8, `::1`, or `localhost` — those stay allowed
    /// unconditionally (the LOCAL backend's whole mechanism). Use `https://`
    /// instead where you can; reach for this only for a deliberately
    /// plaintext internal deployment.
    #[arg(long, default_value_t = false, env = "SOPHIA_MCP_ALLOW_INSECURE_HTTP")]
    pub allow_insecure_http: bool,

    // ---- REMOTE gateway knobs ----
    /// Seconds to wait for a graph cell to become ROUTABLE (activation
    /// `phase: ready` AND a successful MCP `initialize` on the cell path)
    /// before a request is answered with a truthful JSON-RPC error carrying the
    /// last observed activation state. Waking a dormant cell takes minutes.
    /// Gateway-only (LOCAL and direct `/mcp` have no activation concept).
    #[arg(long, default_value_t = 300, env = "SOPHIA_MCP_ACTIVATION_TIMEOUT")]
    pub activation_timeout: u64,

    /// Seconds between activation polls (`GET /activations/{id}`) and between
    /// retries of a cell path that answered 202/502/503. Gateway-only.
    #[arg(long, default_value_t = 2, env = "SOPHIA_MCP_ACTIVATION_POLL")]
    pub activation_poll: u64,

    /// Per-request ceiling (seconds) for any single HTTP request — the whole
    /// request: connect, send, and read the full response. Applies to every
    /// backend (LOCAL's proxy to gardend's loopback, a direct `--backend
    /// <url>/mcp`, every sub-MCP, and the gateway). Against a gateway,
    /// activation-wait requests are additionally bounded by the remaining
    /// `--activation-timeout`, so a hung upstream can never stretch a wait
    /// past its budget.
    #[arg(long, default_value_t = 120, env = "SOPHIA_MCP_REQUEST_TIMEOUT")]
    pub request_timeout: u64,

    /// If the gateway answers HTTP 404 for `POST {base}/control/mcp`, also try
    /// the unified `{base}/mcp` for the control-plane tools. Off by default:
    /// today's gateway serves control tools only at `/control/mcp`.
    /// Gateway-only.
    #[arg(long, default_value_t = false, env = "SOPHIA_MCP_UNIFIED_MCP_FALLBACK")]
    pub unified_mcp_fallback: bool,

    /// Wake the bound graph as soon as sophia-mcp starts (one `activate`
    /// request, then a background wait for the cell), the way 0.7.0 and
    /// earlier did. Default off: a hosted graph sleeps until the first tool
    /// call, so a session that never calls a graph tool never wakes it.
    /// Gateway-only.
    #[arg(long, default_value_t = false, env = "SOPHIA_MCP_WARM")]
    pub warm: bool,

    /// Directory for the saved tool catalog of a hosted graph, so `tools/list`
    /// at client start does not wake it. Default `~/.sophia-mcp/cache`.
    /// Gateway-only.
    #[arg(long, env = "SOPHIA_MCP_CACHE_DIR", value_name = "DIR")]
    pub cache_dir: Option<PathBuf>,

    // ---- LOCAL backend knobs (ignored for remote) ----
    /// The Sophia home: the profile directory of the one engine that serves
    /// it. Without this flag: env `SOPHIA_HOME`, then the older
    /// `SOPHIA_MCP_PROFILE_DIR` and `GARDEN_PROFILE_DIR`, then `~/sophia` if it
    /// exists, then the engine's OS default profile if it exists, then
    /// `~/sophia`. `sophia-mcp home` prints which applied.
    #[arg(long, global = true, value_name = "DIR")]
    pub profile_dir: Option<PathBuf>,

    /// The MCP tool profile: `all` (every tool the backend lists, the
    /// default), `daily` (about ten tools for the daily loop: list graphs,
    /// orient, list/read/write/append documents, search, SPARQL) or `read`
    /// (the read-only part of daily). Filters `tools/list` and refuses calls
    /// outside it, for any backend.
    #[arg(long = "tools", env = "SOPHIA_MCP_TOOLS", default_value = "all", value_name = "PROFILE",
          value_parser = |s: &str| crate::backend::profile::Profile::parse(s).map(|p| p.name().to_string()))]
    pub tools: String,

    /// Run a private engine for this client only (the pre-0.7 behaviour),
    /// stopped when this client exits. Without it, the client attaches to
    /// the engine serving the home, or starts one that stays running.
    #[arg(long, default_value_t = false)]
    pub ephemeral: bool,

    /// Path to the `gardend` binary for the LOCAL backend. If unset, sophia-mcp looks
    /// for a `gardend` next to its own binary, then at the sibling garden checkout's
    /// headless example target — `../garden/src-tauri/target/release/examples/gardend`
    /// relative to the current directory (falling back to the `debug` variant) —
    /// then finally on `PATH` (see `backend::local::resolve_gardend_bin_from`).
    #[arg(long, env = "SOPHIA_MCP_GARDEN_BIN")]
    pub garden_bin: Option<PathBuf>,

    /// Port for a LOCAL engine this client starts. Unset: the engine's
    /// usual 7674 if nothing listens there, else an OS-assigned port. `0` =
    /// OS-assigned. Ignored when an engine already serves the home.
    /// (`--ephemeral` with it unset: OS-assigned.)
    #[arg(long, env = "SOPHIA_MCP_LOCAL_PORT")]
    pub local_port: Option<u16>,

    /// Seconds to wait for a LOCAL engine to come up (discovery record and
    /// `/health`) before giving up.
    #[arg(long, default_value_t = 30, env = "SOPHIA_MCP_LOCAL_HEALTH_TIMEOUT")]
    pub local_health_timeout: u64,

    // ---- Sub-MCPs (composed above ANY backend: local, remote, or gateway) ----
    /// Mount a namespaced sub-MCP: `<prefix>=<url>`, e.g. `layout=http://127.0.0.1:5199/mcp`.
    /// Repeatable. Its bare tool names (`world`, `moves`, …) are exposed to the
    /// agent as `<prefix>_<name>` (`layout_world`); a `tools/call` whose name
    /// starts with `<prefix>_` routes there, bare name, arguments untouched. A
    /// sub that fails its one `tools/list` probe at start is skipped (logged to
    /// stderr, never the token) — the rest of the catalog still serves. `prefix`
    /// must match `[a-z][a-z0-9]*`. Env `SOPHIA_MCP_SUBS` is a comma-separated
    /// list of the same `prefix=url` pairs.
    #[arg(long = "sub", env = "SOPHIA_MCP_SUBS", value_delimiter = ',')]
    pub subs: Vec<String>,

    /// Bearer token for one sub-MCP: `<prefix>=<token>`. Repeatable. Sent only
    /// on requests to that sub — never to the primary backend or any other sub.
    /// A prefix with no matching `--sub` is harmless (unused). Env
    /// `SOPHIA_MCP_SUB_TOKENS` is a comma-separated list of the same
    /// `prefix=token` pairs.
    #[arg(
        long = "sub-token",
        env = "SOPHIA_MCP_SUB_TOKENS",
        value_delimiter = ',',
        hide_env_values = true
    )]
    pub sub_tokens: Vec<String>,

    /// Acting user for a gateway-backed sub-MCP: `<prefix>=<subject>`. Sent as
    /// `x-pn-on-behalf-of` only to that sub, alongside its own bearer token.
    /// Do not infer this from the primary backend: sub endpoints have separate
    /// credentials and may be unrelated services.
    #[arg(
        long = "sub-on-behalf-of",
        env = "SOPHIA_MCP_SUB_ON_BEHALF_OF",
        value_delimiter = ','
    )]
    pub sub_on_behalf_of: Vec<String>,
}

/// Non-serving subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Replace this binary with the newest GitHub Release (checksum-verified).
    /// Set SOPHIA_MCP_UPDATE_URL to use a fork or mirror.
    Update {
        /// Only report whether a newer release exists; change nothing.
        #[arg(long)]
        check: bool,
    },
    /// Print the Sophia home this client would use, and the rule that chose
    /// it. Changes nothing.
    Home {
        /// Print `{"home": ..., "rule": ..., "reason": ...}`.
        #[arg(long)]
        json: bool,
    },
}

/// Env names that override their older equivalents (`SOPHIA_MCP_BACKEND`,
/// `SOPHIA_MCP_TOKEN`).
pub const ENV_SOPHIA_DOOR: &str = "SOPHIA_DOOR";
pub const ENV_SOPHIA_TOKEN: &str = "SOPHIA_TOKEN";

/// The hosted front door, used when a personal API key is given and no
/// backend is.
pub const DEFAULT_HOSTED_BASE: &str = "https://api.garden.sophia-labs.com";

/// The bearer a remote backend gets, and whether it is a personal API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    pub bearer: Option<String>,
    pub is_api_key: bool,
}

impl Cli {
    /// Is the LOCAL backend selected?
    pub fn is_local(&self) -> bool {
        self.backend.eq_ignore_ascii_case("local")
    }

    /// Extra headers for a REMOTE backend, from `SOPHIA_MCP_HEADERS`,
    /// `--header` and the Cloudflare Access pair, in that order (see
    /// [`resolve_extra_headers`]).
    pub fn resolved_extra_headers(&self) -> anyhow::Result<Vec<(HeaderName, HeaderValue)>> {
        let env = match std::env::var(HEADERS_ENV) {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                anyhow::bail!("{HEADERS_ENV} is not valid UTF-8")
            }
        };
        resolve_extra_headers(
            env.as_deref(),
            &self.headers,
            self.cf_access_client_id.as_deref(),
            self.cf_access_client_secret.as_deref(),
        )
    }

    /// The `x-sophia-agent` header for `--agent`, if one was given and is not blank.
    pub fn agent_header(&self) -> Option<(HeaderName, HeaderValue)> {
        let value = agent_header_value(self.agent.as_deref()?)?;
        Some((HeaderName::from_static("x-sophia-agent"), value))
    }

    /// Is any extra-header source set? LOCAL ignores them, and says so.
    pub fn has_extra_header_config(&self) -> bool {
        !self.headers.is_empty()
            || self.cf_access_client_id.is_some()
            || self.cf_access_client_secret.is_some()
            || std::env::var_os(HEADERS_ENV).is_some()
    }

    /// Parse the real command line, then apply `SOPHIA_DOOR` / `SOPHIA_TOKEN`
    /// (see [`Cli::apply_env_names`]).
    pub fn parse_with_env() -> Self {
        let matches = Cli::command().get_matches();
        let mut cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
        cli.apply_env_names(&matches, &sophia_home::process_env);
        cli
    }

    /// `SOPHIA_DOOR` stands for `--backend` and `SOPHIA_TOKEN` for `--token`.
    /// A flag on the command line wins; otherwise the new name wins over the
    /// older `SOPHIA_MCP_BACKEND` / `SOPHIA_MCP_TOKEN`.
    pub fn apply_env_names(&mut self, matches: &ArgMatches, env: sophia_home::Env) {
        let from_cli = |id: &str| matches.value_source(id) == Some(ValueSource::CommandLine);
        if !from_cli("backend") {
            if let Some(door) = env(ENV_SOPHIA_DOOR) {
                self.backend = door;
            }
        }
        if !from_cli("token") {
            if let Some(token) = env(ENV_SOPHIA_TOKEN) {
                self.token = Some(token);
            }
        }
        // A key and no backend named anywhere: the hosted door.
        if self.api_key.is_some()
            && matches.value_source("backend") == Some(ValueSource::DefaultValue)
            && env(ENV_SOPHIA_DOOR).is_none()
        {
            self.backend = DEFAULT_HOSTED_BASE.to_string();
        }
    }

    /// The bearer for a remote backend: the personal API key, or `--token`.
    /// Both at once are refused (which would be sent?), as is a key sent
    /// `--on-behalf-of` someone (a key already names its owner) or a value
    /// that is not shaped like a key.
    pub fn resolved_credential(&self) -> anyhow::Result<Credential> {
        let Some(key) = self.api_key.as_deref() else {
            return Ok(Credential {
                bearer: self.token.clone(),
                is_api_key: false,
            });
        };
        if self.token.is_some() {
            anyhow::bail!("give either --api-key (SOPHIA_API_KEY) or --token, not both");
        }
        if self.on_behalf_of.is_some() {
            anyhow::bail!(
                "--on-behalf-of does not go with --api-key: a personal key already names its owner"
            );
        }
        if !key.starts_with("sph_ak1_") {
            anyhow::bail!("--api-key / SOPHIA_API_KEY is not a personal API key (it should start with sph_ak1_)");
        }
        Ok(Credential {
            bearer: Some(key.to_string()),
            is_api_key: true,
        })
    }

    /// `--mode-poll-ms`, or its default: 15000 for the local backend, 0 for a
    /// remote one.
    pub fn resolved_mode_poll_ms(&self) -> u64 {
        self.mode_poll_ms
            .unwrap_or(if self.is_local() { 15000 } else { 0 })
    }

    /// Where the saved tool catalog goes: `--cache-dir`, else
    /// `~/.sophia-mcp/cache`; `None` when there is no home directory.
    pub fn resolved_cache_dir(&self) -> Option<PathBuf> {
        self.cache_dir.clone().or_else(|| {
            std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(".sophia-mcp").join("cache"))
        })
    }

    /// The Sophia home and the rule that chose it (see the `sophia-home`
    /// crate): `--profile-dir`, `SOPHIA_HOME`, `SOPHIA_MCP_PROFILE_DIR`,
    /// `GARDEN_PROFILE_DIR`, existing `~/sophia`, existing OS profile,
    /// `~/sophia`.
    pub fn resolved_home(&self) -> anyhow::Result<sophia_home::Resolved> {
        Ok(sophia_home::resolve_from_process(
            self.profile_dir.as_deref(),
        )?)
    }

    /// Parse + validate `--sub` / `--sub-token` into [`SubSpec`]s. Empty when
    /// no `--sub` was given — the common case, where `ComposedBackend` is
    /// never built at all.
    pub fn resolved_subs(&self) -> anyhow::Result<Vec<SubSpec>> {
        let mut specs = parse_sub_specs(&self.subs, &self.sub_tokens)?;
        let mut subjects = std::collections::HashMap::new();
        for raw in &self.sub_on_behalf_of {
            let (prefix, subject) = raw
                .split_once('=')
                .ok_or_else(|| anyhow::anyhow!("--sub-on-behalf-of must be prefix=subject"))?;
            if !valid_prefix(prefix)
                || subject.is_empty()
                || subject.len() > 192
                || !subject
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.@:-".contains(&byte))
            {
                anyhow::bail!("invalid --sub-on-behalf-of binding");
            }
            if subjects.insert(prefix, subject).is_some() {
                anyhow::bail!("duplicate --sub-on-behalf-of prefix '{prefix}'");
            }
        }
        for spec in &mut specs {
            spec.on_behalf_of = subjects.get(spec.prefix.as_str()).map(|s| (*s).to_string());
            if spec.on_behalf_of.is_some() && spec.token.is_none() {
                anyhow::bail!(
                    "sub '{}' needs --sub-token with --sub-on-behalf-of",
                    spec.prefix
                );
            }
        }
        for prefix in subjects.keys() {
            if !specs.iter().any(|spec| spec.prefix == *prefix) {
                anyhow::bail!("--sub-on-behalf-of prefix '{prefix}' has no matching --sub");
            }
        }
        Ok(specs)
    }
}

/// Env var carrying extra headers for a REMOTE backend: one `Name: value` per
/// line, or `;`-separated.
pub const HEADERS_ENV: &str = "SOPHIA_MCP_HEADERS";

/// Headers sophia-mcp sets from its own flags; an extra header may not
/// override them. `(name, why)`.
const OWNED_HEADERS: [(&str, &str); 4] = [
    (
        "authorization",
        "sophia-mcp sends it from SOPHIA_MCP_TOKEN (--token)",
    ),
    (
        "origin",
        "sophia-mcp sets it only for its own local gardend",
    ),
    ("x-pn-on-behalf-of", "use --on-behalf-of"),
    ("x-user-id", "use --user-id"),
];

/// Message framing the HTTP client owns.
const FRAMING_HEADERS: [&str; 10] = [
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "upgrade",
];

/// An agent label as a header value: control characters become spaces, runs of
/// white space one space, at most 80 characters, then percent-encoded UTF-8
/// (a header value is ASCII; the server decodes it). `None` when nothing is left.
pub fn agent_header_value(label: &str) -> Option<HeaderValue> {
    let spaced: String = label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let joined = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let clipped: String = joined.chars().take(80).collect();
    let clean = clipped.trim();
    if clean.is_empty() {
        return None;
    }
    let mut encoded = String::new();
    for byte in clean.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    HeaderValue::from_str(&encoded).ok()
}

/// Parse one `Name: value`. Errors name the header, never its value: values
/// are often secrets. The value is marked sensitive, so `Debug` hides it.
fn parse_header(raw: &str, source: &str) -> anyhow::Result<(HeaderName, HeaderValue)> {
    let Some((name, value)) = raw.split_once(':') else {
        anyhow::bail!("{source}: an entry is not 'Name: value' (no ':')");
    };
    let name = name.trim();
    let header = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| anyhow::anyhow!("{source}: '{name}' is not a valid header name"))?;
    let lower = header.as_str();
    if let Some((_, why)) = OWNED_HEADERS.iter().find(|(owned, _)| *owned == lower) {
        anyhow::bail!("{source}: '{name}' cannot be an extra header: {why}");
    }
    if FRAMING_HEADERS.contains(&lower) {
        anyhow::bail!("{source}: '{name}' cannot be an extra header: the HTTP client sets it");
    }
    let value = value.trim();
    if value.is_empty() {
        anyhow::bail!("{source}: header '{name}' has an empty value");
    }
    let mut value = HeaderValue::from_str(value).map_err(|_| {
        anyhow::anyhow!(
            "{source}: header '{name}' has a value that is not valid in HTTP (a control character?)"
        )
    })?;
    value.set_sensitive(true);
    Ok((header, value))
}

fn push_unique(
    out: &mut Vec<(HeaderName, HeaderValue)>,
    (name, value): (HeaderName, HeaderValue),
) -> anyhow::Result<()> {
    if out.iter().any(|(seen, _)| *seen == name) {
        anyhow::bail!(
            "header '{name}' is given more than once across {HEADERS_ENV}, --header and --cf-access-client-*"
        );
    }
    out.push((name, value));
    Ok(())
}

/// Resolve the extra headers for a REMOTE backend, in order: `env` (the
/// value of `SOPHIA_MCP_HEADERS`: one `Name: value` per line or
/// `;`-separated, blank entries skipped), then each `--header`, then the
/// Cloudflare Access service-token pair as `CF-Access-Client-Id` and
/// `CF-Access-Client-Secret`. The pair goes together: one without the other
/// is refused (blank counts as absent). Refuses a malformed entry, a header
/// sophia-mcp sets itself, a framing header, and any name given twice
/// (names compare case-insensitively). No error ever contains a value.
pub fn resolve_extra_headers(
    env: Option<&str>,
    flags: &[String],
    cf_access_client_id: Option<&str>,
    cf_access_client_secret: Option<&str>,
) -> anyhow::Result<Vec<(HeaderName, HeaderValue)>> {
    let mut out = Vec::new();
    for raw in env.unwrap_or("").split(['\n', ';']) {
        let raw = raw.trim();
        if !raw.is_empty() {
            push_unique(&mut out, parse_header(raw, HEADERS_ENV)?)?;
        }
    }
    for raw in flags {
        push_unique(&mut out, parse_header(raw, "--header")?)?;
    }
    let id = cf_access_client_id.map(str::trim).filter(|s| !s.is_empty());
    let secret = cf_access_client_secret
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (id, secret) {
        (Some(id), Some(secret)) => {
            push_unique(
                &mut out,
                parse_header(
                    &format!("CF-Access-Client-Id: {id}"),
                    "--cf-access-client-id",
                )?,
            )?;
            push_unique(
                &mut out,
                parse_header(
                    &format!("CF-Access-Client-Secret: {secret}"),
                    "--cf-access-client-secret",
                )?,
            )?;
        }
        (None, None) => {}
        _ => anyhow::bail!(
            "--cf-access-client-id and --cf-access-client-secret go together \
             (env CF_ACCESS_CLIENT_ID / CF_ACCESS_CLIENT_SECRET); only one is set"
        ),
    }
    Ok(out)
}

/// One configured sub-MCP, resolved from `--sub <prefix>=<url>` plus its
/// optional `--sub-token <prefix>=<token>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubSpec {
    pub prefix: String,
    pub url: String,
    pub token: Option<String>,
    pub on_behalf_of: Option<String>,
}

/// A bare, single-segment lowercase identifier: `[a-z][a-z0-9]*`. Refuses an
/// empty string, an uppercase letter anywhere (`Layout`), a leading digit
/// (`1x`), and any separator (`-`, `_`, `.`, whitespace).
fn valid_prefix(p: &str) -> bool {
    let mut chars = p.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// Parse the raw `--sub` / `--sub-token` strings (already split on `,` by
/// clap's `value_delimiter`, one `prefix=value` pair per element) into
/// validated [`SubSpec`]s. Refuses: a malformed pair (no `=`), an invalid or
/// duplicate prefix, and an empty url. A `--sub-token` prefix with no
/// matching `--sub` is silently unused, not an error.
pub fn parse_sub_specs(subs: &[String], sub_tokens: &[String]) -> anyhow::Result<Vec<SubSpec>> {
    let mut tokens: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for raw in sub_tokens {
        let (prefix, token) = raw
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--sub-token '{raw}' must be prefix=token"))?;
        if !valid_prefix(prefix) {
            anyhow::bail!("--sub-token prefix '{prefix}' is invalid: must match [a-z][a-z0-9]*");
        }
        if tokens.insert(prefix, token).is_some() {
            anyhow::bail!("--sub-token prefix '{prefix}' given more than once");
        }
    }

    let mut seen = std::collections::HashSet::new();
    let mut specs = Vec::with_capacity(subs.len());
    for raw in subs {
        let (prefix, url) = raw
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--sub '{raw}' must be prefix=url"))?;
        if !valid_prefix(prefix) {
            anyhow::bail!(
                "--sub prefix '{prefix}' is invalid: must match [a-z][a-z0-9]* (got '{prefix}')"
            );
        }
        if url.trim().is_empty() {
            anyhow::bail!("--sub '{raw}' has an empty url");
        }
        if !seen.insert(prefix) {
            anyhow::bail!("--sub prefix '{prefix}' given more than once");
        }
        specs.push(SubSpec {
            prefix: prefix.to_string(),
            url: url.to_string(),
            token: tokens.get(prefix).map(|t| t.to_string()),
            on_behalf_of: None,
        });
    }
    Ok(specs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn the_agent_label_becomes_a_percent_encoded_header() {
        assert_eq!(
            agent_header_value("  Reviewer \n 2 ")
                .unwrap()
                .to_str()
                .unwrap(),
            "Reviewer%202"
        );
        assert_eq!(
            agent_header_value("Revisora \u{d1}")
                .unwrap()
                .to_str()
                .unwrap(),
            "Revisora%20%C3%91"
        );
        assert!(agent_header_value(" \t ").is_none());
        assert_eq!(
            agent_header_value(&"x".repeat(200))
                .unwrap()
                .to_str()
                .unwrap()
                .len(),
            80
        );
    }

    #[test]
    fn agent_flag_gives_the_header_and_none_means_none() {
        let with = cli_with_env(&["sophia-mcp", "--agent", "Scout-1"], &[]);
        let (name, value) = with.agent_header().unwrap();
        assert_eq!(name.as_str(), "x-sophia-agent");
        assert_eq!(value.to_str().unwrap(), "Scout-1");
        assert!(cli_with_env(&["sophia-mcp"], &[]).agent_header().is_none());
    }

    fn cli_with_env(args: &[&str], pairs: &[(&str, &str)]) -> Cli {
        let matches = Cli::command().try_get_matches_from(args).unwrap();
        let mut cli = Cli::from_arg_matches(&matches).unwrap();
        let table: std::collections::BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        cli.apply_env_names(&matches, &move |k: &str| table.get(k).cloned());
        cli
    }

    #[test]
    fn sophia_door_and_token_stand_for_backend_and_token() {
        let cli = cli_with_env(
            &["sophia-mcp"],
            &[
                ("SOPHIA_DOOR", "http://127.0.0.1:9/mcp"),
                ("SOPHIA_TOKEN", "t"),
            ],
        );
        assert_eq!(cli.backend, "http://127.0.0.1:9/mcp");
        assert_eq!(cli.token.as_deref(), Some("t"));
    }

    #[test]
    fn flags_beat_sophia_door_and_token() {
        let cli = cli_with_env(
            &["sophia-mcp", "--backend", "local", "--token", "flag"],
            &[
                ("SOPHIA_DOOR", "http://127.0.0.1:9/mcp"),
                ("SOPHIA_TOKEN", "env"),
            ],
        );
        assert_eq!(cli.backend, "local");
        assert_eq!(cli.token.as_deref(), Some("flag"));
    }

    const KEY: &str = "sph_ak1_ABCDEFGHIJKLMNOPQRSTUVWXYZ_example";

    #[test]
    fn an_api_key_alone_points_at_the_hosted_door() {
        let cli = cli_with_env(&["sophia-mcp", "--api-key", KEY], &[]);
        assert_eq!(cli.backend, DEFAULT_HOSTED_BASE);
        let cred = cli.resolved_credential().unwrap();
        assert!(cred.is_api_key);
        assert_eq!(cred.bearer.as_deref(), Some(KEY));
    }

    #[test]
    fn an_api_key_leaves_a_named_backend_alone() {
        let flag = cli_with_env(
            &[
                "sophia-mcp",
                "--api-key",
                KEY,
                "--backend",
                "http://127.0.0.1:9",
            ],
            &[],
        );
        assert_eq!(flag.backend, "http://127.0.0.1:9");
        let door = cli_with_env(
            &["sophia-mcp", "--api-key", KEY],
            &[("SOPHIA_DOOR", "http://127.0.0.1:9")],
        );
        assert_eq!(door.backend, "http://127.0.0.1:9");
    }

    #[test]
    fn no_key_keeps_the_local_default() {
        let cli = cli_with_env(&["sophia-mcp"], &[]);
        assert!(cli.is_local());
        assert!(!cli.resolved_credential().unwrap().is_api_key);
    }

    #[test]
    fn a_key_with_a_token_or_on_behalf_of_or_a_wrong_shape_is_refused() {
        let both = cli_with_env(&["sophia-mcp", "--api-key", KEY, "--token", "t"], &[]);
        assert!(both.resolved_credential().is_err());
        let behalf = cli_with_env(
            &["sophia-mcp", "--api-key", KEY, "--on-behalf-of", "x"],
            &[],
        );
        assert!(behalf.resolved_credential().is_err());
        let shape = cli_with_env(&["sophia-mcp", "--api-key", "not-a-key"], &[]);
        let msg = format!("{:#}", shape.resolved_credential().unwrap_err());
        assert!(
            msg.contains("sph_ak1_") && !msg.contains("not-a-key"),
            "{msg}"
        );
    }

    #[test]
    fn mode_poll_defaults_to_off_for_a_remote_backend() {
        let local = cli_with_env(&["sophia-mcp"], &[]);
        assert_eq!(local.resolved_mode_poll_ms(), 15000);
        let remote = cli_with_env(&["sophia-mcp", "--backend", "https://example.invalid"], &[]);
        assert_eq!(remote.resolved_mode_poll_ms(), 0);
        let set = cli_with_env(
            &[
                "sophia-mcp",
                "--backend",
                "https://example.invalid",
                "--mode-poll-ms",
                "5000",
            ],
            &[],
        );
        assert_eq!(set.resolved_mode_poll_ms(), 5000);
    }

    #[test]
    fn without_new_env_names_the_defaults_stand() {
        let cli = cli_with_env(&["sophia-mcp"], &[]);
        assert!(cli.is_local());
        assert!(!cli.ephemeral);
    }

    #[test]
    fn home_subcommand_and_global_profile_dir() {
        let cli =
            Cli::try_parse_from(["sophia-mcp", "home", "--json", "--profile-dir", "/x"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Home { json: true })));
        assert_eq!(cli.profile_dir.as_deref(), Some(std::path::Path::new("/x")));
        let r = cli.resolved_home().unwrap();
        assert_eq!(r.rule, sophia_home::Rule::Flag);
        assert_eq!(r.dir, std::path::PathBuf::from("/x"));
    }

    #[test]
    fn parses_valid_subs_and_pairs_matching_tokens() {
        let specs = parse_sub_specs(
            &[
                "layout=http://127.0.0.1:5199/mcp".into(),
                "obs2=http://x/mcp".into(),
            ],
            &["layout=secret-token".into()],
        )
        .unwrap();
        assert_eq!(
            specs,
            vec![
                SubSpec {
                    prefix: "layout".into(),
                    url: "http://127.0.0.1:5199/mcp".into(),
                    token: Some("secret-token".into()),
                    on_behalf_of: None,
                },
                SubSpec {
                    prefix: "obs2".into(),
                    url: "http://x/mcp".into(),
                    token: None,
                    on_behalf_of: None,
                },
            ]
        );
    }

    #[test]
    fn rejects_uppercase_and_leading_digit_prefixes() {
        for bad in ["Layout=http://x", "1x=http://x", "-x=http://x", "=http://x"] {
            let err = parse_sub_specs(&[bad.to_string()], &[]).unwrap_err();
            assert!(format!("{err}").contains("invalid"), "{bad}: {err}");
        }
    }

    #[test]
    fn rejects_malformed_pair_empty_url_and_duplicate_prefix() {
        assert!(parse_sub_specs(&["no-equals-sign".into()], &[]).is_err());
        assert!(parse_sub_specs(&["layout=".into()], &[]).is_err());
        assert!(
            parse_sub_specs(&["layout=http://a".into(), "layout=http://b".into()], &[]).is_err()
        );
    }

    #[test]
    fn an_unmatched_sub_token_prefix_is_not_an_error() {
        let specs = parse_sub_specs(&[], &["ghost=token".into()]).unwrap();
        assert!(specs.is_empty());
    }

    #[test]
    fn no_subs_is_the_empty_vec() {
        assert_eq!(parse_sub_specs(&[], &[]).unwrap(), vec![]);
    }

    #[test]
    fn sub_gateway_identity_requires_its_own_token() {
        let cli = super::Cli::try_parse_from([
            "sophia-mcp",
            "--sub",
            "notebooks=https://api.example/o/user:owner/g/notes/notebooks/mcp",
            "--sub-token",
            "notebooks=service-secret",
            "--sub-on-behalf-of",
            "notebooks=user-sub",
        ])
        .unwrap();
        let specs = cli.resolved_subs().unwrap();
        assert_eq!(specs[0].on_behalf_of.as_deref(), Some("user-sub"));
        let missing = super::Cli::try_parse_from([
            "sophia-mcp",
            "--sub",
            "notebooks=https://api.example/mcp",
            "--sub-on-behalf-of",
            "notebooks=user-sub",
        ])
        .unwrap();
        assert!(missing.resolved_subs().is_err());
        let wrong_prefix = super::Cli::try_parse_from([
            "sophia-mcp",
            "--sub",
            "notebooks=https://api.example/mcp",
            "--sub-token",
            "notebooks=service-secret",
            "--sub-on-behalf-of",
            "other=user-sub",
        ])
        .unwrap();
        assert!(wrong_prefix.resolved_subs().is_err());
    }

    // ------------------------------------------------------ extra headers

    fn names_and_values(headers: &[(HeaderName, HeaderValue)]) -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(n, v)| (n.as_str().to_string(), v.to_str().unwrap().to_string()))
            .collect()
    }

    fn expect(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn env_headers_split_on_newlines_and_semicolons() {
        let got = resolve_extra_headers(
            Some("X-One: 1\r\nX-Two:2 ;  X-Three:  three \n\n;"),
            &[],
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            names_and_values(&got),
            expect(&[("x-one", "1"), ("x-two", "2"), ("x-three", "three")])
        );
    }

    #[test]
    fn flags_and_the_access_pair_follow_the_env_headers() {
        let cli = Cli::try_parse_from([
            "sophia-mcp",
            "--backend",
            "https://sophia.example.com/mcp",
            "--header",
            "X-Flag: a;b",
            "--cf-access-client-id",
            "abc.access",
            "--cf-access-client-secret",
            "s3cr3t",
        ])
        .unwrap();
        let got = resolve_extra_headers(
            Some("X-Env: e"),
            &cli.headers,
            cli.cf_access_client_id.as_deref(),
            cli.cf_access_client_secret.as_deref(),
        )
        .unwrap();
        // A --header value is never split on ';'.
        assert_eq!(
            names_and_values(&got),
            expect(&[
                ("x-env", "e"),
                ("x-flag", "a;b"),
                ("cf-access-client-id", "abc.access"),
                ("cf-access-client-secret", "s3cr3t"),
            ])
        );
        assert!(got.iter().all(|(_, v)| v.is_sensitive()));
        assert!(!format!("{got:?}").contains("s3cr3t"));
    }

    #[test]
    fn the_access_pair_goes_together() {
        for (id, secret) in [
            (Some("abc.access"), None),
            (None, Some("s3cr3t")),
            (Some("abc.access"), Some("  ")),
        ] {
            let msg = format!(
                "{}",
                resolve_extra_headers(None, &[], id, secret).unwrap_err()
            );
            assert!(
                msg.contains("--cf-access-client-id") && msg.contains("--cf-access-client-secret"),
                "{msg}"
            );
            assert!(!msg.contains("s3cr3t"), "{msg}");
        }
        assert!(resolve_extra_headers(None, &[], None, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn headers_sophia_mcp_owns_or_the_client_frames_are_refused() {
        for (raw, why) in [
            ("Authorization: Bearer s3cr3t", "SOPHIA_MCP_TOKEN"),
            ("X-PN-On-Behalf-Of: s3cr3t", "--on-behalf-of"),
            ("x-user-id: s3cr3t", "--user-id"),
            ("Origin: s3cr3t", "local gardend"),
            ("Host: s3cr3t", "HTTP client"),
            ("Content-Length: s3cr3t", "HTTP client"),
        ] {
            let msg = format!(
                "{}",
                resolve_extra_headers(None, &[raw.to_string()], None, None).unwrap_err()
            );
            assert!(
                msg.contains("cannot be an extra header") && msg.contains(why),
                "{raw}: {msg}"
            );
            assert!(!msg.contains("s3cr3t"), "{msg}");
        }
    }

    #[test]
    fn a_name_given_twice_is_refused_across_sources_and_case() {
        let msg = format!(
            "{}",
            resolve_extra_headers(
                Some("cf-access-client-id: one"),
                &[],
                Some("two.access"),
                Some("s3cr3t"),
            )
            .unwrap_err()
        );
        assert!(
            msg.contains("cf-access-client-id") && msg.contains("more than once"),
            "{msg}"
        );
        assert!(
            !msg.contains("s3cr3t") && !msg.contains("two.access"),
            "{msg}"
        );
        assert!(
            resolve_extra_headers(None, &["X-A: 1".into(), "x-a: 2".into()], None, None).is_err()
        );
    }

    #[test]
    fn malformed_entries_are_refused_without_echoing_a_value() {
        for raw in [
            "s3cr3t-without-a-colon",
            ": s3cr3t",
            "X-Empty:   ",
            "Bad Name: s3cr3t",
            "X-Ctl: s3cr3t\u{1}x",
        ] {
            let msg = format!(
                "{}",
                resolve_extra_headers(None, &[raw.to_string()], None, None).unwrap_err()
            );
            assert!(msg.starts_with("--header: "), "{raw}: {msg}");
            assert!(!msg.contains("s3cr3t"), "{raw}: {msg}");
        }
    }
}
