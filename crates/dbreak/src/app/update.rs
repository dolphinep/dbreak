//! Software update: only when the user asks (About → Check for updates, or
//! the palette). One request to the latest GitHub release, then, on macOS,
//! download the `.dmg`, check it against the release's `SHA256SUMS`, copy
//! `DBreak.app` out of it next to the running one and swap the two. Other
//! systems get the release page. Nothing runs at start and nothing about
//! the user is sent (a generic User-Agent; GitHub requires one).
//!
//! Testing without a release: `DBREAK_UPDATE_FEED=file:///…/release.json`
//! (written by `cargo xtask update-feed`) points the check at a local
//! GitHub-shaped release whose asset URLs are `file://` too.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::LogErr;

/// The latest published release (drafts and pre-releases are not listed).
pub(crate) const FEED: &str = "https://api.github.com/repos/dolphinep/dbreak/releases/latest";
/// Where people download by hand; also the fallback when the API refuses
/// (60 unauthenticated calls per hour per IP, shared by everyone behind
/// one office address): it redirects to `/releases/tag/<tag>`.
pub(crate) const RELEASES_PAGE: &str = "https://github.com/dolphinep/dbreak/releases/latest";
const REPO: &str = "https://github.com/dolphinep/dbreak/";
/// Release files by tag: `<DOWNLOADS>/<tag>/<asset>` (not rate-limited).
const DOWNLOADS: &str = "https://github.com/dolphinep/dbreak/releases/download";
/// The checksum file every release carries (`release.yml`).
pub(crate) const SUMS: &str = "SHA256SUMS";
/// Largest download accepted (the universal `.dmg` is ~60 MB).
const MAX_BYTES: u64 = 400 * 1024 * 1024;

/// The feed in use: `DBREAK_UPDATE_FEED` (tests, a local feed) or GitHub.
pub(crate) fn feed_url() -> String {
    std::env::var("DBREAK_UPDATE_FEED")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| FEED.to_owned())
}

/// `file://` addresses are for a local test feed only, never for a file the
/// real feed names.
fn local_feed() -> bool {
    feed_url().starts_with("file://")
}

/// This system's release asset (names fixed by `release.yml`, D15).
pub(crate) fn asset_name() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("DBreak-macos-universal.dmg")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("DBreak-linux-x86_64.tar.gz")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("DBreak-windows-x64-setup.exe")
    } else {
        None
    }
}

/// `v0.1.2` / `0.1.2-local` → numbers + pre-release tag. Pure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Version {
    pub nums: [u64; 3],
    pub pre: Option<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim().trim_start_matches('v');
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p.to_owned())),
            None => (s, None),
        };
        let core = core.split('+').next()?;
        let mut nums = [0u64; 3];
        let mut parts = core.split('.');
        for n in &mut nums {
            *n = parts.next()?.parse().ok()?;
        }
        if parts.next().is_some() {
            return None;
        }
        Some(Version { nums, pre })
    }

    /// Semver order: numbers first, then a release beats its pre-releases.
    pub fn newer_than(&self, other: &Version) -> bool {
        match self.nums.cmp(&other.nums) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => match (&self.pre, &other.pre) {
                (None, Some(_)) => true,
                (Some(a), Some(b)) => a > b,
                _ => false,
            },
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c] = self.nums;
        write!(f, "{a}.{b}.{c}")?;
        if let Some(p) = &self.pre {
            write!(f, "-{p}")?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// A newer release than the running one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Offer {
    pub version: Version,
    pub title: String,
    pub notes: String,
    pub page: String,
    /// This system's file: (name, url, size).
    pub asset: Option<(String, String, u64)>,
    pub sums_url: Option<String>,
}

