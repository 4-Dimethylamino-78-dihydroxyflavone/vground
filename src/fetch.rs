//! Getting gsbox onto a machine that has none.
//!
//! gsbox publishes no binaries — every one of its GitHub releases has zero
//! assets, and it is on no package registry — so the only official form is
//! its Go source. When gsbox cannot be found, vground builds it once from
//! that source:
//!
//!   1. the official Go toolchain from go.dev, checked against a pinned SHA-256;
//!   2. gsbox's source at a pinned commit, checked against a pinned SHA-256;
//!   3. `go build`, whose module downloads Go verifies against gsbox's go.sum;
//!   4. `--selftest` against the result — the build is kept only if it passes.
//!
//! Every pin is a hash, never "latest": the self-test and the measured facts
//! in ADR-0001 are about a specific gsbox, and a download that changed under
//! the same name must fail rather than be trusted. Moving a pin means re-running
//! the self-test and the container-version probes against the new build.
//!
//! The result lives in the cache the sibling tools share, not beside vground,
//! so it needs no write access to wherever vground was unzipped.

use crate::sha256;
use std::path::{Path, PathBuf};
use std::process::Command;

/// gsbox `main` on 2026-11-30: tag v4.10.0 plus README/docs commits. It
/// reports itself as v4.10.0.
pub const GSBOX_COMMIT: &str = "3d6eee3cc96c9a16308bbdfb9db97bfba57ccfff";
pub const GSBOX_VERSION: &str = "v4.10.0";
const GSBOX_SRC_SHA256: &str = "876da460cd5c2bd03772b969f02957ecf4c5e081b48b932cbfc3f71412ead11a";

const GO_VERSION: &str = "go1.27.4";
/// (os, arch, archive, sha256), from go.dev/dl/?mode=json.
const GO: [(&str, &str, &str, &str); 6] = [
    ("windows", "x86_64", "windows-amd64.zip", "178ab98950ac69ab25069307dc6ade79f3816e414cce95b4da166a115cde1e7e"),
    ("windows", "aarch64", "windows-arm64.zip", "9e7a72565792b8ab370b37ac9ac109799237abacb39ff2f541c438b963c0cc64"),
    ("linux", "x86_64", "linux-amd64.tar.gz", "7226736c2339719cda28fbf3a54d71aa63bcefe376e98cef00034268dab24840"),
    ("linux", "aarch64", "linux-arm64.tar.gz", "3392582988a273a87ab5043ee1b2c9c17a2c3c00580bf9326c47a2e0aaaeac92"),
    ("macos", "x86_64", "darwin-amd64.tar.gz", "2b799377704ef12db39bd254995d5c348c9cc8d86562ca817724390e56c38f43"),
    ("macos", "aarch64", "darwin-arm64.tar.gz", "91a44a2b8a716600ad94a4f143e156116620db8828086a6e3602291be9bd0bb4"),
];

/// `VGROUND_NO_FETCH` set to anything but `0` turns the build off — for CI
/// and air-gapped machines, where a silent multi-minute download is worse
/// than an error. `V_NO_FETCH` does it for every sibling tool at once.
pub fn allowed() -> bool {
    std::env::var("VGROUND_NO_FETCH").map_or(true, |v| v.trim() == "0")
        && std::env::var("V_NO_FETCH").map_or(true, |v| matches!(v.trim(), "" | "0"))
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "gsbox.exe" } else { "gsbox" }
}

fn var(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Where gsbox is built and kept: `~/.cache/v-tools/gsbox`.
fn home() -> Option<PathBuf> {
    let cache = || var("HOME").map(|h| h.join(".cache"));
    let base = if cfg!(windows) {
        // Not LOCALAPPDATA: a program started by a packaged (Store) app sees a
        // private copy of that folder, and what it keeps there nobody else finds.
        var("USERPROFILE").map(|h| h.join(".cache")).or_else(cache)
    } else {
        var("XDG_CACHE_HOME").or_else(cache)
    };
    Some(base?.join("v-tools").join("gsbox"))
}

/// Where vground 0.4.0 kept it. Still looked in, no longer written to.
fn old_home() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local").join("share")))
    };
    Some(base?.join("vground").join("gsbox"))
}

/// Where a built gsbox may be: one folder per pinned commit, so moving the
/// pin builds afresh instead of reusing a different gsbox.
pub fn installed() -> Vec<PathBuf> {
    [home(), old_home()].into_iter().flatten().map(kept_in).collect()
}

