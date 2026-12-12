//! `LocalGarden` — the out-of-the-box hero backend.
//!
//! One engine per Sophia home. `--backend local` resolves the home (see the
//! `sophia-home` crate), then:
//!
//! 1. **attach**: if `<home>/loopback.json` names a live engine (its pid is
//!    alive and its port accepts a TCP connect), proxy to it, authenticated
//!    with the owner key from `<home>/selfhost-key.json` (falling back to the
//!    record's token);
//! 2. **start**: otherwise run `gardend serve --profile <home> --port <port>`
//!    as a detached process that outlives this client, wait for a live
//!    record, and attach. If another client's engine wins the race, attach to
//!    that one.
//!
//! sophia-mcp never writes or removes the discovery record: only the engine
//! does. A stale record (dead pid) is left for the new engine to overwrite.
//! The shared engine is left running when this client exits.
//!
//! `--ephemeral` keeps the old behaviour: a private engine (plain `gardend`,
//! configured by `GARDEN_*` env) owned by this client and stopped on exit
//! with SIGTERM, a bounded wait, then a kill. It refuses a home that a live
//! engine already serves.
//!
//! Why subprocess and not an in-process garden Cargo dependency: the in-process
//! entrypoint needs a Tauri MockRuntime `AppHandle`, dragging garden's entire
//! build into a tool meant to be near-zero-friction. The in-process variant is
//! scaffolded behind the `local-garden-lib` feature in `local_lib.rs`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, Context};
use async_trait::async_trait;
use serde_json::Value;
use sophia_home::Record;
use tokio::process::{Child, Command};
use tokio::time::{sleep, Instant};

use super::{AuthHeaders, Backend, RemoteHttp};

/// How long `shutdown` waits for an ephemeral engine after SIGTERM before it
/// kills it.
pub const EPHEMERAL_STOP_GRACE: Duration = Duration::from_secs(10);

/// After a `gardend serve` we started exits with a failure while no engine
/// holds the home's lock, how long to keep looking for another engine's
/// record before giving up.
const FAILED_START_GRACE: Duration = Duration::from_secs(2);

/// Options for the local backend.
pub struct LocalGardenOptions {
    /// The Sophia home (the engine's profile directory).
    pub home: PathBuf,
    /// Explicit `gardend` binary path, or `None` to auto-discover.
    pub garden_bin: Option<PathBuf>,
    /// Port for an engine this client starts; `None` = not given (see
    /// [`choose_start_port`]); `0` = OS-assigned. Ignored when attaching (the
    /// record says where the engine is).
    pub port: Option<u16>,
    /// How long to wait for an engine to come up (record + `/health`).
    pub health_timeout: Duration,
    /// Per-request ceiling for the steady-state proxy client.
    pub request_timeout: Duration,
    /// Run a private engine owned by this client (the pre-0.7 behaviour).
    pub ephemeral: bool,
    /// A client token to attach with (`--token` / `SOPHIA_TOKEN`), e.g. one
    /// minted by `sophia token new` for an agent. `None`: the home's owner
    /// key. Ignored by `--ephemeral`, which mints its own.
    pub token: Option<String>,
    /// The `x-sophia-agent` value (already percent-encoded) to send on every
    /// request, from `--agent`: the agent's claimed label, recorded with its
    /// writes. `None`: no label.
    pub agent: Option<String>,
}

/// How this client reached its engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attachment {
    /// An engine was already serving the home.
    Attached { pid: Option<u32> },
    /// This client started the shared engine; it stays up after we exit.
    Started { pid: u32 },
    /// A private engine owned by this client (`--ephemeral`).
    Ephemeral { pid: u32 },
}

pub struct LocalGarden {
    /// The private engine, `--ephemeral` only. Taken by `shutdown`.
    child: tokio::sync::Mutex<Option<Child>>,
    remote: RemoteHttp,
    mcp_url: String,
    attachment: Attachment,
}

impl LocalGarden {
    /// Attach to the home's engine or start one (`opts.ephemeral`: start a
    /// private one), wait for readiness, and build the inner proxy.
    pub async fn start(opts: LocalGardenOptions) -> anyhow::Result<Self> {
        if opts.ephemeral {
            Self::start_ephemeral(&opts).await
        } else {
            Self::attach_or_start(&opts).await
        }
    }

