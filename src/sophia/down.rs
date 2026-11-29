//! `sophia down`: SIGTERM the engine serving this home, wait up to 20 s.
//!
//! Only the pid in a LIVE record is signalled, and only once
//! [`super::identity::verify`] confirms it is this home's engine (it answers
//! `/health`, accepts the home's key and reports the record's start time; on
//! Linux it must also hold `.lock`). A pid from a record can belong to an
//! unrelated process by now. Nothing else is ever signalled.

use std::time::{Duration, Instant};

use serde_json::json;

use super::{home_json, record_json, Common, Outcome};

/// How long `down` waits for the engine to exit after SIGTERM.
pub const STOP_WAIT: Duration = Duration::from_secs(20);

pub async fn run(c: &Common) -> anyhow::Result<Outcome> {
    let home = c.resolved()?;
    let mut out = home_json(&home);
    let Some(record) = sophia_home::live_record(&home.dir) else {
        out["wasRunning"] = json!(false);
        out["stopped"] = json!(false);
        return Ok(Outcome::ok(
            out,
            format!(
                "No engine is serving {}; nothing to stop.",
                home.dir.display()
            ),
        ));
    };
    out["engine"] = record_json(&record);
    out["wasRunning"] = json!(true);
    let pid = record.pid.unwrap_or_default();
    match stop(&home.dir, &record).await? {
        Stop::NotConfirmed(why) => {
            out["stopped"] = json!(false);
            out["identity"] = json!(why);
            Ok(Outcome::failed(
                out,
                format!(
                    "not stopping pid {pid}: {why}. Only this home's engine is ever signalled."
                ),
            ))
        }
        Stop::Stopped(how) => {
            out["identity"] = json!(how);
            out["stopped"] = json!(true);
            Ok(Outcome::ok(
                out,
                format!("Stopped the engine for {} (pid {pid}).", home.dir.display()),
            ))
        }
        Stop::StillRunning(how) => {
            out["identity"] = json!(how);
            out["stopped"] = json!(false);
            Ok(Outcome::failed(
                out,
                format!(
                    "Sent SIGTERM to pid {pid}; it is still running after {}s.",
                    STOP_WAIT.as_secs()
                ),
            ))
        }
    }
}

/// What [`stop`] did.
pub enum Stop {
    /// Confirmed (how) and stopped.
    Stopped(String),
    /// Confirmed (how), signalled, still running after [`STOP_WAIT`].
    StillRunning(String),
    /// Not confirmed to be this home's engine (why); not signalled.
    NotConfirmed(String),
}

/// SIGTERM the engine `record` names, once [`super::identity::verify`]
/// confirms it is `home`'s engine, and wait up to [`STOP_WAIT`].
pub async fn stop(home: &std::path::Path, record: &sophia_home::Record) -> anyhow::Result<Stop> {
    let Some(pid) = record.pid else {
        return Ok(Stop::NotConfirmed("the record names no pid".into()));
    };
    let how = match super::identity::verify(home, record).await {
        super::identity::Identity::Confirmed(how) => how,
        other => return Ok(Stop::NotConfirmed(other.reason().to_string())),
    };
    terminate(pid)?;
    let deadline = Instant::now() + STOP_WAIT;
    while sophia_home::pid_alive(pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(if sophia_home::pid_alive(pid) {
        Stop::StillRunning(how)
    } else {
        Stop::Stopped(how)
    })
}

#[cfg(unix)]
fn terminate(pid: u32) -> anyhow::Result<()> {
    // SAFETY: kill(2) on a pid confirmed above to be this home's engine.
    let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn terminate(_pid: u32) -> anyhow::Result<()> {
    anyhow::bail!("`sophia down` is not supported on this system yet; stop gardend directly")
}
