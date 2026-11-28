//! `sophia open`: bring the engine up (as `sophia up` does) and open the
//! link in a browser. With no display to open one on, print the link
//! instead. The key is printed only with `--show-key`; the browser always
//! gets the whole link (it needs the key to sign in).

use serde_json::json;

use super::up::{bring_up, without_key, Up};
use super::{Outcome, UpArgs};
use crate::backend::local::find_on_path;

/// The program that opens a URL in a browser here, if there is a display.
pub fn opener(os: &str, env: sophia_home::Env) -> Option<Vec<String>> {
    match os {
        "macos" => Some(vec!["open".into()]),
        "windows" => Some(vec![
            "cmd".into(),
            "/C".into(),
            "start".into(),
            String::new(),
        ]),
        _ => {
            let display = env("DISPLAY").is_some() || env("WAYLAND_DISPLAY").is_some();
            let path = env("PATH").unwrap_or_default();
            let xdg = find_on_path("xdg-open", std::ffi::OsStr::new(&path))?;
            display.then(|| vec![xdg.display().to_string()])
        }
    }
}

pub async fn run(v: &UpArgs) -> anyhow::Result<Outcome> {
    let Up {
        home,
        mut out,
        full_link,
        ..
    } = bring_up(v).await?;
    let shown = if v.show_key {
        full_link.clone()
    } else {
        without_key(&full_link)
    };
    out["url"] = json!(shown);
    out["keyWithheld"] = json!(!v.show_key);
    let opened = match opener(std::env::consts::OS, &sophia_home::process_env) {
        Some(cmd) => {
            let status = std::process::Command::new(&cmd[0])
                .args(&cmd[1..])
                .arg(&full_link)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            out["opener"] = json!(cmd[0]);
            matches!(status, Ok(s) if s.success())
        }
        None => false,
    };
    out["opened"] = json!(opened);
    let mut text = if opened {
        format!(
            "Opened Sophia for {} in your browser ({shown}).",
            home.dir.display()
        )
    } else {
        format!("No browser to open here. Open Sophia: {shown}")
    };
    if !v.show_key && !opened {
        text.push_str("\n  (key withheld; `sophia open --show-key` prints the whole link)");
    }
    Ok(Outcome::ok(out, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_display_means_no_opener_on_linux() {
        let none = |_: &str| None;
        assert_eq!(opener("linux", &none), None);
        assert_eq!(opener("macos", &none), Some(vec!["open".to_string()]));
    }
}