    /// Attach to the engine serving `opts.home` if one is live; never start
    /// one. `Ok(None)` when no engine is live.
    pub async fn attach_only(opts: &LocalGardenOptions) -> anyhow::Result<Option<Self>> {
        match sophia_home::live_record(&opts.home) {
            Some(record) => {
                let how = Attachment::Attached { pid: record.pid };
                Self::attach(opts, record, how).await.map(Some)
            }
            None => Ok(None),
        }
    }

    /// The loopback MCP endpoint (`http://127.0.0.1:<port>/mcp`).
    pub fn mcp_url(&self) -> &str {
        &self.mcp_url
    }

    /// How this client reached its engine.
    pub fn attachment(&self) -> Attachment {
        self.attachment
    }

    async fn attach_or_start(opts: &LocalGardenOptions) -> anyhow::Result<Self> {
        let home = &opts.home;
        if let Some(record) = sophia_home::live_record(home) {
            tracing::info!(home = %home.display(), pid = ?record.pid, port = record.port, "attaching to the engine serving this home");
            if let (Some(f), Some(d)) = (
                record.storage_format,
                crate::cli_state::data_dir_for_process(),
            ) {
                crate::cli_state::update_note(&d, home, |n| n.storage_format = Some(f));
            }
            let how = Attachment::Attached { pid: record.pid };
            return Self::attach(opts, record, how).await;
        }
        match sophia_home::read_record(home) {
            Ok(Some(stale)) => tracing::info!(
                pid = ?stale.pid,
                port = stale.port,
                "discovery record is stale (no live engine); starting one, which replaces it"
            ),
            Ok(None) => {}
            Err(e) => tracing::warn!("discovery record unreadable ({e}); starting an engine"),
        }

        let bin = resolve_gardend_bin(opts.garden_bin.as_deref())?;
        let data = crate::cli_state::data_dir_for_process();
        let engine_format = guard_storage_format(&bin, home, data.as_deref())?;
        let port = choose_start_port(opts.port, port_is_free);
        let log = data.as_deref().map(|d| crate::cli_state::log_path(d, home));
        tracing::info!(binary = %bin.display(), home = %home.display(), port, log = ?log, "starting the shared engine (gardend serve); it keeps running after this client exits");
        let mut child = spawn_serve(&bin, home, port, log.as_deref())?;
        let child_pid = child.id();

        let deadline = Instant::now() + opts.health_timeout;
        let mut failed_at: Option<(Instant, std::process::ExitStatus)> = None;
        let record = loop {
            if let Some(record) = sophia_home::live_record(home) {
                break record;
            }
            if failed_at.is_none() {
                if let Some(status) = child.try_wait().context("checking gardend serve")? {
                    if status.success() {
                        // `serve` exits 0 when another engine already serves
                        // the home: its record is about to read live.
                        tracing::debug!("gardend serve exited 0: another engine serves this home");
                    } else {
                        tracing::debug!(%status, "gardend serve exited; another engine may hold the home");
                        failed_at = Some((Instant::now(), status));
                    }
                }
            }
            if let Some((at, status)) = failed_at {
                // Lost a race: the winner holds the profile lock while it
                // boots, so keep waiting for its record. No lock means no
                // engine is coming.
                if !home.join(sophia_home::LOCK_FILE).exists() && at.elapsed() >= FAILED_START_GRACE
                {
                    return Err(anyhow!(
                        "gardend serve for {} exited ({status}) and no engine is serving it. Run `{} serve --profile {} --port {}` by hand to see why.",
                        home.display(),
                        bin.display(),
                        home.display(),
                        port
                    ));
                }
            }
            if Instant::now() >= deadline {
                return Err(anyhow!(
                    "timed out after {:?} waiting for an engine to serve {} (no live {})",
                    opts.health_timeout,
                    home.display(),
                    sophia_home::RECORD_FILE
                ));
            }
            sleep(Duration::from_millis(150)).await;
        };

        // Reap our `serve` child whenever it exits (now, if it lost the race;
        // or long after, if it is the engine). Dropping a std Child neither
        // kills nor waits, so the engine outlives this process either way.
        std::thread::spawn(move || {
            let _ = child.wait();
        });

        let how = if record.pid == Some(child_pid) {
            if let Some(d) = &data {
                crate::cli_state::update_note(d, home, |n| {
                    n.started_pid = Some(child_pid);
                    n.storage_format = engine_format.or(n.storage_format);
                });
            }
            Attachment::Started { pid: child_pid }
        } else {
            tracing::info!(pid = ?record.pid, "another client's engine won the start; attaching to it");
            Attachment::Attached { pid: record.pid }
        };
        Self::attach(opts, record, how).await
    }

