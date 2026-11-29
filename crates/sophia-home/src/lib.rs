//! `sophia-home`: where a Sophia home directory is, and whether an engine is
//! serving it.
//!
//! A *home* is the profile directory one engine (`gardend serve`) owns. The
//! contract this crate supports: one engine per home; a client attaches to a
//! live engine before starting one; only the engine writes or removes its
//! discovery record (`<home>/loopback.json`).
//!
//! Everything here only reads. Nothing in this crate creates, moves or
//! deletes a file or directory. The resolver takes the environment and the
//! user's home directory as parameters so it can be tested without touching
//! the real process environment.

use std::fmt;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

/// The owner key file the engine writes: `{"key": "..."}`. The key is usable
/// as a Bearer token for everything in the home.
pub const KEY_FILE: &str = "selfhost-key.json";
/// The engine's discovery record (port, pid, URLs, token). The engine writes
/// it after binding its port and never removes it, so it can be stale.
pub const RECORD_FILE: &str = "loopback.json";
/// The engine's profile lock file.
pub const LOCK_FILE: &str = ".lock";

/// The env var that names the home directly.
pub const ENV_SOPHIA_HOME: &str = "SOPHIA_HOME";
/// Legacy name used by sophia-mcp before 0.7.
pub const ENV_SOPHIA_MCP_PROFILE_DIR: &str = "SOPHIA_MCP_PROFILE_DIR";
/// The engine's own profile variable.
pub const ENV_GARDEN_PROFILE_DIR: &str = "GARDEN_PROFILE_DIR";

/// How long the liveness test waits for a TCP connect.
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// An environment lookup. Empty or whitespace-only values count as unset.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The real process environment, with empty values treated as unset.
pub fn process_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The user's home directory from an environment: `HOME`, and on Windows
/// `USERPROFILE` when `HOME` is unset.
pub fn home_dir_from(os: &str, env: Env) -> Option<PathBuf> {
    let get = |key: &str| {
        env(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    get("HOME")
        .or_else(|| {
            if os == "windows" {
                get("USERPROFILE")
            } else {
                None
            }
        })
        .map(PathBuf::from)
}

/// Which rule chose the home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// An explicit command-line flag.
    Flag,
    /// `SOPHIA_HOME`.
    SophiaHomeEnv,
    /// The legacy `SOPHIA_MCP_PROFILE_DIR`.
    SophiaMcpProfileDirEnv,
    /// The legacy (engine) `GARDEN_PROFILE_DIR`.
    GardenProfileDirEnv,
    /// `~/sophia` already exists.
    ExistingHomeSophia,
    /// The OS application-data profile already exists.
    ExistingAppData,
    /// `~/.sophia-mcp/profile`, the pre-0.7 sophia-mcp default, already exists.
    ExistingLegacyMcpProfile,
    /// Nothing else applied: `~/sophia` (not yet created).
    Default,
}

impl Rule {
    /// A stable machine-readable id.
    pub fn id(self) -> &'static str {
        match self {
            Rule::Flag => "flag",
            Rule::SophiaHomeEnv => "env:SOPHIA_HOME",
            Rule::SophiaMcpProfileDirEnv => "env:SOPHIA_MCP_PROFILE_DIR",
            Rule::GardenProfileDirEnv => "env:GARDEN_PROFILE_DIR",
            Rule::ExistingHomeSophia => "existing:~/sophia",
            Rule::ExistingAppData => "existing:app-data",
            Rule::ExistingLegacyMcpProfile => "existing:~/.sophia-mcp/profile",
            Rule::Default => "default:~/sophia",
        }
    }

    /// A short plain-words explanation.
    pub fn describe(self) -> &'static str {
        match self {
            Rule::Flag => "set on the command line",
            Rule::SophiaHomeEnv => "set by SOPHIA_HOME",
            Rule::SophiaMcpProfileDirEnv => "set by SOPHIA_MCP_PROFILE_DIR (legacy name; use SOPHIA_HOME)",
            Rule::GardenProfileDirEnv => "set by GARDEN_PROFILE_DIR (legacy name)",
            Rule::ExistingHomeSophia => "~/sophia exists",
            Rule::ExistingAppData => "the OS application-data profile exists",
            Rule::ExistingLegacyMcpProfile => {
                "~/.sophia-mcp/profile exists (the sophia-mcp default before 0.7); set SOPHIA_HOME to choose another"
            }
            Rule::Default => "default; nothing else was set or found",
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.describe())
    }
}

