//! `cargo xtask install` and `cargo xtask update-feed` (macOS).
//!
//! - `install [--duckdb]`: `dist`, then put the new `DBreak.app` in
//!   `/Applications` (or `--to <folder>`), the old one moved aside first and
//!   removed after. Refuses while that DBreak is running.
//! - `update-feed --version <v> [--duckdb]`: `dist` with `DBREAK_VERSION=<v>`,
//!   then `target/update-feed/` = a GitHub-shaped `release.json` + the `.dmg`
//!   under its release name + `SHA256SUMS`, all `file://`. Point an installed
//!   DBreak at it with `DBREAK_UPDATE_FEED=file://…/release.json` to try the
//!   in-app update without publishing anything.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::{dist, root, run};

const MAC_DMG: &str = "DBreak-macos-universal.dmg";

fn mac_only() -> Result<(), String> {
    if cfg!(target_os = "macos") {
        Ok(())
    } else {
        Err("macOS only".into())
    }
}

fn dist_dir() -> PathBuf {
    root().join("target").join("dist")
}

/// The newest `dbreak-*-macos-*.<ext>` `dist` wrote.
fn newest(ext: &str) -> Result<PathBuf, String> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dist_dir())
        .map_err(|e| format!("target/dist: {e}"))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("dbreak-") && n.contains("-macos-"))
                && p.extension().is_some_and(|x| x == ext)
        })
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    found.sort();
    found
        .pop()
        .map(|(_, p)| p)
        .ok_or_else(|| format!("no target/dist/dbreak-*-macos-*.{ext}"))
}

fn split(args: &[String]) -> (Vec<String>, Option<String>, Option<String>) {
    let mut pass = Vec::new();
    let (mut to, mut version) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--to" => to = it.next().cloned(),
            "--version" => version = it.next().cloned(),
            _ => pass.push(a.clone()),
        }
    }
    (pass, to, version)
}

pub(crate) fn install(args: &[String]) -> Result<(), String> {
    mac_only()?;
    let (pass, to, _) = split(args);
    dist(&pass)?;
    let zip = newest("zip")?;
    let folder = PathBuf::from(to.unwrap_or_else(|| "/Applications".into()));
    let app = folder.join("DBreak.app");
    let exe = app.join("Contents/MacOS/dbreak");
    let busy = Command::new("pgrep")
        .args(["-f"])
        .arg(&exe)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if busy {
        return Err(format!("{} is running: quit it first", app.display()));
    }
    let stage = root().join("target").join("install-stage");
    if stage.exists() {
        std::fs::remove_dir_all(&stage).map_err(|e| e.to_string())?;
    }
    let mut x = Command::new("ditto");
    x.args(["-x", "-k"]).arg(&zip).arg(&stage);
    run(x, "ditto -x (unzip DBreak.app)")?;
    let new_app = stage.join("DBreak.app");
    // `ditto` copies across volumes; the old app is moved aside first so a
    // failed copy leaves it in place.
    let old = folder.join(".DBreak-old.app");
    if old.exists() {
        std::fs::remove_dir_all(&old).map_err(|e| e.to_string())?;
    }
    let had_old = app.exists();
    if had_old {
        std::fs::rename(&app, &old).map_err(|e| format!("move {}: {e}", app.display()))?;
    }
    let mut cp = Command::new("ditto");
    cp.arg(&new_app).arg(&app);
    if let Err(e) = run(cp, "ditto DBreak.app") {
        if had_old {
            std::fs::rename(&old, &app).ok();
        }
        return Err(e);
    }
    if had_old {
        std::fs::remove_dir_all(&old).ok();
    }
    std::fs::remove_dir_all(&stage).ok();
    println!("installed {}", app.display());
    Ok(())
}

pub(crate) fn update_feed(args: &[String]) -> Result<(), String> {
    mac_only()?;
    let (pass, _, version) = split(args);
    let version =
        version.ok_or("update-feed needs --version <v> (newer than the installed one)")?;
    // A child `cargo xtask dist` with the variable set: its cargo build
    // passes it to `build.rs`, and `dist` names the files after it.
    let mut d = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    d.current_dir(root())
        .env("DBREAK_VERSION", &version)
        .args(["xtask", "dist"])
        .args(&pass);
    run(d, &format!("dist with DBREAK_VERSION={version}"))?;
    let dmg = newest("dmg")?;
    let out = root().join("target").join("update-feed");
    if out.exists() {
        std::fs::remove_dir_all(&out).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let asset = out.join(MAC_DMG);
    std::fs::copy(&dmg, &asset).map_err(|e| format!("copy {}: {e}", dmg.display()))?;
    let sum = sha256(&asset)?;
    std::fs::write(out.join("SHA256SUMS"), format!("{sum}  {MAC_DMG}\n"))
        .map_err(|e| e.to_string())?;
    let url = |p: &Path| format!("file://{}", p.display());
    let size = std::fs::metadata(&asset).map_err(|e| e.to_string())?.len();
    let json = format!(
        "{{\n  \"tag_name\": \"v{version}\",\n  \"name\": \"DBreak {version} (local test feed)\",\n  \
         \"body\": \"Local update feed written by `cargo xtask update-feed`.\",\n  \
         \"html_url\": \"{page}\",\n  \"draft\": false,\n  \"prerelease\": false,\n  \"assets\": [\n    \
         {{\"name\": \"{MAC_DMG}\", \"browser_download_url\": \"{dmg_url}\", \"size\": {size}}},\n    \
         {{\"name\": \"SHA256SUMS\", \"browser_download_url\": \"{sums_url}\", \"size\": 0}}\n  ]\n}}\n",
        page = url(&out),
        dmg_url = url(&asset),
        sums_url = url(&out.join("SHA256SUMS")),
    );
    let feed = out.join("release.json");
    std::fs::write(&feed, json).map_err(|e| e.to_string())?;
    println!(
        "update feed: {}\ntry it: DBREAK_UPDATE_FEED={} /Applications/DBreak.app/Contents/MacOS/dbreak",
        feed.display(),
        url(&feed)
    );
    Ok(())
}

fn sha256(p: &Path) -> Result<String, String> {
    let o = Command::new("shasum")
        .args(["-a", "256"])
        .arg(p)
        .output()
        .map_err(|e| format!("shasum: {e}"))?;
    String::from_utf8_lossy(&o.stdout)
        .split_whitespace()
        .next()
        .map(str::to_owned)
        .ok_or_else(|| "shasum printed nothing".into())
}
