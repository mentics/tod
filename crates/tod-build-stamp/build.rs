//! Stamps the build with a hash of the source of `tod-cli` and of
//! `tod-agentd`, the time it was made, and its commit, so the app can tell when
//! the `tod-cli` beside it was built from different source (`cargo run -p tod`
//! rebuilds only `tod`), and whether the daemon it finds is the same build,
//! older (restart it), or newer (leave it): `doc/agentd.md`, "Version check".

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// The crates `tod-cli` is compiled from, relative to this one.
const CLI: &[&str] = &["../tod-cli", "../tod-core", "../tod-store", "../tod-agent"];

/// The crates the daemon is compiled from, and `tod-cli`: a daemon from before
/// a `tod-cli` change would refuse its agents' turns once restarted, so that
/// change is a new daemon build too.
const AGENTD: &[&str] =
    &["../tod-agentd-client", "../tod-agentd", "../tod-core", "../tod-store", "../tod-agent", "../tod-cli"];

fn main() {
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rustc-env=TOD_CLI_BUILD_STAMP={}", source_hash(&here, CLI));
    println!("cargo:rustc-env=TOD_AGENTD_BUILD_STAMP={}", source_hash(&here, AGENTD));
    // This script reruns only when the source changes (in a release build, also
    // on a commit), so the time it runs is when the source last changed.
    let built_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is past 1970")
        .as_secs();
    println!("cargo:rustc-env=TOD_AGENTD_BUILT_AT={built_at}");

    emit_git_identity(&here);
    emit_main_eras(&here);
}

/// A hash of every source file of `crates`, which this script then reruns on.
fn source_hash(here: &Path, crates: &[&str]) -> String {
    let mut files = Vec::new();
    for crate_dir in crates {
        let dir = here.join(crate_dir);
        for part in ["src", "Cargo.toml"] {
            let path = dir.join(part);
            println!("cargo:rerun-if-changed={}", path.display());
            collect(&path, &mut files);
        }
    }
    files.sort();
    let mut hasher = DefaultHasher::new();
    for file in &files {
        file.strip_prefix(here).unwrap_or(file).hash(&mut hasher);
        // Line endings differ between checkouts of the same commit.
        std::fs::read(file)
            .unwrap_or_else(|err| panic!("read {}: {err}", file.display()))
            .into_iter()
            .filter(|b| *b != b'\r')
            .collect::<Vec<u8>>()
            .hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

fn emit_main_eras(manifest_dir: &Path) {
    let table = ["refs/remotes/origin/main", "refs/heads/main"]
        .into_iter()
        .find_map(|main| run_git(manifest_dir, &["log", "--first-parent", "--format=%ct %H", main]))
        .unwrap_or_default();
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo defines OUT_DIR"));
    std::fs::write(out.join("main-eras.txt"), table).expect("write the packaged tod era table");
}

/// Emits `TOD_GIT_COMMIT` and `TOD_GIT_DIRTY` for the journey build-identity
/// manifest (doc/journeys/spec.md §5.3). Falls back to `"unknown"` for both
/// when git or the repository is missing, e.g. an installed build from a
/// tarball with no `.git`.
fn emit_git_identity(manifest_dir: &Path) {
    let commit = run_git(manifest_dir, &["rev-parse", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let dirty = match run_git(manifest_dir, &["status", "--porcelain"]) {
        Some(out) => (!out.trim().is_empty()).to_string(),
        None => "unknown".to_string(),
    };

    // The commit's own time (unix seconds): it orders builds, which the install
    // stamp (a hash) cannot (`tod_sandbox::golden`). Like the commit it is as of
    // the last time this script ran, which a dev build does not re-run on a
    // commit; a script that did not get a time says "unknown", never a zero.
    let commit_time = run_git(manifest_dir, &["log", "-1", "--format=%ct", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_else(|| "unknown".to_string());

    // Whether the commit is on main (an ancestor of `main` or `origin/main`),
    // so a golden sandbox made by an unmerged build never blocks a build on
    // main (`tod_sandbox::golden::plan`). "unknown" when git cannot say.
    let on_main = {
        let ancestor_of = |reference: &str| -> Option<bool> {
            let status = std::process::Command::new("git")
                .args(["merge-base", "--is-ancestor", "HEAD", reference])
                .current_dir(manifest_dir)
                .output()
                .ok()?
                .status;
            match status.code() {
                Some(0) => Some(true),
                Some(1) => Some(false),
                _ => None,
            }
        };
        match (ancestor_of("origin/main"), ancestor_of("main")) {
            (Some(true), _) | (_, Some(true)) => "true",
            (Some(false), _) | (_, Some(false)) => "false",
            (None, None) => "unknown",
        }
    };

    println!("cargo:rustc-env=TOD_GIT_COMMIT={commit}");
    println!("cargo:rustc-env=TOD_GIT_ON_MAIN={on_main}");
    println!("cargo:rustc-env=TOD_GIT_COMMIT_TIME={commit_time}");
    println!("cargo:rustc-env=TOD_GIT_DIRTY={dirty}");

    // A release build records the commit it was made from, so rerun when HEAD
    // moves. A dev build does not: a commit would otherwise relink every
    // executable, and the stamps above already rerun this
    // script whenever the source changes, which is when the commit matters.
    if is_release_profile() {
        track_git_head(manifest_dir);
    }
}

/// Whether this is the `release` profile itself. `PROFILE` cannot tell:
/// it is `release` for every profile that inherits from release, which
/// includes `dev-fast`, the one `scripts/run.sh` builds. The profile's own
/// name is the directory cargo builds it in (`<target>/[<triple>/]<profile>/
/// build/<pkg>-<hash>/out`).
fn is_release_profile() -> bool {
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    out_dir
        .ancestors()
        .nth(3)
        .and_then(Path::file_name)
        .is_some_and(|name| name == "release")
}

/// Reruns the build script when HEAD, or the ref it points to, changes. Paths
/// come from `git rev-parse --git-path`, so they are right in a linked
/// worktree (whose refs live in the common git dir, not its own) and a ref
/// that is only in `packed-refs` is not a missing file that is always dirty.
fn track_git_head(dir: &Path) {
    let path_of = |what: &str| -> Option<PathBuf> {
        let out = run_git(dir, &["rev-parse", "--git-path", what])?;
        let path = PathBuf::from(out.trim());
        Some(if path.is_absolute() { path } else { dir.join(path) })
    };
    if let Some(head) = path_of("HEAD").filter(|p| p.is_file()) {
        println!("cargo:rerun-if-changed={}", head.display());
    }
    let Some(branch) = run_git(dir, &["symbolic-ref", "-q", "HEAD"]) else {
        return;
    };
    if let Some(reference) = path_of(branch.trim()).filter(|p| p.is_file()) {
        println!("cargo:rerun-if-changed={}", reference.display());
    }
    if let Some(packed) = path_of("packed-refs").filter(|p| p.is_file()) {
        println!("cargo:rerun-if-changed={}", packed.display());
    }
}

/// Runs `git <args>` from `dir`, returning stdout on success.
fn run_git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        out.push(path.to_path_buf());
    } else if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            collect(&entry.path(), out);
        }
    }
}