    async fn attach(
        opts: &LocalGardenOptions,
        record: Record,
        attachment: Attachment,
    ) -> anyhow::Result<Self> {
        let owner_key = match &opts.token {
            Some(_) => None,
            None => sophia_home::read_owner_key(&opts.home).unwrap_or_else(|e| {
                tracing::warn!("cannot read {}: {e}", sophia_home::KEY_FILE);
                None
            }),
        };
        let chosen = match &opts.token {
            Some(token) => Some(token.clone()),
            None => choose_token(owner_key, record.token.clone()),
        };
        let token = chosen.ok_or_else(|| {
            anyhow!(
                "the engine serving {} left no credential: no {} and no token in {}",
                opts.home.display(),
                sophia_home::KEY_FILE,
                sophia_home::RECORD_FILE
            )
        })?;
        // Always the loopback port the liveness test connected to; the
        // record's own URLs may name a public base.
        let api_url = format!("http://127.0.0.1:{}", record.port);
        let mcp_url = format!("{api_url}/mcp");
        wait_for_health(&api_url, opts.health_timeout)
            .await
            .context("waiting for the engine's /health")?;
        let remote = loopback_client(&mcp_url, token, opts.request_timeout, opts.agent.as_deref())?;
        Ok(Self {
            child: tokio::sync::Mutex::new(None),
            remote,
            mcp_url,
            attachment,
        })
    }

    async fn start_ephemeral(opts: &LocalGardenOptions) -> anyhow::Result<Self> {
        let home = &opts.home;
        if let Some(record) = sophia_home::live_record(home) {
            return Err(anyhow!(
                "--ephemeral: an engine (pid {}) already serves {}; one engine per home. Drop --ephemeral to attach to it, or pick another home.",
                record.pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into()),
                home.display()
            ));
        }
        let bin = resolve_gardend_bin(opts.garden_bin.as_deref())?;
        guard_storage_format(
            &bin,
            home,
            crate::cli_state::data_dir_for_process().as_deref(),
        )?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        tracing::info!(binary = %bin.display(), home = %home.display(), "starting a private engine (--ephemeral); it stops when this client exits");

        let child = Command::new(&bin)
            .env("GARDEN_PROFILE_DIR", home)
            .env("GARDEN_LOOPBACK_HOST", "127.0.0.1")
            .env("GARDEN_LOOPBACK_PORT", opts.port.unwrap_or(0).to_string())
            .env("GARDEN_LOOPBACK_TOKEN", &token)
            // stdout is the MCP channel: never hand it to the engine.
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            // Backstop only: `shutdown` stops it gracefully first.
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("spawn gardend at {}", bin.display()))?;
        let pid = child
            .id()
            .ok_or_else(|| anyhow!("gardend exited at once"))?;

        // Any record already on disk is stale (checked above) and is left
        // alone: only the engine writes it. Wait for the one whose pid is our
        // child's.
        let manifest_path = home.join(sophia_home::RECORD_FILE);
        let record = wait_for_manifest(&manifest_path, opts.health_timeout, Some(pid))
            .await
            .context("waiting for gardend's discovery record (loopback.json)")?;
        let api_url = format!("http://127.0.0.1:{}", record.port);
        let mcp_url = format!("{api_url}/mcp");
        let remote = loopback_client(&mcp_url, token, opts.request_timeout, opts.agent.as_deref())?;
        wait_for_health(&api_url, opts.health_timeout)
            .await
            .context("waiting for gardend /health")?;
        Ok(Self {
            child: tokio::sync::Mutex::new(Some(child)),
            remote,
            mcp_url,
            attachment: Attachment::Ephemeral { pid },
        })
    }
}

