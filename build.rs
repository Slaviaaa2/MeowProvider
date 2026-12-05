//! Stamps the binary with its build time and git commit, so the window can tell whether the
//! background service runs the same build. With no `rerun-if-changed` lines, Cargo reruns this
//! whenever a file in the package changes, i.e. on every real rebuild.

use std::{
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let commit = match git(&["rev-parse", "--short=7", "HEAD"]) {
        Some(hash) if !hash.is_empty() => {
            let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
            if dirty { format!("{hash}-dirty") } else { hash }
        }
        _ => String::new(),
    };
    println!("cargo:rustc-env=MEOW_BUILD_TIME={time}");
    println!("cargo:rustc-env=MEOW_BUILD_COMMIT={commit}");
}
