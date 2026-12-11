use std::process::Command;

fn main() {
    let sha = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=TMD_GIT_SHA={sha}");

    // Monorepo: .git lives above this crate; ask git for the real HEAD path.
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .output()
    {
        if out.status.success() {
            if let Ok(dir) = String::from_utf8(out.stdout) {
                let dir = dir.trim();
                if !dir.is_empty() {
                    println!("cargo:rerun-if-changed={dir}/HEAD");
                    println!("cargo:rerun-if-changed={dir}/refs/heads/main");
                }
            }
        }
    }
}