/// The feed's JSON → `Some(offer)` when it is newer than `current`. Pure.
pub(crate) fn offer_from(json: &str, current: &Version) -> Result<Option<Offer>, String> {
    let r: GhRelease =
        serde_json::from_str(json).map_err(|e| format!("the release feed did not parse: {e}"))?;
    if r.draft || r.prerelease {
        return Ok(None);
    }
    let version = Version::parse(&r.tag_name)
        .ok_or_else(|| format!("the latest release has no version tag ({})", r.tag_name))?;
    if !version.newer_than(current) {
        return Ok(None);
    }
    let find = |n: &str| r.assets.iter().find(|a| a.name == n);
    Ok(Some(Offer {
        title: r.name.unwrap_or_else(|| format!("DBreak {version}")),
        notes: r.body.unwrap_or_default(),
        // It opens in the browser: only our own repository.
        page: r
            .html_url
            .filter(|u| u.starts_with(REPO))
            .unwrap_or_else(|| RELEASES_PAGE.to_owned()),
        asset: asset_name()
            .and_then(find)
            .map(|a| (a.name.clone(), a.browser_download_url.clone(), a.size)),
        sums_url: find(SUMS).map(|a| a.browser_download_url.clone()),
        version,
    }))
}

/// The fallback offer from a bare tag (no API: no title, notes or size;
/// the asset URLs follow GitHub's fixed download layout). Pure.
pub(crate) fn offer_from_tag(tag: &str, current: &Version) -> Result<Option<Offer>, String> {
    let version = Version::parse(tag)
        .ok_or_else(|| format!("the latest release has no version tag ({tag})"))?;
    if !version.newer_than(current) {
        return Ok(None);
    }
    let url = |name: &str| format!("{DOWNLOADS}/{tag}/{name}");
    Ok(Some(Offer {
        title: format!("DBreak {version}"),
        notes: String::new(),
        page: format!("https://github.com/dolphinep/dbreak/releases/tag/{tag}"),
        asset: asset_name().map(|n| (n.to_owned(), url(n), 0)),
        sums_url: Some(url(SUMS)),
        version,
    }))
}

/// `…/releases/tag/v0.1.2` (the redirect of `RELEASES_PAGE`) → `v0.1.2`.
pub(crate) fn tag_from_location(location: &str) -> Option<String> {
    let tag = location.split("/releases/tag/").nth(1)?;
    let tag = tag.split(['?', '#', '/']).next()?;
    (!tag.is_empty()).then(|| tag.to_owned())
}

/// The hex digest `SHA256SUMS` gives for `name` (`<hex>  <name>` lines). Pure.
pub(crate) fn sum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let hex = it.next()?;
        let file = it.next()?.trim_start_matches('*');
        (file == name && hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| hex.to_ascii_lowercase())
    })
}

/// The running version (`DBREAK_VERSION` at build time, else Cargo's).
pub(crate) fn current() -> Version {
    Version::parse(super::build_info::VERSION).unwrap_or(Version {
        nums: [0, 0, 0],
        pre: None,
    })
}

/// GET `url` (https, or `file://` with a local test feed), at most `max` bytes, reporting
/// progress; `cancel` stops it.
fn fetch(url: &str, max: u64, got: &AtomicU64, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    fetch_status(url, max, got, cancel).map_err(|(_, e)| e)
}

