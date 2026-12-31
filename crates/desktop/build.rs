use std::{env, path::Path, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

fn revision() -> Option<String> {
    // A source archive extracted inside another repository has no revision of its own.
    if !Path::new("../../.git").exists() {
        return None;
    }
    // HEAD moves on checkout, the branch ref moves on commit. Git resolves
    // both paths for linked worktrees, where .git is a file.
    let head = git(&["rev-parse", "--git-path", "HEAD"])?;
    println!("cargo:rerun-if-changed={head}");
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        let path = git(&["rev-parse", "--git-path", &branch])?;
        println!("cargo:rerun-if-changed={path}");
    }
    let hash = git(&["rev-parse", "--verify", "HEAD"])?;
    let short = hash.get(..8)?;
    short
        .bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then(|| short.to_owned())
}

fn build_label() -> String {
    println!("cargo:rerun-if-env-changed=RERA21_RELEASE_VERSION");
    let version = env::var("RERA21_RELEASE_VERSION").unwrap_or_default();
    if !version.is_empty() {
        // This value enters a Cargo directive, the menu and the CLI verbatim.
        let valid = version.strip_prefix('v').is_some_and(|number| {
            number.split('.').count() == 3
                && number.split('.').all(|part| {
                    !part.is_empty()
                        && (part == "0" || !part.starts_with('0'))
                        && part.bytes().all(|b| b.is_ascii_digit())
                })
        });
        assert!(valid, "RERA21_RELEASE_VERSION must be a vX.Y.Z tag");
        return format!("RERA21 {version}");
    }
    revision().map_or_else(String::new, |sha| format!("RERA21 {sha}"))
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=RERA21_BUILD_LABEL={}", build_label());

    // Windows defaults to 1 MB, too small for match startup.
    const STACK_BYTES: u32 = 8 * 1024 * 1024;
    // Read the target from Cargo: cfg!(windows) would describe the build host.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let arg = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => format!("/STACK:{STACK_BYTES}"),
        _ => format!("-Wl,--stack,{STACK_BYTES}"),
    };
    println!("cargo:rustc-link-arg-bins={arg}");
}
