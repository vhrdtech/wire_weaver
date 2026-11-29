//! `motor_demo --version`: version, git SHA (`-dirty` with uncommitted changes) and commit time, `unknown` without git.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .env("TZ", "UTC")
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// `rerun-if-changed` on a missing path would rerun the script on every build.
fn watch(path: &str) {
    if Path::new(path).exists() {
        println!("cargo:rerun-if-changed={path}");
    }
}

fn main() {
    if let Some(git_dir) = git(&["rev-parse", "--git-dir"]) {
        let common_dir = git(&["rev-parse", "--git-common-dir"]).unwrap_or_else(|| git_dir.clone());
        watch(&format!("{git_dir}/HEAD"));
        watch(&format!("{git_dir}/index"));
        // a commit moves the branch's ref file, or packed-refs, and leaves HEAD as it is
        if let Some(r) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watch(&format!("{common_dir}/{r}"));
        }
        watch(&format!("{common_dir}/packed-refs"));
    }
    let version = env!("CARGO_PKG_VERSION");
    let long = match (
        git(&["rev-parse", "--short", "HEAD"]),
        git(&[
            "log",
            "-1",
            "--format=%cd",
            "--date=format-local:%-d %b %Y %H:%M UTC",
        ]),
    ) {
        (Some(sha), Some(time)) => {
            let dirty = git(&["status", "--porcelain"]).is_some_and(|s| !s.is_empty());
            let dirty = if dirty { "-dirty" } else { "" };
            format!("{version} ({sha}{dirty}, commit {time})")
        }
        _ => format!("{version} (unknown)"),
    };
    println!("cargo:rustc-env=MOTOR_DEMO_VERSION={long}");
}