/// `fetch` that also says the HTTP status of a refused request.
fn fetch_status(
    url: &str,
    max: u64,
    got: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, (Option<u16>, String)> {
    let plain = |e: String| (None, e);
    if let Some(path) = url.strip_prefix("file://").filter(|_| local_feed()) {
        let b = dbreak_core::limits::read_capped(Path::new(path), "update file", max)
            .map_err(|e| plain(format!("{path}: {e}")))?;
        got.store(b.len() as u64, Ordering::Relaxed);
        return Ok(b);
    }
    if !url.starts_with("https://") {
        return Err(plain(format!("refusing a non-https update URL: {url}")));
    }
    dbreak_driver::runtime().block_on(async {
        let client = client()
            .build()
            .map_err(|e| plain(format!("http client: {e}")))?;
        let mut resp = client
            .get(url)
            .header(
                "Accept",
                "application/vnd.github+json, application/octet-stream",
            )
            .send()
            .await
            .map_err(|e| plain(format!("{url}: {e}")))?;
        if !resp.status().is_success() {
            let code = resp.status().as_u16();
            return Err((Some(code), format!("{url}: HTTP {}", resp.status())));
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| plain(format!("{url}: {e}")))?
        {
            if cancel.load(Ordering::Relaxed) {
                return Err(plain("stopped".into()));
            }
            out.extend_from_slice(&chunk);
            got.store(out.len() as u64, Ordering::Relaxed);
            if out.len() as u64 > max {
                return Err(plain(format!(
                    "{url}: larger than {} MB",
                    max / 1024 / 1024
                )));
            }
        }
        Ok(out)
    })
}

/// https only, redirects included.
fn client() -> reqwest::ClientBuilder {
    dbreak_ai::http_builder()
        .user_agent(concat!("dbreak/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
}

/// Ask the feed (blocking: call it off the UI thread).
pub(crate) fn check() -> Result<Option<Offer>, String> {
    let feed = feed_url();
    let body = fetch_status(
        &feed,
        4 * 1024 * 1024,
        &AtomicU64::new(0),
        &AtomicBool::new(false),
    );
    match body {
        Ok(body) => offer_from(&String::from_utf8_lossy(&body), &current()),
        // The API's hourly limit (403 / 429): ask the release page instead.
        Err((Some(403 | 429), why)) if feed == FEED => {
            tracing::info!("update feed refused ({why}); using the release page");
            offer_from_tag(&latest_tag()?, &current())
        }
        Err((_, e)) => Err(e),
    }
}

/// The latest release's tag from where `RELEASES_PAGE` redirects to.
fn latest_tag() -> Result<String, String> {
    dbreak_driver::runtime().block_on(async {
        let client = client()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("http client: {e}"))?;
        let resp = client
            .head(RELEASES_PAGE)
            .send()
            .await
            .map_err(|e| format!("{RELEASES_PAGE}: {e}"))?;
        resp.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(tag_from_location)
            .ok_or_else(|| format!("{RELEASES_PAGE}: no release found (HTTP {})", resp.status()))
    })
}

/// The `.app` this process runs from (`…/DBreak.app/Contents/MacOS/dbreak`).
pub(crate) fn current_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app")
        .then(|| app.to_path_buf())
}

/// Why in-app install is not offered here; `None` = it is.
pub(crate) fn install_blocker() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return Some(if cfg!(windows) {
            "on Windows, download the new installer from the release page and run it: it updates the installed DBreak and keeps your settings".into()
        } else {
            "on this system, download the new version from the release page".into()
        });
    }
    let Some(app) = current_bundle() else {
        return Some("this DBreak is not running from DBreak.app (a dev build?)".into());
    };
    let parent = app.parent()?;
    let probe = parent.join(format!(".dbreak-write-test-{}", std::process::id()));
    match std::fs::create_dir(&probe) {
        Ok(()) => {
            std::fs::remove_dir(&probe).log_warn("update: remove the write test");
            None
        }
        Err(e) => Some(format!(
            "cannot write next to {} ({e}); download it from the release page",
            app.display()
        )),
    }
}

/// Download progress shared with the UI.
#[derive(Default)]
pub(crate) struct Progress {
    pub got: AtomicU64,
    pub cancel: AtomicBool,
}

