use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::app::App;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskWorktree {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskContext {
    pub dir: String,
    pub topic: String,
    pub base: String,
    pub branch: String,
    pub worktrees: Vec<TaskWorktree>,
}

impl TaskContext {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "dir": self.dir,
            "topic": self.topic,
            "base": self.base,
            "branch": self.branch,
            "worktrees": self.worktrees.iter().map(|w| serde_json::json!({
                "name": w.name,
                "path": w.path,
            })).collect::<Vec<_>>(),
        })
    }
}

fn read_meta(task: &Path) -> (String, String, String) {
    let text = fs::read_to_string(task.join(".tmt")).unwrap_or_default();
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(&format!("{key}=")))
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let topic = value("topic");
    let base = value("base");
    let branch = value("branch");
    (topic, base, branch)
}

fn context_for_task(task: &Path) -> Option<TaskContext> {
    if !task.join(".tmt").is_file() {
        return None;
    }
    let (topic, base, branch) = read_meta(task);
    let mut worktrees: Vec<TaskWorktree> = worktrees_in(task)
        .into_iter()
        .map(|path| TaskWorktree {
            name: path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()),
            path: path.to_string_lossy().into_owned(),
        })
        .collect();
    worktrees.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    Some(TaskContext { dir: task.to_string_lossy().into_owned(), topic, base, branch, worktrees })
}

pub fn task_for_dir(dir: &str) -> Option<TaskContext> {
    let path = Path::new(dir);
    if !path.exists() {
        return None;
    }
    let task = task_containing(path)?;
    context_for_task(&task)
}

pub fn list_tasks() -> Vec<TaskContext> {
    let Some(root) = tmt_root() else { return Vec::new() };
    let mut tasks: Vec<(SystemTime, PathBuf)> = tasks_in(&root).into_iter().map(|task| (task_activity(&task), task)).collect();
    tasks.sort_by_key(|(at, path)| (Reverse(*at), path.clone()));
    tasks.into_iter().filter_map(|(_, task)| context_for_task(&task)).collect()
}

pub fn associated_task(s: &App) -> Option<TaskContext> {
    let id = s.active.as_deref()?;
    let dir = s.tags.task(id)?;
    context_for_task(Path::new(dir))
}

pub fn active_task(s: &App) -> Option<TaskContext> {
    if let Some(task) = associated_task(s) {
        return Some(task);
    }
    let id = s.active.as_deref()?;
    let dir = s.session(id).map(|i| i.directory.to_string()).filter(|dir| !dir.is_empty())?;
    task_for_dir(&dir)
}

pub fn recent_worktree(s: &App) -> Option<String> {
    let session_dir = s
        .active
        .as_deref()
        .and_then(|id| s.session(id))
        .map(|i| i.directory.to_string())
        .filter(|dir| !dir.is_empty());
    if let Some(task) = associated_task(s) {
        let worktree = pick_worktree(Path::new(&task.dir), session_dir.as_deref().map(Path::new))?;
        return Some(worktree.to_string_lossy().into_owned());
    }
    let dir = session_dir?;
    if let Some(worktree) = worktree_for_session_dir(&dir) {
        return Some(worktree);
    }
    let root = tmt_root()?;
    let task = task_for_session(&root, Path::new(&dir))?;
    let worktree = pick_worktree(&task, Some(Path::new(&dir)))?;
    Some(worktree.to_string_lossy().into_owned())
}

fn tmt_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("TMT_ROOT").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(root));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("tasks"))
}

fn worktree_for_session_dir(dir: &str) -> Option<String> {
    let path = Path::new(dir);
    if !path.exists() {
        return None;
    }
    let task = task_containing(path)?;
    let worktree = pick_worktree(&task, Some(path))?;
    Some(worktree.to_string_lossy().into_owned())
}

