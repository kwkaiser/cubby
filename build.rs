use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn main() {
    println!("cargo:rerun-if-env-changed=CUBBY_GIT_HASH");
    let hash = std::env::var("CUBBY_GIT_HASH")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            let rev = git(&["rev-parse", "--short", "HEAD"])?;
            let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
                .is_some_and(|s| !s.is_empty());
            Some(if dirty { format!("{rev}-dirty") } else { rev })
        })
        .unwrap_or_else(|| "dev".into());
    println!("cargo:rustc-env=CUBBY_GIT_HASH={hash}");
    for flag in ["HEAD", "index"] {
        if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", flag]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}
