use std::collections::BTreeMap;
use std::rc::Rc;

use opencode_kit::model::{Message, Part, ToolStatus, Transcript};
use opencode_ui::style::CODE;
use opencode_ui::widgets::{BODY, LABEL};
use rune::{Cursor, El, GrowthSpec, Spring, Tx, col, el, icon, row, text};
use rune::Icon;
use rune_theme_opencode::icons as ic;
use serde_json::Value;
use session_view::TimelineHost;
use session_view::palette::Pal;
use session_view::timeline::MessageFooterInfo;

use crate::app::{App, Panel};

const CLOSE_SETTLE: f64 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Thought,
    Command,
    Read,
    Edit,
    Search,
    Web,
    Agent,
    Todo,
    Note,
    Tool,
}

pub struct Step {
    pub key: String,
    pub kind: Kind,
    pub verb: String,
    pub object: Option<String>,
    pub ms: Option<i64>,
    pub at: Option<i64>,
    pub status: ToolStatus,
    msg: usize,
    part: usize,
    has_more: bool,
}

impl Step {
    fn detail(&self, t: &Transcript) -> Option<String> {
        let Message::Assistant(a) = t.messages.get(self.msg)? else { return None };
        match a.parts.get(self.part)? {
            Part::Reasoning { text, .. } => Some(text.as_cow().into_owned()),
            Part::Text { text } => Some(text.as_cow().into_owned()),
            Part::Tool(tool) => {
                let input = tool.payload.input();
                match self.kind {
                    Kind::Command => self.object.clone(),
                    Kind::Tool | Kind::Agent => serde_json::to_string_pretty(&input).ok().filter(|s| s != "null"),
                    _ => None,
                }
            }
        }
    }

    fn output(&self, t: &Transcript) -> Option<String> {
        let Message::Assistant(a) = t.messages.get(self.msg)? else { return None };
        let Part::Tool(tool) = a.parts.get(self.part)? else { return None };
        tool.payload.output_prefix(&tool.status, 6000).map(|o| o.into_owned()).filter(|o| !o.trim().is_empty())
    }
}

pub struct Run {
    pub steps: Vec<Step>,
    pub started: Option<i64>,
    pub ended: Option<i64>,
    pub live: bool,
}

pub struct StepsCache {
    session: String,
    message: Option<String>,
    rev: u64,
    structural: u64,
    live: bool,
    dir: String,
    run: Rc<Run>,
}

fn str_field(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).map(str::to_owned)
}

fn short_path(path: &str, dir: &str) -> String {
    path.strip_prefix(dir).map(|p| p.trim_start_matches('/')).filter(|p| !p.is_empty()).unwrap_or(path).to_owned()
}

fn classify(name: &str, input: &Value, dir: &str) -> (Kind, String, Option<String>) {
    let path = || str_field(input, &["filePath", "path", "file"]).map(|p| short_path(&p, dir));
    match name {
        "bash" | "shell" => (Kind::Command, "Ran".into(), str_field(input, &["command"])),
        "read" => (Kind::Read, "Read".into(), path()),
        "edit" | "multiedit" | "patch" | "apply_patch" => (Kind::Edit, "Edited".into(), path()),
        "write" => (Kind::Edit, "Wrote".into(), path()),
        "grep" => (Kind::Search, "Searched for".into(), str_field(input, &["pattern", "query"])),
        "glob" | "list" | "ls" => (Kind::Search, "Listed".into(), str_field(input, &["pattern", "path"])),
        "webfetch" | "websearch" | "fetch" => (Kind::Web, "Fetched".into(), str_field(input, &["url", "query"])),
        "task" => (Kind::Agent, "Delegated".into(), str_field(input, &["description", "prompt"])),
        "todowrite" | "todoread" => (Kind::Todo, "Updated todos".into(), None),
        other => (Kind::Tool, other.to_owned(), None),
    }
}

fn kind_icon(kind: Kind) -> &'static Icon {
    match kind {
        Kind::Thought => &ic::BRAIN,
        Kind::Command => &ic::CONSOLE,
        Kind::Read => &ic::FILE_DOCUMENT,
        Kind::Edit => &ic::EDIT,
        Kind::Search => &ic::MAGNIFYING_GLASS,
        Kind::Web => &ic::GLOBE,
        Kind::Agent => &ic::TASK,
        Kind::Todo => &ic::CHECKLIST,
        Kind::Note => &ic::SPEECH_BUBBLE,
        Kind::Tool => &ic::CUBE,
    }
}