/// Download this system's asset, check it against `SHA256SUMS`, put the
/// new `DBreak.app` in place of the running one. Returns the bundle path to
/// relaunch. Blocking.
pub(crate) fn download_and_install(offer: &Offer, prog: &Arc<Progress>) -> Result<PathBuf, String> {
    let (name, url, _) = offer
        .asset
        .clone()
        .ok_or("this release has no file for this system")?;
    let sums_url = offer
        .sums_url
        .clone()
        .ok_or("this release has no SHA256SUMS: not installing an unchecked file")?;
    let app = current_bundle().ok_or("not running from DBreak.app")?;
    let sums = fetch(&sums_url, 64 * 1024, &AtomicU64::new(0), &prog.cancel)?;
    let want = sum_for(&String::from_utf8_lossy(&sums), &name)
        .ok_or_else(|| format!("SHA256SUMS does not list {name}"))?;
    let bytes = fetch(&url, MAX_BYTES, &prog.got, &prog.cancel)?;
    let have = hex(&Sha256::digest(&bytes));
    if have != want {
        return Err(format!(
            "{name}: checksum mismatch (expected {want}, got {have}); nothing was changed"
        ));
    }
    let dir = crate::workspace::private_dir("update").map_err(|e| format!("update folder: {e}"))?;
    let dmg = dir.join(&name);
    std::fs::write(&dmg, &bytes).map_err(|e| format!("{}: {e}", dmg.display()))?;
    let r = install_dmg(&dmg, &dir, &app);
    std::fs::remove_file(&dmg).log_warn("update: remove the download");
    r.map(|()| app)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Mount `dmg`, copy its `.app` next to `app`, swap the two, unmount.
fn install_dmg(dmg: &Path, work: &Path, app: &Path) -> Result<(), String> {
    let mnt = work.join(format!("mnt-{}", std::process::id()));
    std::fs::create_dir_all(&mnt).map_err(|e| format!("{}: {e}", mnt.display()))?;
    run(
        "/usr/bin/hdiutil",
        &[
            "attach".as_ref(),
            "-nobrowse".as_ref(),
            "-readonly".as_ref(),
            "-noautoopen".as_ref(),
            "-mountpoint".as_ref(),
            mnt.as_os_str(),
            dmg.as_os_str(),
        ],
    )?;
    let copied = (|| {
        let src = std::fs::read_dir(&mnt)
            .map_err(|e| format!("{}: {e}", mnt.display()))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "app"))
            .ok_or("the disk image has no .app")?;
        let parent = app.parent().ok_or("no parent folder")?;
        let staged = parent.join(format!(".DBreak-update-{}.app", std::process::id()));
        if staged.exists() {
            std::fs::remove_dir_all(&staged).map_err(|e| format!("{}: {e}", staged.display()))?;
        }
        run("/usr/bin/ditto", &[src.as_os_str(), staged.as_os_str()])?;
        Ok::<PathBuf, String>(staged)
    })();
    run(
        "/usr/bin/hdiutil",
        &["detach".as_ref(), "-quiet".as_ref(), mnt.as_os_str()],
    )
    .log_warn("update: unmount the download");
    std::fs::remove_dir(&mnt).log_warn("update: remove the mount folder");
    let staged = copied?;
    if !staged.join("Contents/MacOS/dbreak").is_file() {
        std::fs::remove_dir_all(&staged).log_warn("update: remove the new copy");
        return Err("the new DBreak.app has no dbreak binary; nothing was changed".into());
    }
    swap(app, &staged)
}

/// Put `staged` where `app` is; on any failure the old app stays.
pub(crate) fn swap(app: &Path, staged: &Path) -> Result<(), String> {
    let parent = app.parent().ok_or("no parent folder")?;
    let old = parent.join(format!(".DBreak-old-{}.app", std::process::id()));
    std::fs::rename(app, &old).map_err(|e| format!("move the old app aside: {e}"))?;
    if let Err(e) = std::fs::rename(staged, app) {
        let back = std::fs::rename(&old, app);
        if staged.exists() {
            std::fs::remove_dir_all(staged).log_warn("update: remove the new copy");
        }
        return Err(match back {
            Ok(()) => format!("put the new app in place: {e}; the old one is back"),
            Err(b) => format!(
                "put the new app in place: {e}. The old one could not be moved back ({b}): \
                 it is at {}, rename it to {}",
                old.display(),
                app.display()
            ),
        });
    }
    // The running process keeps its open files; the folder can go now.
    std::fs::remove_dir_all(&old).log_warn("update: remove the old app");
    Ok(())
}

