use std::path::Path;
use std::process::Command;

fn normalize_tag_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed
        .strip_prefix('v')
        .filter(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .unwrap_or(trimmed);
    Some(stripped.to_string())
}

fn resolve_version() -> String {
    if let Ok(explicit) = std::env::var("INTERNXT_DRIVE_HEADLESS_VERSION")
        && let Some(v) = normalize_tag_version(&explicit)
    {
        return v;
    }

    if let Ok(ci_tag) = std::env::var("CI_COMMIT_TAG")
        && let Some(v) = normalize_tag_version(&ci_tag)
    {
        return v;
    }

    if std::env::var("GITHUB_REF_TYPE").as_deref() == Ok("tag")
        && let Ok(gh_tag) = std::env::var("GITHUB_REF_NAME")
        && let Some(v) = normalize_tag_version(&gh_tag)
    {
        return v;
    }

    if Path::new(".git").exists()
        && let Ok(output) = Command::new("git")
            .args(["describe", "--tags", "--exact-match", "HEAD"])
            .output()
        && output.status.success()
        && let Ok(tag) = String::from_utf8(output.stdout)
        && let Some(v) = normalize_tag_version(&tag)
    {
        return v;
    }

    std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string())
}

fn main() {
    println!("cargo:rerun-if-env-changed=INTERNXT_DRIVE_HEADLESS_VERSION");
    println!("cargo:rerun-if-env-changed=CI_COMMIT_TAG");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_TYPE");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_NAME");
    for path in [".git/HEAD", ".git/packed-refs", ".git/refs/tags"] {
        if Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    let version = resolve_version();
    println!("cargo:rustc-env=INTERNXT_DRIVE_HEADLESS_VERSION={version}");
}