fn kept_in(home: PathBuf) -> PathBuf {
    home.join(&GSBOX_COMMIT[..12]).join(exe_name())
}

/// Build gsbox and return its path. Progress goes to stderr.
pub fn build() -> Result<PathBuf, String> {
    let root = home().ok_or("cannot find a home folder (USERPROFILE / HOME) to keep gsbox in")?;
    let dest = kept_in(root.clone());
    if dest.is_file() {
        return Ok(dest);
    }
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let &(_, _, go_file, go_sha) = GO
        .iter()
        .find(|g| g.0 == os && g.1 == arch)
        .ok_or_else(|| format!("no pinned Go toolchain for {os}/{arch}; install gsbox yourself and set VGROUND_GSBOX"))?;

    // Per-process, so two vground runs that both found nothing do not trip
    // over each other; whichever finishes second simply finds `dest` there.
    let work = root.join(format!("build-{}", std::process::id()));
    let _ = remove_tree(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let r = build_in(&work, &dest, go_file, go_sha);
    let left = remove_tree(&work);
    let path = r?;
    if let Err(e) = left {
        eprintln!("[vground] note    could not remove the build folder {} ({e}); it is safe to delete", work.display());
    }
    Ok(path)
}

fn build_in(work: &Path, dest: &Path, go_file: &str, go_sha: &str) -> Result<PathBuf, String> {
    eprintln!(
        "[vground] gsbox   not found — building gsbox {GSBOX_VERSION} (commit {}) from its official source.\n\
         [vground]         One time only: downloads ~80 MB (Go {}) and takes a few minutes.\n\
         [vground]         To skip, put gsbox where vground can find it, or set V_NO_FETCH=1.",
        &GSBOX_COMMIT[..7],
        GO_VERSION.trim_start_matches("go"),
    );

    let go_arc = work.join(format!("go.{}", if go_file.ends_with(".zip") { "zip" } else { "tar.gz" }));
    step("download", &format!("Go {} toolchain", GO_VERSION.trim_start_matches("go")));
    download(&format!("https://go.dev/dl/{GO_VERSION}.{go_file}"), &go_arc)?;
    verify(&go_arc, go_sha)?;

    let src_arc = work.join("gsbox-src.tar.gz");
    step("download", "gsbox source");
    download(&format!("https://codeload.github.com/gotoeasy/gsbox/tar.gz/{GSBOX_COMMIT}"), &src_arc)?;
    verify(&src_arc, GSBOX_SRC_SHA256)?;

    step("unpack", "");
    extract(&go_arc, work)?;
    extract(&src_arc, work)?;
    let goroot = work.join("go");
    let go = goroot.join("bin").join(if cfg!(windows) { "go.exe" } else { "go" });
    let src = work.join(format!("gsbox-{GSBOX_COMMIT}"));
    if !go.is_file() || !src.join("go.mod").is_file() {
        return Err("the downloaded archives did not unpack as expected".into());
    }

    step("build", "gsbox (Go fetches its modules and checks them against go.sum)");
    let out = work.join(exe_name());
    let gopath = work.join("gopath");
    let status = Command::new(&go)
        .args(["build", "-trimpath", "-ldflags", "-s -w", "-o"])
        .arg(&out)
        .arg(".")
        .current_dir(&src)
        // Nothing from the machine's own Go setup, if it has one, and nothing
        // left behind: every Go path points inside the throwaway folder.
        .env("GOROOT", &goroot)
        .env("GOPATH", &gopath)
        .env("GOMODCACHE", gopath.join("mod"))
        .env("GOCACHE", work.join("gocache"))
        .env("GOENV", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOFLAGS", "-mod=readonly")
        .env("GOTELEMETRY", "off")
        .env("CGO_ENABLED", "0")
        .status()
        .map_err(|e| format!("could not run the Go toolchain: {e}"))?;
    // Go marks its module cache read-only; let it clear its own.
    let _ = Command::new(&go)
        .args(["clean", "-modcache"])
        .env("GOROOT", &goroot)
        .env("GOPATH", &gopath)
        .env("GOMODCACHE", gopath.join("mod"))
        .env("GOENV", "off")
        .env("GOTOOLCHAIN", "local")
        .output();
    if !status.success() || !out.is_file() {
        return Err(format!("building gsbox failed ({status}); the messages above say why"));
    }

    step("check", "running the self-test against the new build");
    let report = crate::gsbox::selftest(&out.to_string_lossy())
        .map_err(|e| format!("the gsbox that was just built failed vground's self-test, so it was not kept: {e}"))?;
    eprintln!("[vground]         {report}");

    let dir = dest.parent().unwrap();
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !dest.is_file() {
        std::fs::rename(&out, dest)
            .or_else(|_| std::fs::copy(&out, dest).map(|_| ()))
            .map_err(|e| format!("could not move gsbox into {}: {e}", dir.display()))?;
    }
    let _ = std::fs::write(
        dir.join("SOURCE.txt"),
        format!(
            "gsbox {GSBOX_VERSION}, built by vground from https://github.com/gotoeasy/gsbox/tree/{GSBOX_COMMIT}\n\
             with Go {} (go.dev). gsbox is GPL-3.0: the source is at that address.\n",
            GO_VERSION.trim_start_matches("go")
        ),
    );
    eprintln!("[vground] gsbox   built and kept at {}", dest.display());
    Ok(dest.to_path_buf())
}

fn step(what: &str, detail: &str) {
    eprintln!("[vground] {what:<7} {detail}");
}

fn download(url: &str, to: &Path) -> Result<(), String> {
    // curl ships with Windows 10 1803+ and every macOS and Linux desktop. The
    // System32 copy is named outright so a Git Bash or MSYS curl earlier on
    // PATH cannot change the behaviour.
    let curl = system_tool("curl");
    let out = Command::new(&curl)
        .args(["-fsSL", "--retry", "3", "--connect-timeout", "30", "-o"])
        .arg(to)
        .arg(url)
        .output()
        .map_err(|e| format!("could not run curl to download gsbox's ingredients: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "download failed: {url}\n{}Check the internet connection (or proxy), then try again.",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

fn verify(p: &Path, want: &str) -> Result<(), String> {
    let got = sha256::file(p)?;
    if got != want {
        let _ = std::fs::remove_file(p);
        return Err(format!(
            "{} does not match its pinned SHA-256 (expected {want}, got {got}). Not using it. \
             If this persists, the upstream file changed: install gsbox yourself and set VGROUND_GSBOX.",
            p.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    Ok(())
}

fn extract(arc: &Path, into: &Path) -> Result<(), String> {
    // Windows' own tar.exe is bsdtar, which reads zip as well as tar.gz; a
    // GNU tar earlier on PATH (Git for Windows ships one) reads only tar.
    let out = Command::new(system_tool("tar"))
        .arg("-xf")
        .arg(arc)
        .arg("-C")
        .arg(into)
        .output()
        .map_err(|e| format!("could not run tar: {e}"))?;
    if !out.status.success() {
        return Err(format!("could not unpack {}: {}", arc.display(), String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

fn system_tool(name: &str) -> PathBuf {
    if cfg!(windows) {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let p = PathBuf::from(root).join("System32").join(format!("{name}.exe"));
            if p.is_file() {
                return p;
            }
        }
    }
    PathBuf::from(name)
}

/// `remove_dir_all`, after clearing the read-only bit Go leaves on its files.
fn remove_tree(p: &Path) -> std::io::Result<()> {
    if !p.exists() {
        return Ok(());
    }
    fn writable(p: &Path) {
        if let Ok(md) = std::fs::symlink_metadata(p) {
            let mut perm = md.permissions();
            if perm.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                let _ = std::fs::set_permissions(p, perm);
            }
            if md.is_dir() {
                if let Ok(rd) = std::fs::read_dir(p) {
                    for e in rd.flatten() {
                        writable(&e.path());
                    }
                }
            }
        }
    }
    writable(p);
    std::fs::remove_dir_all(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_are_whole_hashes() {
        assert_eq!(GSBOX_COMMIT.len(), 40);
        for h in std::iter::once(GSBOX_SRC_SHA256).chain(GO.iter().map(|g| g.3)) {
            assert_eq!(h.len(), 64);
            assert!(h.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{h}");
        }
    }

    #[test]
    fn the_install_folder_is_named_by_commit() {
        for p in installed() {
            assert!(p.to_string_lossy().contains(&GSBOX_COMMIT[..12]));
        }
    }
}