pub(crate) fn task_containing(path: &Path) -> Option<PathBuf> {
    let mut cur = if path.is_dir() { path.to_path_buf() } else { path.parent()?.to_path_buf() };
    loop {
        if cur.join(".tmt").is_file() {
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

fn is_git_worktree(dir: &Path) -> bool {
    dir.join(".git").exists()
}

pub(crate) fn worktrees_in(task: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if is_git_worktree(task) {
        out.push(task.to_path_buf());
    }
    let Ok(entries) = fs::read_dir(task) else { return out };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() || !kind.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if is_git_worktree(&path) {
            out.push(path);
        }
    }
    out
}

fn pick_worktree(task: &Path, session_dir: Option<&Path>) -> Option<PathBuf> {
    let worktrees = worktrees_in(task);
    if worktrees.is_empty() {
        return Some(task.to_path_buf());
    }
    if let Some(dir) = session_dir
        && let Some(found) = worktrees
            .iter()
            .filter(|wt| dir == wt.as_path() || dir.starts_with(wt))
            .max_by_key(|wt| wt.components().count())
    {
        return Some(found.clone());
    }
    worktrees
        .into_iter()
        .max_by_key(|wt| (worktree_activity(wt), Reverse(wt.clone())))
}

fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

fn max_time(a: Option<SystemTime>, b: Option<SystemTime>) -> Option<SystemTime> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

fn git_activity(wt: &Path) -> Option<SystemTime> {
    let dotgit = wt.join(".git");
    let meta = fs::metadata(&dotgit).ok()?;
    let mut best = meta.modified().ok();
    if meta.is_file()
        && let Ok(text) = fs::read_to_string(&dotgit)
        && let Some(rest) = text.trim().strip_prefix("gitdir:")
    {
        let raw = PathBuf::from(rest.trim());
        let gitdir = if raw.is_absolute() { raw } else { wt.join(raw) };
        for candidate in [gitdir.join("index"), gitdir.join("HEAD"), gitdir.join("logs").join("HEAD")] {
            best = max_time(best, mtime(&candidate));
        }
    }
    best
}

fn worktree_activity(wt: &Path) -> SystemTime {
    max_time(mtime(wt), git_activity(wt)).unwrap_or(UNIX_EPOCH)
}

fn parse_utc(text: &str) -> Option<SystemTime> {
    let text = text.trim();
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let mut d = date.split('-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let mut t = time.split(':');
    let hh: i64 = t.next()?.parse().ok()?;
    let mm: i64 = t.next()?.parse().ok()?;
    let ss: i64 = t.next()?.parse().ok()?;
    let y0 = y - i64::from(m <= 2);
    let era = if y0 >= 0 { y0 } else { y0 - 399 } / 400;
    let yoe = y0 - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days.checked_mul(86400)?.checked_add(hh * 3600 + mm * 60 + ss)?;
    if secs < 0 {
        return None;
    }
    UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64))
}

fn status_updated(path: &Path) -> Option<SystemTime> {
    let text = fs::read_to_string(path).ok()?;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("updated=") {
            return parse_utc(value);
        }
    }
    None
}

fn task_activity(task: &Path) -> SystemTime {
    let mut best = max_time(mtime(task), mtime(&task.join(".tmt")));
    best = max_time(best, mtime(&task.join(".tmt-status")));
    best = max_time(best, status_updated(&task.join(".tmt-status")));
    for wt in worktrees_in(task) {
        best = max_time(best, Some(worktree_activity(&wt)));
    }
    best.unwrap_or(UNIX_EPOCH)
}

fn tasks_in(root: &Path) -> Vec<PathBuf> {
    let mut tasks = Vec::new();
    let Ok(bases) = fs::read_dir(root) else { return tasks };
    for base in bases.flatten() {
        let name = base.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(kind) = base.file_type() else { continue };
        if !kind.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(base.path()) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if !kind.is_dir() {
                continue;
            }
            let path = entry.path();
            if path.join(".tmt").is_file() {
                tasks.push(path);
            }
        }
    }
    tasks
}

fn task_base(task: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(task.join(".tmt")).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("base=").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
}

fn normalize(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut cur = path;
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for part in missing.iter().rev() {
                out.push(part);
            }
            return out;
        }
        let Some(name) = cur.file_name() else { return path.to_path_buf() };
        missing.push(name.to_os_string());
        let Some(parent) = cur.parent() else { return path.to_path_buf() };
        cur = parent;
    }
}

