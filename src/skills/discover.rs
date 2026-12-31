use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MANIFEST: &str = "SKILL.md";
const LOCAL_ROOTS: [&str; 4] = [".claude/skills", ".agents/skills", ".agent/skills", ".opencode/skills"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub file: PathBuf,
    pub local: bool,
    target: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

pub fn discover(config: Option<&Path>, profile: Option<&str>, focus: &str, home: Option<&Path>) -> BTreeMap<String, Source> {
    let mut found = BTreeMap::new();
    if let Some(config) = config {
        collect(&config.join("skills"), false, &mut found);
        if let Some(profile) = profile {
            collect(&config.join("profiles").join(profile).join("skills"), false, &mut found);
        }
    }
    let mut chain: Vec<&Path> = Path::new(focus).ancestors().filter(|dir| dir.is_absolute() && Some(*dir) != home).collect();
    chain.reverse();
    for dir in chain {
        for root in LOCAL_ROOTS {
            collect(&dir.join(root), true, &mut found);
        }
    }
    found
}

fn collect(root: &Path, local: bool, found: &mut BTreeMap<String, Source>) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let Ok(id) = entry.file_name().into_string() else { continue };
        let file = entry.path().join(MANIFEST);
        let Ok(meta) = fs::metadata(&file) else { continue };
        if id.starts_with('.') || !meta.is_file() {
            continue;
        }
        let target = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
        found.insert(id, Source { file, local, target, modified: meta.modified().ok(), len: meta.len() });
    }
}