/// The resolved home and the rule that chose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub dir: PathBuf,
    pub rule: Rule,
}

/// The resolver could not decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// No flag or env var named a home, and the user's home directory is
    /// unknown.
    NoUserHome,
    /// The chosen path could not be made absolute.
    NotAbsolute(String),
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolveError::NoUserHome => f.write_str(
                "cannot find the Sophia home: HOME is not set; set SOPHIA_HOME or pass the home directory",
            ),
            ResolveError::NotAbsolute(why) => write!(f, "cannot resolve the Sophia home: {why}"),
        }
    }
}

impl std::error::Error for ResolveError {}

/// The engine's per-OS application-data profile:
/// - macOS: `~/Library/Application Support/Sophia`
/// - Windows: `%LOCALAPPDATA%\Sophia`
/// - Linux and other Unix: `$XDG_DATA_HOME/sophia`, else `~/.local/share/sophia`
pub fn app_data_dir(os: &str, env: Env, home: Option<&Path>) -> Option<PathBuf> {
    match os {
        "macos" => home.map(|h| h.join("Library").join("Application Support").join("Sophia")),
        "windows" => env("LOCALAPPDATA")
            .filter(|v| !v.trim().is_empty())
            .map(|dir| PathBuf::from(dir.trim()).join("Sophia")),
        _ => match env("XDG_DATA_HOME").filter(|v| !v.trim().is_empty()) {
            Some(dir) => Some(PathBuf::from(dir.trim()).join("sophia")),
            None => home.map(|h| h.join(".local").join("share").join("sophia")),
        },
    }
}

/// `<home>/.sophia-mcp/profile`: where sophia-mcp before 0.7 kept its
/// private engine's profile.
pub fn legacy_mcp_profile_dir(home: &Path) -> PathBuf {
    home.join(".sophia-mcp").join("profile")
}

/// Every place a profile is looked for without a flag or env var, in the
/// resolver's order, labelled: `~/sophia`, the OS application-data profile,
/// `~/.sophia-mcp/profile`. For a "more than one profile on disk" check.
pub fn profile_candidates(os: &str, env: Env, home: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut out = vec![("~/sophia", home.join("sophia"))];
    if let Some(app) = app_data_dir(os, env, Some(home)) {
        out.push(("the OS application-data profile", app));
    }
    out.push(("~/.sophia-mcp/profile", legacy_mcp_profile_dir(home)));
    out
}