/// The port `gardend serve` binds by default.
pub const ENGINE_DEFAULT_PORT: u16 = 7674;

/// The port for an engine this client starts: the one given; else
/// [`ENGINE_DEFAULT_PORT`] if `is_free` says nothing holds it (so the
/// browser link stays the one people know); else `0`, OS-assigned.
pub fn choose_start_port(given: Option<u16>, is_free: impl Fn(u16) -> bool) -> u16 {
    match given {
        Some(port) => port,
        None if is_free(ENGINE_DEFAULT_PORT) => ENGINE_DEFAULT_PORT,
        None => 0,
    }
}

/// Nothing accepts connections on 127.0.0.1:`port` and it can be bound.
fn port_is_free(port: u16) -> bool {
    !sophia_home::port_accepts(port, Duration::from_millis(200))
        && std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// The owner key, unless the record carries a different token: the record is
/// written by the running engine for this run, so when the two disagree (an
/// engine started with its own `GARDEN_LOOPBACK_TOKEN`) the record's token is
/// the one that engine accepts. With no owner key, the record's token.
fn choose_token(owner_key: Option<String>, record_token: Option<String>) -> Option<String> {
    let record_token = record_token.filter(|t| !t.trim().is_empty());
    match (owner_key, record_token) {
        (Some(key), Some(token)) if key != token => {
            tracing::debug!("owner key differs from the engine's run token; using the run token");
            Some(token)
        }
        (Some(key), _) => Some(key),
        (None, token) => token,
    }
}

fn loopback_client(
    mcp_url: &str,
    token: String,
    request_timeout: Duration,
    agent: Option<&str>,
) -> anyhow::Result<RemoteHttp> {
    let extra = match agent.and_then(|value| reqwest::header::HeaderValue::from_str(value).ok()) {
        Some(value) => vec![(
            reqwest::header::HeaderName::from_static("x-sophia-agent"),
            value,
        )],
        None => Vec::new(),
    };
    RemoteHttp::new(
        mcp_url.to_string(),
        AuthHeaders {
            bearer: Some(token),
            // gardend's origin_ok requires a loopback / null Origin.
            origin: Some("http://127.0.0.1".to_string()),
            extra,
            ..Default::default()
        },
        request_timeout,
        // Always `http://127.0.0.1:<port>/mcp`, by construction.
        true,
    )
}

/// Start `gardend serve --profile <home> --port <port>` detached: its own
/// process group (session on Unix), no inherited stdio, so it survives this
/// client and the terminal or MCP host that started it.
/// Refuse to start `bin` on `home` when their storage formats are known to
/// differ (see `crate::cli_state::storage_check`). Returns the engine's
/// format, if it reports one.
fn guard_storage_format(
    bin: &Path,
    home: &Path,
    data: Option<&Path>,
) -> anyhow::Result<Option<u32>> {
    let engine = crate::cli_state::engine_storage_format(bin);
    let known = crate::cli_state::home_storage_format(data, home);
    crate::cli_state::storage_check(engine, known, bin, home).map_err(|m| anyhow!(m))?;
    Ok(engine)
}

/// `log`: where the engine's stdout and stderr go (a file outside the home,
/// under sophia's data directory), or nowhere when `None` or unopenable.
fn spawn_serve(
    bin: &Path,
    home: &Path,
    port: u16,
    log: Option<&Path>,
) -> anyhow::Result<std::process::Child> {
    let (out, err) = match log.map(crate::cli_state::open_log) {
        Some(Ok(f)) => match f.try_clone() {
            Ok(g) => (Stdio::from(f), Stdio::from(g)),
            Err(_) => (Stdio::null(), Stdio::null()),
        },
        Some(Err(e)) => {
            tracing::warn!("cannot open the engine log: {e}; its output is discarded");
            (Stdio::null(), Stdio::null())
        }
        None => (Stdio::null(), Stdio::null()),
    };
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("serve")
        .arg("--profile")
        .arg(home)
        .arg("--port")
        .arg(port.to_string())
        // The flags decide; an inherited token would make the engine run
        // with a key that is not the home's owner key.
        .env_remove("GARDEN_PROFILE_DIR")
        .env_remove("GARDEN_LOOPBACK_PORT")
        .env_remove("GARDEN_LOOPBACK_TOKEN")
        .env("GARDEN_LOOPBACK_HOST", "127.0.0.1")
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A new process group: a Ctrl-C or a group kill aimed at this client
        // does not reach the shared engine.
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()
        .with_context(|| format!("spawn {} serve", bin.display()))
}

#[async_trait]
impl Backend for LocalGarden {
    async fn initialize(&self, client_params: Value) -> anyhow::Result<Value> {
        self.remote.initialize(client_params).await
    }
    async fn list_tools(&self, params: Value) -> anyhow::Result<Value> {
        self.remote.list_tools(params).await
    }
    async fn call_tool(&self, params: Value) -> anyhow::Result<Value> {
        self.remote.call_tool(params).await
    }

    /// `--ephemeral`: SIGTERM, wait up to [`EPHEMERAL_STOP_GRACE`], then kill.
    /// A shared engine is left running.
    async fn shutdown(&self) {
        let Some(mut child) = self.child.lock().await.take() else {
            return;
        };
        stop_child(&mut child, EPHEMERAL_STOP_GRACE).await;
    }
}

/// Stop a child: SIGTERM (Unix), wait up to `grace`, then kill and reap.
async fn stop_child(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            // SAFETY: plain kill(2) on our own child's pid, which is not yet
            // reaped (`id()` is Some only until `wait` completes).
            let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
            if rc == 0 {
                match tokio::time::timeout(grace, child.wait()).await {
                    Ok(Ok(status)) => {
                        tracing::info!(pid, %status, "private engine stopped");
                        return;
                    }
                    Ok(Err(e)) => tracing::warn!(pid, "waiting for the private engine: {e}"),
                    Err(_) => tracing::warn!(
                        pid,
                        "private engine ignored SIGTERM for {grace:?}; killing it"
                    ),
                }
            }
        }
    }
    let _ = child.kill().await;
}