/// Start `app` once this process has exited (a detached `sh` waits for
/// our pid, then `open`s it). Paths go in as arguments, never as script.
pub(crate) fn relaunch_after_exit(app: &Path) -> Result<(), String> {
    std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open \"$2\"",
            "dbreak-relaunch",
        ])
        .arg(std::process::id().to_string())
        .arg(app)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("relaunch: {e}"))
}

/// `dbreak --update`: check, and on macOS install over this `DBreak.app`.
/// Status lines go to stderr; the exit code is 0 = up to date or
/// installed, 1 = failed. The running app (if any) keeps the old copy
/// until it restarts.
pub(crate) fn run_cli() -> i32 {
    let mut out = crate::cli_out::CliOut::stderr();
    out.line(&format!(
        "dbreak {}: checking {}",
        super::build_info::version_line(),
        feed_url()
    ));
    let offer = match check() {
        Ok(Some(o)) => o,
        Ok(None) => {
            out.line("up to date");
            return 0;
        }
        Err(e) => {
            out.line(&format!("update check failed: {e}"));
            return 1;
        }
    };
    out.line(&format!(
        "DBreak {} is available ({})",
        offer.version, offer.page
    ));
    if let Some(why) = install_blocker() {
        out.line(&format!("not installing: {why}"));
        return 1;
    }
    match download_and_install(&offer, &Arc::new(Progress::default())) {
        Ok(app) => {
            out.line(&format!(
                "installed DBreak {} at {}",
                offer.version,
                app.display()
            ));
            0
        }
        Err(e) => {
            out.line(&format!("update failed: {e}"));
            1
        }
    }
}