/// Resolve the Sophia home. Order:
/// 1. `flag` (an explicit command-line value);
/// 2. env `SOPHIA_HOME`;
/// 3. the legacy env names `SOPHIA_MCP_PROFILE_DIR`, then `GARDEN_PROFILE_DIR`;
/// 4. `<home>/sophia`, if it exists;
/// 5. the OS application-data profile ([`app_data_dir`]), if it exists;
/// 6. `<home>/.sophia-mcp/profile` (the pre-0.7 sophia-mcp default), if it
///    exists;
/// 7. `<home>/sophia`.
///
/// `os` is a `std::env::consts::OS` value. A leading `~` in a flag or env
/// value is expanded with `home`; relative paths are made absolute against the
/// current directory. Reads the filesystem only to test whether a directory
/// exists; never creates anything.
pub fn resolve(
    flag: Option<&Path>,
    env: Env,
    home: Option<&Path>,
    os: &str,
) -> Result<Resolved, ResolveError> {
    let named = |value: &str| -> Option<PathBuf> {
        let value = value.trim();
        (!value.is_empty()).then(|| PathBuf::from(value))
    };
    // An empty or blank flag counts as not given; a non-UTF-8 path is kept.
    let explicit = flag
        .filter(|p| !p.as_os_str().is_empty() && p.to_str().is_none_or(|s| !s.trim().is_empty()))
        .map(|p| (p.to_path_buf(), Rule::Flag));
    let from_env = || {
        [
            (ENV_SOPHIA_HOME, Rule::SophiaHomeEnv),
            (ENV_SOPHIA_MCP_PROFILE_DIR, Rule::SophiaMcpProfileDirEnv),
            (ENV_GARDEN_PROFILE_DIR, Rule::GardenProfileDirEnv),
        ]
        .into_iter()
        .find_map(|(key, rule)| env(key).and_then(|v| named(&v)).map(|p| (p, rule)))
    };
    if let Some((path, rule)) = explicit.or_else(from_env) {
        return Ok(Resolved {
            dir: absolute(&expand_tilde(&path, home))?,
            rule,
        });
    }
    let home = home.ok_or(ResolveError::NoUserHome)?;
    let home_sophia = home.join("sophia");
    if home_sophia.is_dir() {
        return Ok(Resolved {
            dir: absolute(&home_sophia)?,
            rule: Rule::ExistingHomeSophia,
        });
    }
    if let Some(app) = app_data_dir(os, env, Some(home)) {
        if app.is_dir() {
            return Ok(Resolved {
                dir: absolute(&app)?,
                rule: Rule::ExistingAppData,
            });
        }
    }
    let legacy = legacy_mcp_profile_dir(home);
    if legacy.is_dir() {
        return Ok(Resolved {
            dir: absolute(&legacy)?,
            rule: Rule::ExistingLegacyMcpProfile,
        });
    }
    Ok(Resolved {
        dir: absolute(&home_sophia)?,
        rule: Rule::Default,
    })
}

/// [`resolve`] against the real process environment and home directory.
pub fn resolve_from_process(flag: Option<&Path>) -> Result<Resolved, ResolveError> {
    let os = std::env::consts::OS;
    let home = home_dir_from(os, &process_env);
    resolve(flag, &process_env, home.as_deref(), os)
}

fn expand_tilde(path: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    match path.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

fn absolute(path: &Path) -> Result<PathBuf, ResolveError> {
    std::path::absolute(path)
        .map_err(|error| ResolveError::NotAbsolute(format!("{}: {error}", path.display())))
}

/// The fields of the discovery record a client needs. The engine writes many
/// more; unknown fields are ignored. Field names are camelCase on disk.
///
/// Every optional field is read leniently: a value of an unexpected type
/// reads as absent rather than making the whole record unreadable (an
/// unreadable record would look like "no engine" and invite a second one).
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub port: u16,
    #[serde(default, deserialize_with = "lenient_u32")]
    pub pid: Option<u32>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub api_url: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub mcp_url: Option<String>,
    /// The engine's run token. Kept out of `Debug`.
    #[serde(default, deserialize_with = "lenient_string")]
    pub token: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub started_at: Option<String>,
    /// The engine's version (newer engines write it).
    #[serde(default, deserialize_with = "lenient_string")]
    pub engine_version: Option<String>,
    /// The on-disk storage format the engine uses (newer engines write it).
    #[serde(default, deserialize_with = "lenient_u32")]
    pub storage_format: Option<u32>,
    /// The commit the engine was built from (some builds write it).
    #[serde(default, deserialize_with = "lenient_string")]
    pub engine_commit: Option<String>,
}

fn lenient_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Some(s),
        _ => None,
    })
}