/// Find the `gardend` binary: explicit `--garden-bin` (env `SOPHIA_MCP_GARDEN_BIN`,
/// see `src/config.rs`) override, then a `gardend` next to the sophia-mcp
/// executable, then the sibling garden checkout's headless example target
/// (release, then debug), then bare `gardend` left for the OS to resolve on
/// `PATH` at spawn time.
///
/// Thin wrapper around [`resolve_gardend_bin_from`] that supplies the real
/// process `current_exe`/`current_dir`; kept separate so tests can drive the
/// resolution logic with temp-dir fixtures instead of mutating real process
/// state (`current_dir` is process-global and unsafe to change under
/// parallel tests).
pub fn resolve_gardend_bin(explicit: Option<&Path>) -> anyhow::Result<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let bin = resolve_gardend_bin_from(explicit, exe_dir.as_deref(), &cwd)?;
    // The bare `gardend` fallback means "on PATH". When it is not there, an
    // engine `sophia up` fetched earlier is used instead.
    if bin == Path::new("gardend")
        && find_on_path("gardend", &std::env::var_os("PATH").unwrap_or_default()).is_none()
    {
        if let Some(fetched) = crate::engines::engines_dir_for_process()
            .as_deref()
            .and_then(crate::engines::newest_installed)
        {
            return Ok(fetched);
        }
    }
    Ok(bin)
}

/// Search `path_var` (a `PATH` value) for an executable file named `name`
/// (`name.exe` too on Windows).
pub fn find_on_path(name: &str, path_var: &std::ffi::OsStr) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), name.to_string()]
    } else {
        vec![name.to_string()]
    };
    std::env::split_paths(path_var)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|cand| is_executable(cand))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Where `gardend` would come from, as a real file: the result of