pub fn turn_range(t: &Transcript, first: Option<&str>) -> Option<std::ops::Range<usize>> {
    let start = match first {
        Some(id) => t.messages.iter().position(|m| m.id() == id)?,
        None => {
            let last_user = t.messages.iter().rposition(|m| matches!(m, Message::User { .. } | Message::Note { .. }))?;
            last_user + 1
        }
    };
    let end = t.messages[start..]
        .iter()
        .position(|m| matches!(m, Message::User { .. } | Message::Note { .. }))
        .map_or(t.messages.len(), |n| start + n);
    (start < end).then_some(start..end)
}

pub fn collect(t: &Transcript, range: std::ops::Range<usize>, dir: &str, busy: bool) -> Run {
    let mut steps = Vec::new();
    let mut started = None;
    let mut ended: Option<i64> = None;
    let msgs = &t.messages[range.clone()];
    let last_text = msgs.iter().enumerate().rev().find_map(|(mi, m)| match m {
        Message::Assistant(a) => a.parts.iter().rposition(|p| matches!(p, Part::Text { .. })).map(|pi| (mi, pi)),
        _ => None,
    });
    for (mi, m) in msgs.iter().enumerate() {
        let Message::Assistant(a) = m else { continue };
        if a.created > 0 {
            started.get_or_insert(a.created);
            ended = Some(ended.map_or(a.created, |e| e.max(a.created)));
        }
        if let Some(c) = a.completed.get() {
            ended = Some(ended.map_or(c, |e| e.max(c)));
        }
        for (pi, part) in a.parts.iter().enumerate() {
            let key = format!("{}:{pi}", a.id);
            let msg = range.start + mi;
            match part {
                Part::Reasoning { text, started: s, completed } => {
                    if text.is_blank() {
                        continue;
                    }
                    let heading = text.heading().map(|h| h.into_owned());
                    let took = completed.get().map(|c| c - s);
                    steps.push(Step {
                        key,
                        kind: Kind::Thought,
                        verb: if completed.get().is_none() { "Thinking".into() } else { "Thought".into() },
                        object: heading,
                        ms: took,
                        at: Some(*s),
                        status: if completed.get().is_none() { ToolStatus::Running } else { ToolStatus::Completed },
                        msg,
                        part: pi,
                        has_more: true,
                    });
                }
                Part::Tool(tool) => {
                    let input = tool.payload.input();
                    let (kind, verb, object) = classify(&tool.name, &input, dir);
                    let has_detail = match kind {
                        Kind::Command => object.is_some(),
                        Kind::Tool | Kind::Agent => !input.is_null(),
                        _ => false,
                    };
                    let has_output = tool.payload.output_prefix(&tool.status, 64).is_some_and(|o| !o.trim().is_empty());
                    steps.push(Step {
                        key,
                        kind,
                        verb,
                        object,
                        ms: None,
                        at: tool.payload.summary().ran(),
                        status: tool.status.clone(),
                        msg,
                        part: pi,
                        has_more: has_detail || has_output,
                    });
                }
                Part::Text { text } => {
                    if Some((mi, pi)) == last_text || text.is_empty() {
                        continue;
                    }
                    let body = text.as_cow();
                    let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_owned();
                    steps.push(Step {
                        key,
                        kind: Kind::Note,
                        verb: "Note".into(),
                        object: Some(first),
                        ms: None,
                        at: None,
                        status: ToolStatus::Completed,
                        msg,
                        part: pi,
                        has_more: true,
                    });
                }
            }
        }
    }
    let live = busy && range.end == t.messages.len();
    let mut next = if live { None } else { ended };
    for st in steps.iter_mut().rev() {
        if let Some(at) = st.at {
            if st.ms.is_none() && !matches!(st.status, ToolStatus::Running | ToolStatus::Pending) {
                st.ms = next.map(|n| n - at).filter(|d| *d > 0);
            }
            next = Some(at);
        }
    }
    Run { steps, started, ended, live }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

fn bucket(kind: Kind, verb: &str) -> Option<(u8, String)> {
    match kind {
        Kind::Command => Some((0, String::new())),
        Kind::Read => Some((1, String::new())),
        Kind::Edit => Some((2, String::new())),
        Kind::Search => Some((3, String::new())),
        Kind::Web => Some((4, String::new())),
        Kind::Agent => Some((5, String::new())),
        Kind::Tool => Some((6, verb.to_owned())),
        Kind::Thought | Kind::Note | Kind::Todo => None,
    }
}

fn summary_kind(name: &str) -> Option<(u8, String)> {
    match name {
        "bash" | "shell" => Some((0, String::new())),
        "read" => Some((1, String::new())),
        "edit" | "multiedit" | "patch" | "apply_patch" | "write" => Some((2, String::new())),
        "grep" | "glob" | "list" | "ls" => Some((3, String::new())),
        "webfetch" | "websearch" | "fetch" => Some((4, String::new())),
        "task" => Some((5, String::new())),
        "todowrite" | "todoread" => None,
        other => Some((6, other.to_owned())),
    }
}

fn format_summary(counts: BTreeMap<(u8, String), usize>, thoughts: usize) -> String {
    let parts: Vec<String> = counts
        .into_iter()
        .enumerate()
        .map(|(i, ((k, name), n))| {
            let s = match k {
                0 => format!("ran {}", plural(n, "command", "commands")),
                1 => format!("read {}", plural(n, "file", "files")),
                2 => format!("edited {}", plural(n, "file", "files")),
                3 => format!("searched {}", if n == 1 { "once".into() } else { format!("{n} times") }),
                4 => format!("fetched {}", plural(n, "page", "pages")),
                5 => format!("started {}", plural(n, "subagent", "subagents")),
                _ => format!("used {name}{}", if n == 1 { String::new() } else { format!(" {n} times") }),
            };
            if i == 0 { capitalize(&s) } else { s }
        })
        .collect();
    if parts.is_empty() {
        return if thoughts > 0 { "Thought it through".into() } else { "Answered".into() };
    }
    parts.join(", ")
}

pub fn summary(run: &Run) -> String {
    let mut counts: BTreeMap<(u8, String), usize> = BTreeMap::new();
    let mut thoughts = 0;
    for s in &run.steps {
        if s.kind == Kind::Thought {
            thoughts += 1;
        }
        if let Some(k) = bucket(s.kind, &s.verb) {
            *counts.entry(k).or_default() += 1;
        }
    }
    format_summary(counts, thoughts)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn elapsed(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 10_000 {
        format!("{:.1}s", (ms / 100) as f64 / 10.0)
    } else if ms < 60_000 {
        format!("{}s", ms / 1000)
    } else {
        format!("{}m {:02}s", ms / 60_000, (ms / 1000) % 60)
    }
}

fn failed(s: &Step) -> bool {
    matches!(s.status, ToolStatus::Error)
}

fn figures_for(steps: usize, started: Option<i64>, ended: Option<i64>, live: bool, fails: usize, now: i64) -> Vec<String> {
    let mut out = vec![plural(steps, "step", "steps")];
    let end = if live { Some(now) } else { ended };
    if let (Some(a), Some(b)) = (started, end)
        && b > a
    {
        out.push(elapsed(b - a));
    }
    if fails > 0 {
        out.push(format!("{fails} failed"));
    }
    out
}

fn figures(run: &Run, now: i64) -> Vec<String> {
    let fails = run.steps.iter().filter(|s| failed(s)).count();
    figures_for(run.steps.len(), run.started, run.ended, run.live, fails, now)
}

struct Summary {
    steps: usize,
    started: Option<i64>,
    ended: Option<i64>,
    live: bool,
    fails: usize,
    text: String,
}

impl Summary {
    fn figures(&self, now: i64) -> Vec<String> {
        figures_for(self.steps, self.started, self.ended, self.live, self.fails, now)
    }
}

fn summarize(t: &Transcript, range: std::ops::Range<usize>, busy: bool) -> Summary {
    let mut counts: BTreeMap<(u8, String), usize> = BTreeMap::new();
    let mut steps = 0;
    let mut fails = 0;
    let mut thoughts = 0;
    let mut started = None;
    let mut ended: Option<i64> = None;
    let msgs = &t.messages[range.clone()];
    let last_text = msgs.iter().enumerate().rev().find_map(|(mi, m)| match m {
        Message::Assistant(a) => a.parts.iter().rposition(|p| matches!(p, Part::Text { .. })).map(|pi| (mi, pi)),
        _ => None,
    });
    for (mi, m) in msgs.iter().enumerate() {
        let Message::Assistant(a) = m else { continue };
        if a.created > 0 {
            started.get_or_insert(a.created);
            ended = Some(ended.map_or(a.created, |e| e.max(a.created)));
        }
        if let Some(c) = a.completed.get() {
            ended = Some(ended.map_or(c, |e| e.max(c)));
        }
        for (pi, part) in a.parts.iter().enumerate() {
            match part {
                Part::Reasoning { text, .. } => {
                    if text.is_blank() {
                        continue;
                    }
                    steps += 1;
                    thoughts += 1;
                }
                Part::Tool(tool) => {
                    steps += 1;
                    if matches!(tool.status, ToolStatus::Error) {
                        fails += 1;
                    }
                    if let Some(k) = summary_kind(&tool.name) {
                        *counts.entry(k).or_default() += 1;
                    }
                }
                Part::Text { text } => {
                    if Some((mi, pi)) == last_text || text.is_empty() {
                        continue;
                    }
                    steps += 1;
                }
            }
        }
    }
    let live = busy && range.end == t.messages.len();
    let text = format_summary(counts, thoughts);
    Summary { steps, started, ended, live, fails, text }
}

pub fn footer(s: &App, p: &Pal, info: &MessageFooterInfo<'_>) -> Vec<El> {
    let Some(t) = s.transcript(info.session_id) else { return Vec::new() };
    let Some(range) = turn_range(t, Some(info.message_id)) else { return Vec::new() };
    let run = summarize(t, range, false);
    if run.steps == 0 {
        return Vec::new();
    }
    let selected = s.panel == Some(Panel::Steps) && s.steps.as_ref().is_some_and(|(sid, mid)| sid == info.session_id && mid.as_deref() == Some(info.message_id));
    let figures = run.figures(s.now_ms());
    let target = (info.session_id.to_owned(), info.message_id.to_owned());
    let mut line = row()
        .key(format!("run-line-{}", info.message_id))
        .role("button")
        .label("Show steps")
        .checked(selected)
        .h(26.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(if selected { p.row_active } else { p.bg_base })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| open(s, target.0.clone(), Some(target.1.clone()), tx))
        .max_w(720.0)
        .min_w(0.0)
        .shrink()
        .child(icon(&ic::CHECKLIST, 14.0).color(p.icon_muted))
        .child(text(run.text).font(LABEL).color(p.muted).max_lines(1).shrink().min_w(0.0));
    for f in figures {
        let warn = f.ends_with("failed");
        line = line.child(text("·").font(LABEL).color(p.faint)).child(text(f).font(LABEL).color(if warn { p.danger } else { p.faint }));
    }
    line = line.child(icon(&ic::CHEVRON_RIGHT, 12.0).color(p.icon_faint));
    vec![row().key(format!("run-foot-{}", info.message_id)).w_full().pt(2.0).child(line)]
}

pub fn open(s: &mut App, session: String, message: Option<String>, tx: &mut Tx) {
    let target = Some((session, message));
    if s.panel == Some(Panel::Steps) && s.steps == target {
        s.close_panel(tx);
    } else {
        s.leave_plugin_field();
        if s.steps != target {
            s.steps_open.clear();
            s.steps_closing.clear();
        }
        s.steps = target;
        s.panel = Some(Panel::Steps);
        s.panel_fullscreen = false;
    }
    s.steps_stamp = s.steps_stamp.wrapping_add(1);
    tx.animated();
}

pub fn toggle_latest(s: &mut App, tx: &mut Tx) {
    let Some(sid) = s.active.clone() else {
        s.status = Some("No session to show steps for".into());
        return;
    };
    let shown = s.panel == Some(Panel::Steps) && s.steps.as_ref().is_some_and(|(id, _)| *id == sid);
    let message = if shown { s.steps.as_ref().and_then(|(_, m)| m.clone()) } else { None };
    open(s, sid, message, tx);
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    if s.steps_closing.is_empty() {
        return false;
    }
    let now = s.clock;
    let before = s.steps_closing.len();
    s.steps_closing.retain(|_, until| *until > now);
    if s.steps_closing.len() == before {
        return false;
    }
    tx.instant();
    true
}

fn load_run(s: &App) -> Result<Rc<Run>, &'static str> {
    let (sid, mid) = s.steps.as_ref().ok_or("Pick a run's summary line to see its steps.")?;
    let t = s.transcript(sid.as_str()).ok_or("Loading…")?;
    let range = turn_range(t, mid.as_deref()).ok_or("This run isn't loaded.")?;
    let dir = s.session(sid.as_str()).map(|i| i.directory.to_string()).unwrap_or_else(|| s.directory.clone());
    let live = s.busy.contains(sid.as_str());
    let rev = s.transcript_rev(sid.as_str());
    let structural = t.structural_rev();
    {
        let cache = s.steps_cache.borrow();
        if let Some(c) = cache.as_ref()
            && c.session == sid.as_str()
            && c.message.as_ref() == mid.as_ref()
            && c.rev == rev
            && c.structural == structural
            && c.live == live
            && c.dir == dir
        {
            return Ok(c.run.clone());
        }
    }
    let run = Rc::new(collect(t, range, &dir, live));
    *s.steps_cache.borrow_mut() = Some(StepsCache {
        session: sid.clone(),
        message: mid.clone(),
        rev,
        structural,
        live,
        dir,
        run: run.clone(),
    });
    Ok(run)
}

fn current_run(s: &App) -> Option<Rc<Run>> {
    let (sid, mid) = s.steps.as_ref()?;
    let rev = s.transcript_rev(sid.as_str());
    let structural = s.transcript(sid.as_str()).map_or(0, |t| t.structural_rev());
    let live = s.busy.contains(sid.as_str());
    {
        let cache = s.steps_cache.borrow();
        if let Some(c) = cache.as_ref()
            && c.session == sid.as_str()
            && c.message.as_ref() == mid.as_ref()
            && c.rev == rev
            && c.structural == structural
            && c.live == live
        {
            return Some(c.run.clone());
        }
    }
    load_run(s).ok()
}

pub fn panel(s: &App, p: &Pal, rm: bool) -> El {
    let body = col().key("steps-body").w_full().grow(1.0).min_h(0.0).px(16.0).pb(16.0);
    let run = match load_run(s) {
        Ok(run) => run,
        Err(msg) => return body.child(text(msg).font(BODY).color(p.muted)),
    };
    let Some((sid, mid)) = s.steps.clone() else { return body };
    let Some(t) = s.transcript(&sid) else {
        return body.child(text("Loading…").font(BODY).color(p.muted));
    };
    let mut head = row().key("steps-head").w_full().gap(6.0).center_y().pt(4.0).pb(12.0).child(text(summary(&run)).font(LABEL).color(p.text).max_lines(2).shrink());
    for f in figures(&run, s.now_ms()) {
        let warn = f.ends_with("failed");
        head = head.child(text("·").font(LABEL).color(p.faint)).child(text(f).font(LABEL).color(if warn { p.danger } else { p.faint }));
    }
    let n = run.steps.len();
    let version = (sid.clone(), mid, t.structural_rev());
    let pal = *p;
    let row_sid = sid.clone();
    let key = |s: &App, i: usize, emit: &mut dyn FnMut(&str)| {
        if let Some(key) = current_run(s).and_then(|r| r.steps.get(i).map(|st| format!("step-row-{}", st.key))) {
            emit(&key);
        }
    };
    let build = move |s: &App, i: usize| {
        let Some(run) = current_run(s) else { return el() };
        let Some(st) = run.steps.get(i) else { return el() };
        let Some(t) = s.transcript(&row_sid) else { return el() };
        let last = i + 1 == run.steps.len();
        let open = s.steps_open.contains(&st.key);
        let closing = s.steps_closing.contains_key(&st.key);
        let row_version = (
            (s.transcript_rev(&row_sid), open, closing, last, st.kind as u8, status_code(&st.status)),
            (st.verb.as_str(), st.object.as_deref(), st.ms, st.at, s.panel_width().to_bits(), rm),
            (pal.dark, pal.theme, pal.generation),
        );
        rune::memo(format!("step-row-{}", st.key), row_version, || step_row(s, &pal, st, t, last, rm))
    };
    body.child(head).child(
        col()
            .key("steps-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(rune::ScrollSpec { stick_bottom: run.live })
            .child(
                col()
                    .key("steps-list")
                    .w_full()
                    .growth(GrowthSpec::default())
                    .virtual_rows_key_with(n, 34.0, key, build)
                    .virtual_rows_version(version)
                    .virtual_overscan(1.0, 0.75),
            ),
    )
}

fn status_code(status: &ToolStatus) -> u8 {
    match status {
        ToolStatus::Pending => 0,
        ToolStatus::Running => 1,
        ToolStatus::Completed => 2,
        ToolStatus::Error => 3,
    }
}

fn toggle_step(s: &mut App, key: &str, tx: &mut Tx) {
    if s.steps_open.remove(key) {
        if !s.cfg.reduced_motion {
            let until = s.clock + CLOSE_SETTLE;
            s.steps_closing.insert(key.to_owned(), until);
            tx.wake_after(std::time::Duration::from_secs_f64(CLOSE_SETTLE));
        }
    } else {
        s.steps_closing.remove(key);
        s.steps_open.insert(key.to_owned());
    }
    tx.animated();
}

fn step_row(s: &App, p: &Pal, st: &Step, t: &Transcript, last: bool, rm: bool) -> El {
    let open = s.steps_open.contains(&st.key);
    let mounted = open || s.steps_closing.contains_key(&st.key);
    let running = matches!(st.status, ToolStatus::Running | ToolStatus::Pending);
    let tint = if failed(st) {
        p.danger
    } else if running {
        p.success
    } else {
        p.icon_muted
    };
    let marker = el()
        .key(format!("rail-dot-{}", st.key))
        .size(22.0, 22.0)
        .radius(11.0)
        .fill(p.bg_base)
        .border(1.0, if running || failed(st) { tint } else { p.border })
        .center()
        .child(icon(kind_icon(st.kind), 12.0).color(tint));
    let line = row()
        .key(format!("rail-line-{}", st.key))
        .w(22.0)
        .grow(1.0)
        .child(el().w(10.5))
        .child(el().w(1.0).h_full().fill(if last { p.bg_base } else { p.border }));
    let rail = col().key(format!("rail-{}", st.key)).w(22.0).pt(3.0).child(marker).child(line);
    let mut words = row().gap(6.0).center_y().min_w(0.0).shrink().child(text(st.verb.clone()).font(LABEL).color(p.text));
    if let Some(o) = &st.object {
        let style = if matches!(st.kind, Kind::Command | Kind::Search) { CODE } else { LABEL };
        words = words.child(text(o.clone()).font(style).color(p.muted).max_lines(1).shrink());
    }
    let mut meta = row().gap(6.0).center_y();
    if failed(st) {
        meta = meta.child(text("failed").font(LABEL).color(p.danger));
    }
    if running {
        meta = meta.child(text("running").font(LABEL).color(p.success));
    }
    if let Some(ms) = st.ms.filter(|ms| *ms > 0) {
        meta = meta.child(text(elapsed(ms)).font(LABEL).color(p.faint));
    }
    let has_more = st.has_more;
    let key = st.key.clone();
    let mut head = row()
        .key(format!("step-head-{}", st.key))
        .w_full()
        .h(28.0)
        .gap(8.0)
        .center_y()
        .child(words)
        .child(el().grow(1.0))
        .child(meta);
    if has_more {
        head = head
            .role("button")
            .checked(open)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut App, tx: &mut Tx| toggle_step(s, &key, tx))
            .child(icon(if open { &ic::CHEVRON_DOWN } else { &ic::CHEVRON_RIGHT }, 12.0).color(p.icon_faint));
    }
    let mut content = col().key(format!("step-{}", st.key)).grow(1.0).min_w(0.0).pb(6.0).child(head);
    if has_more {
        let spring = if rm { Spring::NONE } else { Spring::new(0.25, 0.0) };
        let mut slot = col()
            .key(format!("step-more-{}", st.key))
            .w_full()
            .min_w(0.0)
            .animated_height_auto(open, spring);
        if mounted {
            let width = (s.panel_width() - 64.0).max(160.0);
            let mut more = col().w_full().gap(6.0);
            if let Some(d) = st.detail(t) {
                more = more.child(match st.kind {
                    Kind::Command => block(p, &fenced(&d, "bash", usize::MAX), width),
                    Kind::Tool | Kind::Agent => block(p, &fenced(&d, "json", 40), width),
                    _ => col().w_full().min_w(0.0).child(session_view::style::markdown_tinted::<App>(p, &d, 1.0, false, p.muted, width)),
                });
            }
            if let Some(o) = st.output(t) {
                more = more.child(block(p, &fenced(&o, output_lang(st), 60), width));
            }
            slot = slot.child(more);
        }
        content = content.child(slot);
    }
    row().key(format!("step-row-{}", st.key)).w_full().gap(10.0).child(rail).child(content)
}

fn output_lang(st: &Step) -> &'static str {
    let ext = st.object.as_deref().and_then(|o| o.rsplit_once('.')).map(|(_, e)| e);
    match (st.kind, ext) {
        (Kind::Read | Kind::Edit, Some(e)) => match e {
            "rs" => "rust",
            "ts" | "tsx" => "typescript",
            "js" | "jsx" | "mjs" => "javascript",
            "py" => "python",
            "nix" => "nix",
            "go" => "go",
            "md" => "markdown",
            "toml" => "toml",
            "json" => "json",
            "yaml" | "yml" => "yaml",
            "sh" | "bash" | "zsh" => "bash",
            "lua" => "lua",
            "css" => "css",
            "html" => "html",
            _ => "",
        },
        (Kind::Agent, _) => "markdown",
        _ => "",
    }
}

