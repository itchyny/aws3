//! The build script, which sets the version with the revision of the commit
//! for the version output.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for path in [".git/HEAD", ".git/refs"] {
        if Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let version = env!("CARGO_PKG_VERSION");
    let revision = Path::new(".git")
        .exists()
        .then(|| {
            Command::new("git")
                .args(["rev-parse", "--short", "HEAD"])
                .output()
                .ok()
        })
        .flatten()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());
    match revision {
        Some(rev) => println!("cargo:rustc-env=AWS3_VERSION={version} ({})", rev.trim()),
        None => println!("cargo:rustc-env=AWS3_VERSION={version}"),
    }
}