/// [`resolve_gardend_bin`] (which includes a fetched engine), with its bare
/// `gardend` fallback searched on `PATH`. `None` when there is none.
pub fn locate_gardend(explicit: Option<&Path>) -> Option<PathBuf> {
    let bin = resolve_gardend_bin(explicit).ok()?;
    if bin.components().count() > 1 || bin.is_file() {
        return Some(bin);
    }
    find_on_path("gardend", &std::env::var_os("PATH").unwrap_or_default())
}

/// Pure discovery logic. Resolution order:
///
/// 1. `explicit` (`--garden-bin` / `SOPHIA_MCP_GARDEN_BIN`) — used as-is if it
///    exists, else an error (never silently falls through).
/// 2. `<exe_dir>/gardend` — a `gardend` placed next to the sophia-mcp binary.
/// 3. `<cwd>/../garden/src-tauri/target/release/examples/gardend`, then the
///    `debug` variant — the sibling garden checkout's headless build.
///    `gardend` is a cargo `[[example]]`, never a `[[bin]]` (garden's
///    `src-tauri/Cargo.toml`: the desktop Tauri bundler copies every `[[bin]]`
///    into the app bundle, so gardend is kept out of `[[bin]]` on purpose) —
///    its real artifact always lands under `target/<profile>/examples/`, so
///    the pre-`examples/` paths this function used to check could never exist
///    and are dropped rather than kept as dead fallbacks.
/// 4. Bare `gardend`, left for the OS to resolve via `PATH` at spawn time.
fn resolve_gardend_bin_from(
    explicit: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: &Path,
) -> anyhow::Result<PathBuf> {
    if let Some(p) = explicit {
        if p.exists() {
            return Ok(p.to_path_buf());
        }
        return Err(anyhow!(
            "gardend binary not found at --garden-bin {}",
            p.display()
        ));
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    // Next to the sophia-mcp binary.
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("gardend"));
    }
    // Sibling garden checkout's headless example target (dev convenience).
    candidates.push(cwd.join("../garden/src-tauri/target/release/examples/gardend"));
    candidates.push(cwd.join("../garden/src-tauri/target/debug/examples/gardend"));
    for cand in &candidates {
        if cand.exists() {
            return Ok(cand.clone());
        }
    }
    // Fall back to letting the OS resolve `gardend` on PATH at spawn time.
    Ok(PathBuf::from("gardend"))
}

/// Wait for the engine to write its discovery record. `expected_pid`, when
/// `Some`, gates acceptance: a record whose `pid` is present and does NOT
/// match (a stale record from an earlier run) is not ours, and polling
/// continues. A record with no `pid`, or a `None` `expected_pid`, is accepted.
async fn wait_for_manifest(
    path: &Path,
    timeout: Duration,
    expected_pid: Option<u32>,
) -> anyhow::Result<Record> {
    let deadline = Instant::now() + timeout;
    loop {
        match std::fs::read(path) {
            Ok(body) => match Record::parse(&body) {
                Ok(m) => match (m.pid, expected_pid) {
                    (Some(got), Some(want)) if got != want => {
                        tracing::debug!(
                            manifest_pid = got,
                            expected_pid = want,
                            "record present but pid mismatch — not ours yet, still waiting"
                        );
                    }
                    _ => return Ok(m),
                },
                Err(e) => tracing::debug!("record not yet parseable: {e}"),
            },
            Err(e) => tracing::debug!("record not yet readable: {e}"),
        }
        if Instant::now() >= deadline {
            return Err(anyhow!(
                "timed out after {:?} waiting for {}",
                timeout,
                path.display()
            ));
        }
        sleep(Duration::from_millis(150)).await;
    }
}

