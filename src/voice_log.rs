use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::app::App;

const FILE: &str = "voice_log.jsonl";
const LIMIT: u64 = 2 * 1024 * 1024;

fn paths() -> Option<[PathBuf; 2]> {
    let dir = crate::paths::state_dir()?;
    Some([dir.join(FILE), dir.join(format!("{FILE}.1"))])
}

fn append(path: &Path, old: &Path, line: &Value) -> io::Result<()> {
    if let Some(dir) = path.parent() { std::fs::create_dir_all(dir)?; }
    if std::fs::metadata(path).is_ok_and(|file| file.len() >= LIMIT) { std::fs::rename(path, old)?; }
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(format!("{line}\n").as_bytes())
}

fn strip(path: &Path, session: &str) -> io::Result<()> {
    let body = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        body => body?,
    };
    if !body.contains(session) { return Ok(()); }
    let kept: String = body.split_inclusive('\n').filter(|line| !line.contains(session)).collect();
    crate::paths::write_private(path, &kept)
}

pub fn write(s: &App, session: Option<&str>, kind: &str, detail: Value) {
    if s.headless { return; }
    let Some([path, old]) = paths() else { return };
    let line = json!({"at": s.now_ms(), "session": session, "kind": kind, "detail": detail});
    if let Err(e) = append(&path, &old, &line) { eprintln!("cubby: voice log: {e}"); }
}

pub fn forget(s: &App, session: &str) {
    if s.headless { return; }
    for path in paths().into_iter().flatten() {
        if let Err(e) = strip(&path, session) { eprintln!("cubby: voice log: {e}"); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_rotates_and_forgets_deleted_sessions() {
        let dir = crate::testing::temp_dir("voice-log");
        let (path, old) = (dir.join(FILE), dir.join("old"));
        append(&path, &old, &json!({"session": "ses_a"})).unwrap();
        append(&path, &old, &json!({"session": "ses_b"})).unwrap();
        strip(&path, "ses_a").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"session\":\"ses_b\"}\n");
        std::fs::write(&path, vec![b'x'; LIMIT as usize]).unwrap();
        append(&path, &old, &json!({"session": "ses_c"})).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"session\":\"ses_c\"}\n");
        assert_eq!(std::fs::metadata(&old).unwrap().len(), LIMIT);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