fn run(prog: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let out = std::process::Command::new(prog)
        .args(args)
        .output()
        .map_err(|e| format!("{prog}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{prog} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).expect(s)
    }

    #[test]
    fn versions_compare_like_semver() {
        assert!(v("v0.1.1").newer_than(&v("0.1.0")));
        assert!(v("0.2.0").newer_than(&v("0.1.9")));
        assert!(v("0.1.0").newer_than(&v("0.1.0-local")));
        assert!(v("0.1.1-local").newer_than(&v("0.1.0")));
        assert!(!v("0.1.0").newer_than(&v("0.1.0")));
        assert!(!v("0.1.0-local").newer_than(&v("0.1.0")));
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("x.y.z"), None);
        assert_eq!(v("v1.2.3-rc1").to_string(), "1.2.3-rc1");
    }

    fn feed(tag: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "name": format!("DBreak {tag}"),
            "body": "notes",
            "html_url": "https://example.invalid/r",
            "draft": false,
            "prerelease": false,
            "assets": [
                {"name": "DBreak-macos-universal.dmg", "browser_download_url": "https://x/m.dmg", "size": 9},
                {"name": "DBreak-linux-x86_64.tar.gz", "browser_download_url": "https://x/l.tgz", "size": 8},
                {"name": "DBreak-windows-x64.zip", "browser_download_url": "https://x/w.zip", "size": 7},
                {"name": "DBreak-windows-x64-setup.exe", "browser_download_url": "https://x/w.exe", "size": 6},
                {"name": "SHA256SUMS", "browser_download_url": "https://x/sums", "size": 1}
            ]
        })
        .to_string()
    }

    #[test]
    fn an_offer_only_for_a_newer_release_with_this_systems_file() {
        let cur = v("0.1.0");
        assert_eq!(offer_from(&feed("v0.1.0"), &cur), Ok(None));
        let o = offer_from(&feed("v0.1.1"), &cur)
            .expect("parses")
            .expect("newer");
        assert_eq!(o.version, v("0.1.1"));
        assert_eq!(o.sums_url.as_deref(), Some("https://x/sums"));
        assert_eq!(o.asset.map(|a| a.0).as_deref(), asset_name());
        assert!(offer_from("{not json", &cur).is_err());
    }

    /// The feed cannot make DBreak read a local file, use plain http or
    /// open another site.
    #[test]
    fn addresses_from_the_feed_are_not_trusted() {
        let get = |u: &str| fetch(u, 1024, &AtomicU64::new(0), &AtomicBool::new(false));
        assert!(get("file:///etc/hosts").is_err());
        assert!(get("http://example.invalid/x").is_err());
        let o = offer_from(&feed("v9.0.0"), &v("0.1.0"))
            .expect("parses")
            .expect("newer");
        assert_eq!(o.page, RELEASES_PAGE);
    }

    #[test]
    fn checksums_are_looked_up_by_exact_name() {
        let h = "a".repeat(64);
        let sums = format!(
            "{h}  DBreak-macos-universal.dmg\n{}  other\n",
            "b".repeat(64)
        );
        assert_eq!(
            sum_for(&sums, "DBreak-macos-universal.dmg"),
            Some(h.clone())
        );
        assert_eq!(sum_for(&sums, "DBreak-macos"), None);
        assert_eq!(sum_for("short  x", "x"), None);
    }

    #[test]
    fn asset_names_match_the_release_workflow() {
        let yml = include_str!("../../../../.github/workflows/release.yml");
        for n in [
            "DBreak-macos-universal.dmg",
            "DBreak-linux-x86_64.tar.gz",
            "DBreak-windows-x64-setup.exe",
            SUMS,
        ] {
            assert!(yml.contains(n), "{n} not in release.yml");
        }
    }

    #[test]
    fn swap_puts_the_new_app_in_place_and_drops_the_old_one() {
        let dir = std::env::temp_dir().join(format!("dbreak-swap-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let app = dir.join("DBreak.app");
        let staged = dir.join(".DBreak-update.app");
        std::fs::create_dir_all(app.join("Contents")).expect("mk");
        std::fs::write(app.join("Contents/v"), "old").expect("w");
        std::fs::create_dir_all(staged.join("Contents")).expect("mk");
        std::fs::write(staged.join("Contents/v"), "new").expect("w");
        swap(&app, &staged).expect("swap");
        assert_eq!(
            std::fs::read_to_string(app.join("Contents/v")).expect("r"),
            "new"
        );
        assert!(!staged.exists());
        let left: Vec<_> = std::fs::read_dir(&dir).expect("ls").collect();
        assert_eq!(left.len(), 1, "only DBreak.app is left");
        // A missing staged app leaves the old one where it was.
        assert!(swap(&app, &dir.join("missing.app")).is_err());
        assert!(app.join("Contents/v").is_file());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// When the API is out of calls, the tag from the release page's
    /// redirect becomes an offer with GitHub's download URLs.
    #[test]
    fn a_bare_tag_makes_an_offer_with_download_urls() {
        assert_eq!(
            tag_from_location("https://github.com/dolphinep/dbreak/releases/tag/v0.2.0").as_deref(),
            Some("v0.2.0")
        );
        assert_eq!(
            tag_from_location("https://github.com/dolphinep/dbreak/releases"),
            None
        );
        let cur = Version::parse("0.1.0").unwrap();
        let o = offer_from_tag("v0.2.0", &cur).unwrap().unwrap();
        assert_eq!(o.version, Version::parse("0.2.0").unwrap());
        assert_eq!(
            o.sums_url.as_deref(),
            Some("https://github.com/dolphinep/dbreak/releases/download/v0.2.0/SHA256SUMS")
        );
        if let (Some(name), Some((n, url, size))) = (asset_name(), &o.asset) {
            assert_eq!(n, name);
            assert!(url.ends_with(&format!("/download/v0.2.0/{name}")));
            assert_eq!(*size, 0, "size unknown without the API");
        }
        assert_eq!(offer_from_tag("v0.1.0", &cur).unwrap(), None);
    }
}