async fn wait_for_health(api_url: &str, timeout: Duration) -> anyhow::Result<()> {
    let health_url = format!("{}/health", api_url.trim_end_matches('/'));
    let client = reqwest::Client::new();
    let deadline = Instant::now() + timeout;
    loop {
        match client.get(&health_url).send().await {
            Ok(resp) if resp.status().is_success() => return Ok(()),
            Ok(resp) => tracing::debug!("/health not ready: HTTP {}", resp.status()),
            Err(e) => tracing::debug!("/health unreachable: {e}"),
        }
        if Instant::now() >= deadline {
            return Err(anyhow!(
                "timed out after {:?} waiting for {health_url}",
                timeout
            ));
        }
        sleep(Duration::from_millis(200)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A unique scratch directory under the OS temp dir, removed on drop.
    /// Hand-rolled rather than pulling in a `tempfile` dev-dependency — these
    /// tests only need "an empty dir nobody else is using", checked purely
    /// via `Path::exists()` on dummy files (no real gardend needed).
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "sophia-mcp-local-rs-test-{tag}-{}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create scratch dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        /// Create an empty dummy file at `self.path().join(rel)`, creating
        /// parent dirs as needed, and return its full path.
        fn touch(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(&p, b"").expect("write dummy file");
            p
        }

        /// A subdirectory to use as `cwd`, so `cwd.join("../garden/...")`
        /// lands back on files touched at this scratch dir's root.
        fn subdir_cwd(&self) -> PathBuf {
            let cwd = self.0.join("cwd");
            std::fs::create_dir_all(&cwd).expect("create cwd subdir");
            cwd
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // ---- discovery resolution order ----

    #[test]
    fn explicit_path_wins_even_when_other_candidates_exist() {
        let scratch = ScratchDir::new("explicit-wins");
        let explicit_bin = scratch.touch("explicit/gardend");
        let exe_dir = scratch.path().join("exe-dir");
        scratch.touch("exe-dir/gardend"); // a competing, otherwise-valid candidate
        let cwd = scratch.subdir_cwd();

        let resolved = resolve_gardend_bin_from(Some(&explicit_bin), Some(&exe_dir), &cwd).unwrap();
        assert_eq!(resolved, explicit_bin);
    }

    #[test]
    fn explicit_path_errors_when_missing() {
        let scratch = ScratchDir::new("explicit-missing");
        let missing = scratch.path().join("no-such-gardend");
        let cwd = scratch.subdir_cwd();

        let err = resolve_gardend_bin_from(Some(&missing), None, &cwd).unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("--garden-bin") && msg.contains("no-such-gardend"),
            "error should name --garden-bin and the missing path: {msg}"
        );
    }

    #[test]
    fn exe_adjacent_gardend_found_and_wins_over_sibling_checkout() {
        let scratch = ScratchDir::new("exe-adjacent");
        let exe_dir = scratch.path().join("exe-dir");
        let exe_bin = scratch.touch("exe-dir/gardend");
        // A sibling-checkout candidate is ALSO present; exe-adjacent must win.
        scratch.touch("garden/src-tauri/target/release/examples/gardend");
        let cwd = scratch.subdir_cwd();

        let resolved = resolve_gardend_bin_from(None, Some(&exe_dir), &cwd).unwrap();
        assert_eq!(resolved, exe_bin);
    }

    #[test]
    fn sibling_release_examples_gardend_is_found() {
        let scratch = ScratchDir::new("sibling-release");
        let expected = scratch.touch("garden/src-tauri/target/release/examples/gardend");
        let cwd = scratch.subdir_cwd();

        let resolved = resolve_gardend_bin_from(None, None, &cwd).unwrap();
        assert_eq!(
            resolved.canonicalize().unwrap(),
            expected.canonicalize().unwrap(),
            "expected the sibling checkout's release examples/gardend, got {}",
            resolved.display()
        );
    }

    #[test]
    fn sibling_release_examples_wins_over_debug_when_both_present() {
        let scratch = ScratchDir::new("sibling-release-over-debug");
        let release = scratch.touch("garden/src-tauri/target/release/examples/gardend");
        scratch.touch("garden/src-tauri/target/debug/examples/gardend");
        let cwd = scratch.subdir_cwd();

        let resolved = resolve_gardend_bin_from(None, None, &cwd).unwrap();
        assert_eq!(
            resolved.canonicalize().unwrap(),
            release.canonicalize().unwrap()
        );
    }

    #[test]
    fn sibling_debug_examples_gardend_is_found_when_release_missing() {
        let scratch = ScratchDir::new("sibling-debug");
        let debug = scratch.touch("garden/src-tauri/target/debug/examples/gardend");
        let cwd = scratch.subdir_cwd();

        let resolved = resolve_gardend_bin_from(None, None, &cwd).unwrap();
        assert_eq!(
            resolved.canonicalize().unwrap(),
            debug.canonicalize().unwrap()
        );
    }

    #[test]
    fn path_fallback_is_last_when_nothing_else_found() {
        let scratch = ScratchDir::new("path-fallback");
        let cwd = scratch.subdir_cwd();
        // No explicit, no exe dir, no sibling checkout present at all.

        let resolved = resolve_gardend_bin_from(None, None, &cwd).unwrap();
        assert_eq!(resolved, PathBuf::from("gardend"));
    }

    // ---- discovery record parsing ----

    #[test]
    fn record_without_token_field_parses() {
        let json = br#"{"port": 8086, "apiUrl": "http://127.0.0.1:8086", "mcpUrl": "http://127.0.0.1:8086/mcp"}"#;
        let record = Record::parse(json).expect("a record without `token` must parse");
        assert_eq!(record.port, 8086);
        assert_eq!(record.token, None);
    }

    // ---- the port for an engine this client starts ----

    #[test]
    fn a_given_port_is_used_as_is() {
        assert_eq!(choose_start_port(Some(4321), |_| true), 4321);
        assert_eq!(choose_start_port(Some(0), |_| true), 0);
    }

    #[test]
    fn unset_port_is_7674_when_free_else_os_assigned() {
        // No real socket is touched: the probe is injected.
        assert_eq!(choose_start_port(None, |p| p == ENGINE_DEFAULT_PORT), 7674);
        assert_eq!(choose_start_port(None, |_| false), 0);
    }

    // ---- which credential to send ----

    #[test]
    fn owner_key_is_used_when_the_record_agrees_or_has_no_token() {
        assert_eq!(
            choose_token(Some("k".into()), Some("k".into())).as_deref(),
            Some("k")
        );
        assert_eq!(choose_token(Some("k".into()), None).as_deref(), Some("k"));
        assert_eq!(
            choose_token(Some("k".into()), Some("  ".into())).as_deref(),
            Some("k")
        );
    }

    #[test]
    fn record_token_is_the_fallback_and_wins_a_disagreement() {
        assert_eq!(choose_token(None, Some("t".into())).as_deref(), Some("t"));
        assert_eq!(
            choose_token(Some("k".into()), Some("t".into())).as_deref(),
            Some("t")
        );
        assert_eq!(choose_token(None, None), None);
    }

    // ---- a stale record is never deleted by the client ----

    #[tokio::test]
    async fn wait_for_manifest_ignores_a_pid_mismatched_record_and_leaves_it_on_disk() {
        let scratch = ScratchDir::new("pid-gate");
        let manifest_path = scratch.path().join("loopback.json");
        let stale = br#"{"port":9,"apiUrl":"http://127.0.0.1:9","mcpUrl":"http://127.0.0.1:9/mcp","pid":999999}"#;
        std::fs::write(&manifest_path, stale).expect("write a stale record fixture");

        // Not ours: times out, and the stale record is still there untouched.
        let err = wait_for_manifest(&manifest_path, Duration::from_millis(400), Some(1))
            .await
            .unwrap_err();
        assert!(format!("{err}").contains("timed out"), "{err}");
        assert_eq!(std::fs::read(&manifest_path).unwrap(), stale);

        let expected_pid = 424242u32;
        let bg_path = manifest_path.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(120)).await;
            std::fs::write(
                &bg_path,
                format!(
                    r#"{{"port":18086,"apiUrl":"http://127.0.0.1:18086","mcpUrl":"http://127.0.0.1:18086/mcp","pid":{expected_pid}}}"#
                ),
            )
            .expect("write the matching record");
        });
        let record = wait_for_manifest(&manifest_path, Duration::from_secs(2), Some(expected_pid))
            .await
            .expect("must eventually observe the matching record, not the stale one");
        assert_eq!(record.port, 18086);
    }
}