fn fenced(body: &str, lang: &str, max: usize) -> String {
    let mut lines: Vec<&str> = body.lines().collect();
    let cut = lines.len() > max;
    lines.truncate(max);
    let mut shown = lines.join("\n");
    if cut {
        shown.push_str("\n…");
    }
    let mut fence = "```".to_owned();
    while shown.contains(&fence) {
        fence.push('`');
    }
    format!("{fence}{lang}\n{shown}\n{fence}")
}

fn block(p: &Pal, md: &str, width: f32) -> El {
    col().w_full().min_w(0.0).child(session_view::style::markdown_tinted::<App>(p, md, 1.0, false, p.muted, width))
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_kit::model::parse_messages;

    fn transcript() -> Transcript {
        let page = serde_json::json!({"data": [
            {"id": "msg_u1", "type": "user", "time": {"created": 1000}, "text": "go"},
            {"id": "msg_a1", "type": "assistant", "time": {"created": 2000, "completed": 9000}, "content": [
                {"type": "reasoning", "text": "thinking body", "time": {"created": 2000, "completed": 3000}},
                {"type": "tool", "id": "t1", "name": "bash", "time": {"ran": 4000}, "state": {"status": "completed", "input": {"command": "ls"}, "content": [{"type": "text", "text": "out"}]}},
                {"type": "tool", "id": "t2", "name": "read", "time": {"ran": 5000}, "state": {"status": "completed", "input": {"filePath": "/tmp/src/main.rs"}, "content": [{"type": "text", "text": "fn main() {}"}]}},
                {"type": "tool", "id": "t3", "name": "todowrite", "time": {"ran": 6000}, "state": {"status": "completed", "input": {}, "content": [{"type": "text", "text": "ok"}]}},
                {"type": "text", "text": "done"},
            ]},
        ]});
        Transcript::new("ses_test".into(), parse_messages(&page))
    }

    #[test]
    fn summary_matches_collected_steps() {
        let t = transcript();
        let range = turn_range(&t, None).unwrap();
        let run = collect(&t, range.clone(), "/tmp", false);
        let sum = summarize(&t, range, false);
        assert_eq!(run.steps.len(), 4);
        assert_eq!(sum.steps, run.steps.len());
        assert_eq!(sum.text, summary(&run));
        assert_eq!(sum.text, "Ran 1 command, read 1 file");
        assert_eq!(sum.figures(20_000), figures(&run, 20_000));
    }

    #[test]
    fn details_and_outputs_materialize_from_the_transcript() {
        let t = transcript();
        let range = turn_range(&t, None).unwrap();
        let run = collect(&t, range, "/tmp", false);
        assert_eq!(run.steps[0].detail(&t).as_deref(), Some("thinking body"));
        assert_eq!(run.steps[0].output(&t), None);
        assert_eq!(run.steps[1].detail(&t).as_deref(), Some("ls"));
        assert_eq!(run.steps[1].output(&t).as_deref(), Some("out"));
        assert_eq!(run.steps[2].object.as_deref(), Some("src/main.rs"));
        assert_eq!(run.steps[2].output(&t).as_deref(), Some("fn main() {}"));
        assert_eq!(run.steps[3].detail(&t), None);
        assert_eq!(run.steps[3].output(&t).as_deref(), Some("ok"));
        assert!(run.steps[3].has_more);
    }
}
