//! Build info for About and Copy diagnostics: the short git commit the
//! binary was built from (`DBREAK_GIT_SHA`). CI passes `GITHUB_SHA`; a local
//! build asks git; a source tarball without `.git` says `unknown`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    // The version About shows and the updater compares; `cargo xtask
    // update-feed` sets it to build a "newer" app for a local test feed.
    println!("cargo:rerun-if-env-changed=DBREAK_VERSION");
    let version = std::env::var("DBREAK_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    println!("cargo:rustc-env=DBREAK_VERSION={version}");
    // Rebuild the info when the checked-out commit moves: HEAD itself, the
    // branch it points to, and packed refs.
    if let Some((own, common)) = git_dirs() {
        let head = own.join("HEAD");
        watch(&head);
        if let Ok(text) = std::fs::read_to_string(&head)
            && let Some(r) = text.trim().strip_prefix("ref: ")
        {
            watch(&common.join(r));
        }
        watch(&common.join("packed-refs"));
    }
    let sha = std::env::var("GITHUB_SHA")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(git_sha)
        .map(|s| s.chars().take(9).collect::<String>())
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=DBREAK_GIT_SHA={sha}");
    #[cfg(windows)]
    windows_resource();
}

/// The icon and the details Explorer, the taskbar and the installer show.
#[cfg(windows)]
fn windows_resource() {
    let icon = "../../packaging/windows/dbreak.ico";
    println!("cargo:rerun-if-changed={icon}");
    let done = winresource::WindowsResource::new()
        .set_icon(icon)
        .set("ProductName", "DBreak")
        .set("FileDescription", "DBreak")
        .set("LegalCopyright", "MIT OR Apache-2.0")
        .compile();
    // A machine without the Windows SDK still builds; release.yml checks
    // that a shipped binary has it.
    if let Err(e) = done {
        println!("cargo:warning=no icon in dbreak.exe: {e}");
    }
}

fn git_sha() -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--short=9", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// This checkout's git folder (`HEAD`) and the one with the branches: the
/// same folder, except in a worktree, where `.git` is a file that names it.
fn git_dirs() -> Option<(PathBuf, PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let git = root.join(".git");
    if git.is_dir() {
        return Some((git.clone(), git));
    }
    let text = std::fs::read_to_string(&git).ok()?;
    let own = root.join(text.trim().strip_prefix("gitdir: ")?);
    let common = std::fs::read_to_string(own.join("commondir"))
        .map_or_else(|_| own.clone(), |c| own.join(c.trim()));
    Some((own, common))
}

/// Watch `path`, or while it is missing the nearest folder above it: a
/// missing path would run this script on every build.
fn watch(path: &Path) {
    if let Some(p) = path.ancestors().find(|p| p.exists())
        && (p == path || p.ends_with("heads") || p.parent().is_some_and(|x| x.ends_with("heads")))
    {
        println!("cargo:rerun-if-changed={}", p.display());
    }
}
