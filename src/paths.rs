use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> Option<PathBuf> {
    env_path("HOME")
}

pub fn config_home() -> Option<PathBuf> {
    env_path("XDG_CONFIG_HOME").or_else(|| Some(home()?.join(".config")))
}

pub fn config_dir() -> Option<PathBuf> {
    Some(config_home()?.join("cubby"))
}

pub fn state_dir() -> Option<PathBuf> {
    let base = env_path("XDG_STATE_HOME").or_else(|| Some(home()?.join(".local").join("state")))?;
    Some(base.join("cubby"))
}

pub fn write_private(path: &Path, body: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&tmp)?.write_all(body.as_bytes())?;
    std::fs::rename(&tmp, path)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn write_private_replaces_the_file_and_a_stale_temp_file() {
        let dir = crate::testing::temp_dir("paths");
        let path = dir.join("nested").join("state.toml");
        write_private(&path, "one").unwrap();
        std::fs::write(path.with_extension("toml.tmp"), "stale and longer").unwrap();
        write_private(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!path.with_extension("toml.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