fn lenient_u32<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Ok(serde_json::Value::deserialize(d)?
        .as_u64()
        .and_then(|n| u32::try_from(n).ok()))
}

impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Record")
            .field("port", &self.port)
            .field("pid", &self.pid)
            .field("api_url", &self.api_url)
            .field("mcp_url", &self.mcp_url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("started_at", &self.started_at)
            .field("engine_version", &self.engine_version)
            .field("storage_format", &self.storage_format)
            .field("engine_commit", &self.engine_commit)
            .finish()
    }
}

impl Record {
    /// Parse a record from its bytes.
    pub fn parse(bytes: &[u8]) -> io::Result<Record> {
        serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// The engine's own liveness rule: the pid is alive AND a TCP connect to
    /// 127.0.0.1:port succeeds. A record without a pid is never live.
    pub fn is_live(&self) -> bool {
        match self.pid {
            Some(pid) => pid_alive(pid) && port_accepts(self.port, CONNECT_TIMEOUT),
            None => false,
        }
    }
}

/// Read `<home>/loopback.json`. `Ok(None)` when it does not exist; an
/// `InvalidData` error when it does not parse.
pub fn read_record(home: &Path) -> io::Result<Option<Record>> {
    match std::fs::read(home.join(RECORD_FILE)) {
        Ok(bytes) => Record::parse(&bytes).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The record, if an engine is serving `home` right now.
pub fn live_record(home: &Path) -> Option<Record> {
    read_record(home).ok().flatten().filter(Record::is_live)
}

/// Read the owner key from `<home>/selfhost-key.json`. `Ok(None)` when the
/// file is absent or the key is empty.
pub fn read_owner_key(home: &Path) -> io::Result<Option<String>> {
    #[derive(Deserialize)]
    struct KeyFile {
        #[serde(default)]
        key: String,
    }
    match std::fs::read(home.join(KEY_FILE)) {
        Ok(bytes) => {
            let file: KeyFile = serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            let key = file.key.trim();
            Ok((!key.is_empty()).then(|| key.to_string()))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Does a TCP connect to 127.0.0.1:`port` succeed within `timeout`?
pub fn port_accepts(port: u16, timeout: Duration) -> bool {
    if port == 0 {
        return false;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, timeout).is_ok()
}

/// Is a process with this pid alive? Pid 0 and this process's own pid are
/// never "alive" (as in the engine's rule).
///
/// - Linux: `/proc/<pid>` exists and the process is not a zombie.
/// - Other Unix: `kill -0 <pid>` succeeds.
/// - Windows: not tested here; returns `true` so the TCP connect alone
///   decides. This is weaker than on Unix.
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    pid_alive_os(pid)
}

/// Does process `pid` hold `<home>/.lock` open, as a serving engine does?
/// `Some(true)` / `Some(false)` on Linux (from `/proc/<pid>/fd`); `None` when
/// that cannot be read, and always `None` on other systems. Use it before
/// signalling a pid taken from a record: a stale record's pid may since have
/// been reused by an unrelated process.
pub fn holds_lock(pid: u32, home: &Path) -> Option<bool> {
    holds_lock_os(pid, home)
}

#[cfg(target_os = "linux")]
fn holds_lock_os(pid: u32, home: &Path) -> Option<bool> {
    let lock = std::fs::canonicalize(home.join(LOCK_FILE)).ok();
    let fds = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    let Some(lock) = lock else {
        // No lock file at all: nobody holds it.
        return Some(false);
    };
    Some(
        fds.flatten()
            .any(|fd| std::fs::read_link(fd.path()).ok().as_deref() == Some(lock.as_path())),
    )
}

#[cfg(not(target_os = "linux"))]
fn holds_lock_os(_pid: u32, _home: &Path) -> Option<bool> {
    None
}

#[cfg(target_os = "linux")]
fn pid_alive_os(pid: u32) -> bool {
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(_) => return false,
    };
    // `pid (comm) S ...`: the state follows the last ')'.
    let state = stat
        .rfind(')')
        .and_then(|i| stat[i + 1..].trim_start().chars().next());
    !matches!(state, Some('Z') | Some('X') | Some('x'))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn pid_alive_os(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn pid_alive_os(_pid: u32) -> bool {
    true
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
                "sophia-home-test-{tag}-{}-{}",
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
        let table: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key: &str| table.get(key).cloned()
    }

    fn all_envs() -> Vec<(&'static str, &'static str)> {
        vec![
            ("SOPHIA_HOME", "/env/sophia-home"),
            ("SOPHIA_MCP_PROFILE_DIR", "/env/mcp-profile"),
            ("GARDEN_PROFILE_DIR", "/env/garden-profile"),
        ]
    }

    fn snapshot(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap() {
                let p = entry.unwrap().path();
                if p.is_dir() {
                    stack.push(p.clone());
                }
                out.push(p);
            }
        }
        out.sort();
        out
    }

    #[test]
    fn rule_1_flag_beats_everything() {
        let s = Scratch::new("flag");
        std::fs::create_dir_all(s.0.join("sophia")).unwrap();
        let env = env_of(&all_envs());
        let r = resolve(Some(Path::new("/flag/home")), &env, Some(&s.0), "linux").unwrap();
        assert_eq!(r.dir, PathBuf::from("/flag/home"));
        assert_eq!(r.rule, Rule::Flag);
    }

    #[test]
    fn empty_flag_is_ignored() {
        let env = env_of(&all_envs());
        let r = resolve(Some(Path::new("  ")), &env, None, "linux").unwrap();
        assert_eq!(r.rule, Rule::SophiaHomeEnv);
    }

    #[test]
    fn rule_2_sophia_home_beats_legacy_names() {
        let env = env_of(&all_envs());
        let r = resolve(None, &env, None, "linux").unwrap();
        assert_eq!(r.dir, PathBuf::from("/env/sophia-home"));
        assert_eq!(r.rule, Rule::SophiaHomeEnv);
    }

    #[test]
    fn rule_3a_sophia_mcp_profile_dir_beats_garden_profile_dir() {
        let env = env_of(&all_envs()[1..]);
        let r = resolve(None, &env, None, "linux").unwrap();
        assert_eq!(r.dir, PathBuf::from("/env/mcp-profile"));
        assert_eq!(r.rule, Rule::SophiaMcpProfileDirEnv);
    }

    #[test]
    fn rule_3b_garden_profile_dir() {
        let env = env_of(&all_envs()[2..]);
        let r = resolve(None, &env, None, "linux").unwrap();
        assert_eq!(r.dir, PathBuf::from("/env/garden-profile"));
        assert_eq!(r.rule, Rule::GardenProfileDirEnv);
    }

    #[test]
    fn empty_env_values_count_as_unset() {
        let env = env_of(&[("SOPHIA_HOME", ""), ("SOPHIA_MCP_PROFILE_DIR", "   ")]);
        let s = Scratch::new("empty-env");
        let r = resolve(None, &env, Some(&s.0), "linux").unwrap();
        assert_eq!(r.rule, Rule::Default);
    }

    #[test]
    fn tilde_is_expanded_with_the_given_home() {
        let env = env_of(&[("SOPHIA_HOME", "~/elsewhere")]);
        let r = resolve(None, &env, Some(Path::new("/u/ana")), "linux").unwrap();
        assert_eq!(r.dir, PathBuf::from("/u/ana/elsewhere"));
    }

    #[test]
    fn relative_values_become_absolute() {
        let r = resolve(Some(Path::new("rel/home")), &env_of(&[]), None, "linux").unwrap();
        assert!(r.dir.is_absolute(), "{}", r.dir.display());
        assert!(r.dir.ends_with("rel/home"));
    }

    #[test]
    fn rule_4_existing_home_sophia_beats_existing_app_data() {
        let s = Scratch::new("existing-home");
        std::fs::create_dir_all(s.0.join("sophia")).unwrap();
        std::fs::create_dir_all(s.0.join(".local/share/sophia")).unwrap();
        let r = resolve(None, &env_of(&[]), Some(&s.0), "linux").unwrap();
        assert_eq!(r.dir, s.0.join("sophia"));
        assert_eq!(r.rule, Rule::ExistingHomeSophia);
    }

    #[test]
    fn rule_5_existing_app_data_linux_default() {
        let s = Scratch::new("app-linux");
        std::fs::create_dir_all(s.0.join(".local/share/sophia")).unwrap();
        let r = resolve(None, &env_of(&[]), Some(&s.0), "linux").unwrap();
        assert_eq!(r.dir, s.0.join(".local/share/sophia"));
        assert_eq!(r.rule, Rule::ExistingAppData);
    }

    #[test]
    fn rule_5_existing_app_data_linux_xdg() {
        let s = Scratch::new("app-xdg");
        let xdg = s.0.join("xdg");
        std::fs::create_dir_all(xdg.join("sophia")).unwrap();
        // The ~/.local/share one must not be consulted when XDG_DATA_HOME is set.
        let env = env_of(&[("XDG_DATA_HOME", xdg.to_str().unwrap())]);
        let r = resolve(None, &env, Some(&s.0), "linux").unwrap();
        assert_eq!(r.dir, xdg.join("sophia"));
        assert_eq!(r.rule, Rule::ExistingAppData);
    }

    #[test]
    fn rule_5_existing_app_data_macos() {
        let s = Scratch::new("app-macos");
        std::fs::create_dir_all(s.0.join("Library/Application Support/Sophia")).unwrap();
        let r = resolve(None, &env_of(&[]), Some(&s.0), "macos").unwrap();
        assert_eq!(r.dir, s.0.join("Library/Application Support/Sophia"));
        assert_eq!(r.rule, Rule::ExistingAppData);
    }

    #[test]
    fn rule_5_existing_app_data_windows() {
        let s = Scratch::new("app-windows");
        let local = s.0.join("AppData-Local");
        std::fs::create_dir_all(local.join("Sophia")).unwrap();
        let env = env_of(&[("LOCALAPPDATA", local.to_str().unwrap())]);
        let r = resolve(None, &env, Some(&s.0), "windows").unwrap();
        assert_eq!(r.dir, local.join("Sophia"));
        assert_eq!(r.rule, Rule::ExistingAppData);
    }

    #[test]
    fn app_data_dir_per_os() {
        let env = env_of(&[("LOCALAPPDATA", r"C:\Users\ana\AppData\Local")]);
        let home = Path::new("/home/ana");
        assert_eq!(
            app_data_dir("linux", &env, Some(home)).unwrap(),
            PathBuf::from("/home/ana/.local/share/sophia")
        );
        assert_eq!(
            app_data_dir("macos", &env, Some(home)).unwrap(),
            PathBuf::from("/home/ana/Library/Application Support/Sophia")
        );
        assert_eq!(
            app_data_dir("windows", &env, Some(home)).unwrap(),
            PathBuf::from(r"C:\Users\ana\AppData\Local").join("Sophia")
        );
        assert_eq!(app_data_dir("windows", &env_of(&[]), Some(home)), None);
    }

    #[test]
    fn rule_6_existing_pre_0_7_profile_after_app_data() {
        let s = Scratch::new("legacy-mcp");
        std::fs::create_dir_all(s.0.join(".sophia-mcp/profile")).unwrap();
        let r = resolve(None, &env_of(&[]), Some(&s.0), "linux").unwrap();
        assert_eq!(r.dir, s.0.join(".sophia-mcp/profile"));
        assert_eq!(r.rule, Rule::ExistingLegacyMcpProfile);
        assert!(r.rule.describe().contains("before 0.7"), "{}", r.rule);
        // The OS application-data profile comes first.
        std::fs::create_dir_all(s.0.join(".local/share/sophia")).unwrap();
        let r = resolve(None, &env_of(&[]), Some(&s.0), "linux").unwrap();
        assert_eq!(r.rule, Rule::ExistingAppData);
    }

    #[test]
    fn a_bare_dot_sophia_mcp_without_profile_is_not_a_home() {
        let s = Scratch::new("legacy-mcp-bare");
        std::fs::create_dir_all(s.0.join(".sophia-mcp")).unwrap();
        let r = resolve(None, &env_of(&[]), Some(&s.0), "linux").unwrap();
        assert_eq!(r.rule, Rule::Default);
    }

    #[test]
    fn profile_candidates_in_resolver_order() {
        let c = profile_candidates("linux", &env_of(&[]), Path::new("/h"));
        let paths: Vec<_> = c.iter().map(|(_, p)| p.clone()).collect();
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/h/sophia"),
                PathBuf::from("/h/.local/share/sophia"),
                PathBuf::from("/h/.sophia-mcp/profile")
            ]
        );
    }

    #[test]
    fn rule_7_default_is_home_sophia_and_nothing_is_created() {
        let s = Scratch::new("default");
        let before = snapshot(&s.0);
        let r = resolve(None, &env_of(&[]), Some(&s.0), "linux").unwrap();
        assert_eq!(r.dir, s.0.join("sophia"));
        assert_eq!(r.rule, Rule::Default);
        assert_eq!(
            snapshot(&s.0),
            before,
            "the resolver must not create anything"
        );
    }

    #[test]
    fn a_file_named_sophia_is_not_an_existing_home() {
        let s = Scratch::new("file-not-dir");
        std::fs::write(s.0.join("sophia"), b"").unwrap();
        std::fs::create_dir_all(s.0.join(".local/share/sophia")).unwrap();
        let r = resolve(None, &env_of(&[]), Some(&s.0), "linux").unwrap();
        assert_eq!(r.rule, Rule::ExistingAppData);
    }

    #[test]
    fn no_user_home_and_nothing_set_is_an_error() {
        assert_eq!(
            resolve(None, &env_of(&[]), None, "linux"),
            Err(ResolveError::NoUserHome)
        );
    }

    #[test]
    fn home_dir_from_env() {
        let env = env_of(&[("USERPROFILE", r"C:\Users\ana")]);
        assert_eq!(home_dir_from("linux", &env), None);
        assert_eq!(
            home_dir_from("windows", &env),
            Some(PathBuf::from(r"C:\Users\ana"))
        );
        let env = env_of(&[("HOME", "/home/ana")]);
        assert_eq!(
            home_dir_from("linux", &env),
            Some(PathBuf::from("/home/ana"))
        );
    }

    #[test]
    fn rule_ids_are_distinct() {
        let rules = [
            Rule::Flag,
            Rule::SophiaHomeEnv,
            Rule::SophiaMcpProfileDirEnv,
            Rule::GardenProfileDirEnv,
            Rule::ExistingHomeSophia,
            Rule::ExistingAppData,
            Rule::ExistingLegacyMcpProfile,
            Rule::Default,
        ];
        let ids: std::collections::BTreeSet<_> = rules.iter().map(|r| r.id()).collect();
        assert_eq!(ids.len(), rules.len());
    }

    #[test]
    fn record_parses_the_engine_shape_and_hides_the_token() {
        let raw =
            br#"{"runtimeProfile":"local_only","port":17811,"apiUrl":"http://127.0.0.1:17811",
            "mcpUrl":"http://127.0.0.1:17811/mcp","token":"sophia-key-abc","pid":16008,
            "startedAt":"1795839322564","capabilities":["x"]}"#;
        let r = Record::parse(raw).unwrap();
        assert_eq!(r.port, 17811);
        assert_eq!(r.pid, Some(16008));
        assert_eq!(r.token.as_deref(), Some("sophia-key-abc"));
        assert!(!format!("{r:?}").contains("sophia-key-abc"));
        assert_eq!(r.engine_version, None);
        assert_eq!(r.storage_format, None);
    }

    #[test]
    fn record_reads_the_newer_engine_version_fields() {
        let raw = br#"{"port":1,"pid":2,"engineVersion":"0.1.4","storageFormat":1,"engineCommit":"04239410cd1f"}"#;
        let r = Record::parse(raw).unwrap();
        assert_eq!(r.engine_version.as_deref(), Some("0.1.4"));
        assert_eq!(r.storage_format, Some(1));
        assert_eq!(r.engine_commit.as_deref(), Some("04239410cd1f"));
    }

    #[test]
    fn unexpected_field_types_read_as_absent_not_as_an_unreadable_record() {
        let raw = br#"{"port":1,"pid":"x","storageFormat":"v2","engineVersion":7,"token":null}"#;
        let r = Record::parse(raw).unwrap();
        assert_eq!(
            (r.pid, r.storage_format, r.engine_version, r.token),
            (None, None, None, None)
        );
    }

    #[test]
    fn read_record_absent_and_invalid() {
        let s = Scratch::new("record");
        assert!(read_record(&s.0).unwrap().is_none());
        std::fs::write(s.0.join(RECORD_FILE), b"not json").unwrap();
        assert_eq!(
            read_record(&s.0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(live_record(&s.0).is_none());
    }

    #[test]
    fn owner_key_read() {
        let s = Scratch::new("key");
        assert_eq!(read_owner_key(&s.0).unwrap(), None);
        std::fs::write(
            s.0.join(KEY_FILE),
            br#"{"key":"  sophia-key-1 ","createdAt":"x"}"#,
        )
        .unwrap();
        assert_eq!(
            read_owner_key(&s.0).unwrap().as_deref(),
            Some("sophia-key-1")
        );
        std::fs::write(s.0.join(KEY_FILE), br#"{"key":""}"#).unwrap();
        assert_eq!(read_owner_key(&s.0).unwrap(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn holds_lock_sees_an_open_lock_file() {
        let s = Scratch::new("holds-lock");
        let me = std::process::id();
        assert_eq!(holds_lock(me, &s.0), Some(false), "no lock file");
        let lock = std::fs::File::create(s.0.join(LOCK_FILE)).unwrap();
        assert_eq!(holds_lock(me, &s.0), Some(true));
        drop(lock);
        assert_eq!(holds_lock(me, &s.0), Some(false));
        assert_eq!(holds_lock(u32::MAX, &s.0), None, "no such process");
    }

    #[test]
    fn liveness_needs_both_a_live_pid_and_an_open_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open = listener.local_addr().unwrap().port();
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        // A live process that is not us.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let live_pid = child.id();
        let rec = |pid: Option<u32>, port: u16| Record {
            port,
            pid,
            ..Default::default()
        };
        // Our own pid never counts (the engine's rule); a missing pid never counts.
        assert!(!rec(Some(std::process::id()), open).is_live());
        assert!(!rec(None, open).is_live());
        assert!(!rec(Some(0), open).is_live());
        child.wait().unwrap();
        // After wait() the pid is reaped: dead, so not live even on an open port.
        #[cfg(unix)]
        {
            assert!(!pid_alive(live_pid));
            assert!(!rec(Some(live_pid), open).is_live());
            // Our parent is alive for the whole test: live on the open port,
            // not live on a port that does not accept.
            let parent = std::os::unix::process::parent_id();
            assert!(pid_alive(parent));
            assert!(rec(Some(parent), open).is_live());
            assert!(!rec(Some(parent), closed).is_live());
        }
        #[cfg(not(unix))]
        let _ = (live_pid, closed);
        drop(listener);
    }
}
