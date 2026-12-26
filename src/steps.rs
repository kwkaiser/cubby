use std::collections::BTreeMap;

use opencode_kit::model::{Message, Part, ToolStatus, Transcript};
use opencode_ui::style::CODE;
use opencode_ui::widgets::{BODY, LABEL};
use rune::{Cursor, El, Tx, col, el, icon, row, text};
use rune::Icon;
use rune_theme_opencode::icons as ic;
use serde_json::Value;
use session_view::TimelineHost;
use session_view::palette::Pal;
use session_view::timeline::MessageFooterInfo;

use crate::app::{App, Panel};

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
    pub detail: Option<String>,
    pub output: Option<String>,
}

pub struct Run {
    pub steps: Vec<Step>,
    pub started: Option<i64>,
    pub ended: Option<i64>,
    pub live: bool,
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
            match part {
                Part::Reasoning { text, started: s, completed } => {
                    if text.is_blank() {
                        continue;
                    }
                    let body = text.as_cow().into_owned();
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
                        detail: Some(body),
                        output: None,
                    });
                }
                Part::Tool(tool) => {
                    let input = tool.payload.input();
                    let (kind, verb, object) = classify(&tool.name, &input, dir);
                    let detail = match kind {
                        Kind::Command => str_field(&input, &["command"]),
                        Kind::Tool | Kind::Agent => serde_json::to_string_pretty(&input).ok().filter(|s| s != "null"),
                        _ => None,
                    };
                    steps.push(Step {
                        key,
                        kind,
                        verb,
                        object,
                        ms: None,
                        at: tool.payload.summary().ran(),
                        status: tool.status.clone(),
                        detail,
                        output: tool.payload.output_prefix(&tool.status, 6000).map(|o| o.into_owned()).filter(|o| !o.trim().is_empty()),
                    });
                }
                Part::Text { text } => {
                    if Some((mi, pi)) == last_text || text.is_empty() {
                        continue;
                    }
                    let body = text.as_cow().into_owned();
                    let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_owned();
                    steps.push(Step {
                        key,
                        kind: Kind::Note,
                        verb: "Note".into(),
                        object: Some(first),
                        ms: None,
                        at: None,
                        status: ToolStatus::Completed,
                        detail: Some(body),
                        output: None,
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

pub fn summary(run: &Run) -> String {
    let mut counts: BTreeMap<(u8, String), usize> = BTreeMap::new();
    for s in &run.steps {
        let k = match s.kind {
            Kind::Command => (0, String::new()),
            Kind::Read => (1, String::new()),
            Kind::Edit => (2, String::new()),
            Kind::Search => (3, String::new()),
            Kind::Web => (4, String::new()),
            Kind::Agent => (5, String::new()),
            Kind::Tool => (6, s.verb.clone()),
            Kind::Thought | Kind::Note | Kind::Todo => continue,
        };
        *counts.entry(k).or_default() += 1;
    }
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
        let thoughts = run.steps.iter().filter(|s| s.kind == Kind::Thought).count();
        return if thoughts > 0 { "Thought it through".into() } else { "Answered".into() };
    }
    parts.join(", ")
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

fn figures(run: &Run, now: i64) -> Vec<String> {
    let mut out = vec![plural(run.steps.len(), "step", "steps")];
    let end = if run.live { Some(now) } else { run.ended };
    if let (Some(a), Some(b)) = (run.started, end)
        && b > a
    {
        out.push(elapsed(b - a));
    }
    let fails = run.steps.iter().filter(|s| failed(s)).count();
    if fails > 0 {
        out.push(format!("{fails} failed"));
    }
    out
}

pub fn footer(s: &App, p: &Pal, info: &MessageFooterInfo<'_>) -> Vec<El> {
    let Some(t) = s.transcript(info.session_id) else { return Vec::new() };
    let Some(range) = turn_range(t, Some(info.message_id)) else { return Vec::new() };
    let run = collect(t, range, &s.directory, false);
    if run.steps.is_empty() {
        return Vec::new();
    }
    let selected = s.panel == Some(Panel::Steps) && s.steps.as_ref().is_some_and(|(sid, mid)| sid == info.session_id && mid.as_deref() == Some(info.message_id));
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
        .child(text(summary(&run)).font(LABEL).color(p.muted).max_lines(1).shrink().min_w(0.0));
    for f in figures(&run, s.now_ms()) {
        let warn = f.ends_with("failed");
        line = line.child(text("·").font(LABEL).color(p.faint)).child(text(f).font(LABEL).color(if warn { p.danger } else { p.faint }));
    }
    line = line.child(icon(&ic::CHEVRON_RIGHT, 12.0).color(p.icon_faint));
    vec![row().key(format!("run-foot-{}", info.message_id)).w_full().pt(2.0).child(line)]
}

pub fn open(s: &mut App, session: String, message: Option<String>, tx: &mut Tx) {
    let target = Some((session, message));
    if s.panel == Some(Panel::Steps) && s.steps == target {
        s.panel = None;
    } else {
        if s.steps != target {
            s.steps_open.clear();
        }
        s.steps = target;
        s.panel = Some(Panel::Steps);
    }
    s.steps_stamp = s.steps_stamp.wrapping_add(1);
    tx.animated();
}

pub fn open_latest(s: &mut App, tx: &mut Tx) {
    let Some(sid) = s.active.clone() else { return };
    open(s, sid, None, tx);
}

pub fn panel(s: &App, p: &Pal) -> El {
    let body = col().key("steps-body").w_full().grow(1.0).min_h(0.0).px(16.0).pb(16.0);
    let Some((sid, mid)) = s.steps.clone() else {
        return body.child(text("Pick a run's summary line to see its steps.").font(BODY).color(p.muted));
    };
    let Some(t) = s.transcript(&sid) else {
        return body.child(text("Loading…").font(BODY).color(p.muted));
    };
    let Some(range) = turn_range(t, mid.as_deref()) else {
        return body.child(text("This run isn't loaded.").font(BODY).color(p.muted));
    };
    let dir = s.session(&sid).map(|i| i.directory.to_string()).unwrap_or_else(|| s.directory.clone());
    let run = collect(t, range, &dir, s.busy.contains(&sid));
    let mut head = row().key("steps-head").w_full().gap(6.0).center_y().pt(4.0).pb(12.0).child(text(summary(&run)).font(LABEL).color(p.text).max_lines(2).shrink());
    for f in figures(&run, s.now_ms()) {
        let warn = f.ends_with("failed");
        head = head.child(text("·").font(LABEL).color(p.faint)).child(text(f).font(LABEL).color(if warn { p.danger } else { p.faint }));
    }
    let n = run.steps.len();
    let rows: Vec<El> = run.steps.iter().enumerate().map(|(i, st)| step_row(s, p, st, i + 1 == n)).collect();
    body.child(head).child(
        col()
            .key("steps-list")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(rune::ScrollSpec { stick_bottom: run.live })
            .children(rows),
    )
}

fn step_row(s: &App, p: &Pal, st: &Step, last: bool) -> El {
    let open = s.steps_open.contains(&st.key);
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
    let has_more = st.detail.is_some() || st.output.is_some();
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
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if !s.steps_open.remove(&key) {
                    s.steps_open.insert(key.clone());
                }
                s.steps_stamp = s.steps_stamp.wrapping_add(1);
                tx.animated();
            })
            .child(icon(if open { &ic::CHEVRON_DOWN } else { &ic::CHEVRON_RIGHT }, 12.0).color(p.icon_faint));
    }
    let mut content = col().key(format!("step-{}", st.key)).grow(1.0).min_w(0.0).pb(6.0).child(head);
    if has_more {
        let width = (s.cfg.panel_width - 64.0).max(160.0);
        let mut more = col().w_full().gap(6.0);
        if let Some(d) = &st.detail {
            more = more.child(match st.kind {
                Kind::Command => block(p, &fenced(d, "bash", usize::MAX), width),
                Kind::Tool | Kind::Agent => block(p, &fenced(d, "json", 40), width),
                _ => col().w_full().min_w(0.0).child(session_view::style::markdown_tinted::<App>(p, d, 1.0, false, p.muted, width)),
            });
        }
        if let Some(o) = &st.output {
            more = more.child(block(p, &fenced(o, output_lang(st), 60), width));
        }
        content = content.child(
            col()
                .key(format!("step-more-{}", st.key))
                .w_full()
                .min_w(0.0)
                .animated_height_auto(open, rune::Spring::new(0.25, 0.0))
                .child(more),
        );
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