fn task_for_session(root: &Path, session_dir: &Path) -> Option<PathBuf> {
    let dir = normalize(session_dir);
    let mut tasks: Vec<(SystemTime, PathBuf)> = tasks_in(root)
        .into_iter()
        .filter(|task| {
            task_base(task).is_some_and(|base| {
                let base = normalize(&base);
                dir == base || dir.starts_with(&base)
            })
        })
        .map(|task| (task_activity(&task), task))
        .collect();
    tasks.sort_by_key(|(at, path)| (Reverse(*at), path.clone()));
    tasks.into_iter().next().map(|(_, task)| task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(1);

    fn temp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cubby-tmt-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn task(root: &Path, base: &str, topic: &str, updated: &str) -> PathBuf {
        let dir = root.join(base).join(topic);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".tmt"), format!("topic={topic}\nbase=/tmp/{base}\n")).unwrap();
        fs::write(dir.join(".tmt-status"), format!("state=running\nupdated={updated}\nmessage=\n")).unwrap();
        dir
    }

    fn worktree(task: &Path, repo: &str) -> PathBuf {
        let wt = task.join(repo);
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), "gitdir: /tmp/missing\n").unwrap();
        wt
    }

    #[test]
    fn session_dir_maps_to_containing_worktree() {
        let root = temp_root();
        let task = task(&root, "personal", "personal-one", "2026-12-28T00:00:00Z");
        let repo = worktree(&task, "repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        assert_eq!(worktree_for_session_dir(&task.to_string_lossy()).as_deref(), Some(repo.to_string_lossy().as_ref()));
        assert_eq!(worktree_for_session_dir(&repo.join("src").to_string_lossy()).as_deref(), Some(repo.to_string_lossy().as_ref()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn newest_task_for_session_base_is_selected() {
        let root = temp_root();
        let base_a = root.join("base-a");
        let base_b = root.join("base-b");
        fs::create_dir_all(&base_a).unwrap();
        fs::create_dir_all(&base_b).unwrap();
        let task_in = |name: &str, base: &Path, topic: &str, updated: &str| {
            let dir = root.join(name).join(topic);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(".tmt"), format!("topic={topic}\nbase={}\n", base.display())).unwrap();
            fs::write(dir.join(".tmt-status"), format!("state=running\nupdated={updated}\nmessage=\n")).unwrap();
            dir
        };
        let old = task_in("a", &base_b, "base-b-old", "2026-12-27T00:00:00Z");
        worktree(&old, "repo");
        let new = task_in("a", &base_b, "base-b-new", "2026-12-28T00:00:00Z");
        worktree(&new, "repo");
        let mine = task_in("a", &base_a, "base-a-mine", "2026-12-26T00:00:00Z");
        let mine_wt = worktree(&mine, "repo");
        assert_eq!(
            task_for_session(&root, &base_a).as_deref(),
            Some(mine.as_path())
        );
        assert_eq!(
            task_for_session(&root, &base_a.join("repo").join("src")).as_deref(),
            Some(mine.as_path())
        );
        assert_eq!(task_for_session(&root, &temp_root()).as_deref(), None);
        assert_eq!(
            pick_worktree(&task_for_session(&root, &base_a).unwrap(), Some(&base_a)).as_deref(),
            Some(mine_wt.as_path())
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn task_context_lists_sorted_worktrees() {
        let root = temp_root();
        let task_dir = task(&root, "personal", "personal-review", "2026-12-28T00:00:00Z");
        fs::write(task_dir.join(".tmt"), "topic=personal-review\nbase=/tmp/personal\nbranch=u/kwkaiser/review-1\n").unwrap();
        let z = worktree(&task_dir, "zeta");
        let a = worktree(&task_dir, "alpha");
        fs::create_dir_all(task_dir.join("linked")).unwrap();
        fs::create_dir_all(z.join("nested")).unwrap();
        let ctx = task_for_dir(&z.join("nested").to_string_lossy()).unwrap();
        assert_eq!(ctx.topic, "personal-review");
        assert_eq!(ctx.branch, "u/kwkaiser/review-1");
        let names: Vec<&str> = ctx.worktrees.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "zeta"]);
        assert_eq!(ctx.worktrees[0].path, a.to_string_lossy());
        assert_eq!(ctx.worktrees[1].path, z.to_string_lossy());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn associated_task_overrides_base_match() {
        let root = temp_root();
        let base = root.join("base");
        fs::create_dir_all(&base).unwrap();
        let old = root.join("a").join("old");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join(".tmt"), format!("topic=old\nbase={}\nbranch=u/me/old-1\n", base.display())).unwrap();
        fs::write(old.join(".tmt-status"), "state=running\nupdated=2026-12-27T00:00:00Z\nmessage=\n").unwrap();
        let old_wt = worktree(&old, "old-repo");
        let new = root.join("a").join("new");
        fs::create_dir_all(&new).unwrap();
        fs::write(new.join(".tmt"), format!("topic=new\nbase={}\nbranch=u/me/new-1\n", base.display())).unwrap();
        fs::write(new.join(".tmt-status"), "state=running\nupdated=2026-12-28T00:00:00Z\nmessage=\n").unwrap();
        let new_wt = worktree(&new, "new-repo");
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.tags.set_task("ses_a", Some(old.to_string_lossy().into_owned()));
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_a",
            "title": "A",
            "location": { "directory": base },
            "time": { "created": 1, "updated": 100 },
        })));
        s.active = Some("ses_a".into());
        assert_eq!(associated_task(&s).map(|t| t.topic), Some("old".to_owned()));
        assert_eq!(active_task(&s).map(|t| t.topic), Some("old".to_owned()));
        assert_eq!(recent_worktree(&s).as_deref(), Some(old_wt.to_string_lossy().as_ref()));
        assert!(new_wt.exists());
        s.tags.set_task("ses_a", None);
        assert_eq!(associated_task(&s), None);
        assert_eq!(active_task(&s), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn task_containing_session_directory_is_active_without_association() {
        let root = temp_root();
        let base = root.join("base");
        fs::create_dir_all(&base).unwrap();
        let task_dir = root.join("a").join("inside");
        fs::create_dir_all(&task_dir).unwrap();
        fs::write(task_dir.join(".tmt"), format!("topic=inside\nbase={}\nbranch=u/me/inside-1\n", base.display())).unwrap();
        let wt = worktree(&task_dir, "repo");
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_a",
            "title": "A",
            "location": { "directory": wt },
            "time": { "created": 1, "updated": 100 },
        })));
        s.active = Some("ses_a".into());
        assert_eq!(active_task(&s).map(|t| t.topic), Some("inside".to_owned()));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn status_timestamp_is_parsed() {
        assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(UNIX_EPOCH));
        assert_eq!(parse_utc("2026-12-28T15:57:55Z"), UNIX_EPOCH.checked_add(Duration::from_secs(1_798_473_475)));
    }
}
