use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::sync::mpsc::Receiver;

use opencode_kit::client::Server;
use opencode_kit::model::{Message, Part, SessionInfo};
use opencode_search::SearchFold;
use opencode_ui::widgets::LABEL;
use rune::{ColorSpan, Cursor, Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons::ARCHIVE;
use session_view::palette::Pal;

use crate::app::App;
use crate::keymap::Scope;
use crate::ui;
use crate::workspace::title_of;

const ROW_H: f32 = 30.0;
const SNIPPET_ROW_H: f32 = 46.0;
const MAX_RESULTS: usize = 100;
const FETCH_PARALLEL: usize = 4;
const PAGE_LIMIT: usize = 100;
const MAX_PAGES: usize = 20;
const SNIPPET_BEFORE: usize = 40;
const SNIPPET_AFTER: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryKind {
    Prompt,
    Reply,
    Tool,
}

impl EntryKind {
    fn weight(self) -> i32 {
        match self {
            EntryKind::Prompt => 6000,
            EntryKind::Reply => 4000,
            EntryKind::Tool => 2500,
        }
    }
}

#[derive(Clone, Debug)]
struct Entry {
    kind: EntryKind,
    text: String,
    folded: String,
}

#[derive(Clone, Debug)]
struct Cached {
    stamp: i64,
    entries: Vec<Entry>,
}

struct FetchDone {
    id: String,
    stamp: i64,
    result: Result<Vec<Entry>, String>,
}

#[derive(Clone, Debug)]
struct Snippet {
    text: String,
    marks: Vec<Range<usize>>,
}

#[derive(Clone, Debug)]
struct Hit {
    id: String,
    title: String,
    detail: String,
    updated: i64,
    archived: bool,
    snippet: Option<Snippet>,
    more: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MatchKey {
    query: String,
    rev: u64,
    epoch: u64,
    sessions: usize,
    archived: usize,
    include_archived: bool,
    loaded: bool,
    tags: u64,
}

struct MatchesCache {
    key: MatchKey,
    hits: Vec<Hit>,
}

pub struct SessionSearch {
    open: bool,
    pub(crate) edit: TextEdit,
    active: usize,
    seen: String,
    back: Option<String>,
    cache: HashMap<String, Cached>,
    pending: HashMap<String, i64>,
    queue: VecDeque<(String, i64)>,
    fetches: Vec<Receiver<FetchDone>>,
    failed: HashMap<String, i64>,
    rev: u64,
    matches: RefCell<Option<MatchesCache>>,
    include_archived: bool,
}

impl Default for SessionSearch {
    fn default() -> Self {
        Self {
            open: false,
            edit: TextEdit::default(),
            active: 0,
            seen: String::new(),
            back: None,
            cache: HashMap::new(),
            pending: HashMap::new(),
            queue: VecDeque::new(),
            fetches: Vec::new(),
            failed: HashMap::new(),
            rev: 0,
            matches: RefCell::new(None),
            include_archived: true,
        }
    }
}

impl SessionSearch {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn query_changed(&mut self) {
        if self.edit.text != self.seen {
            self.seen = self.edit.text.clone();
            self.active = 0;
        }
    }

    fn loading(&self) -> bool {
        !self.queue.is_empty() || !self.pending.is_empty()
    }

    fn close_state(&mut self) -> Option<String> {
        self.open = false;
        self.edit.focused = false;
        self.queue.clear();
        self.matches.replace(None);
        self.back.take()
    }

    fn progress(&self, s: &App) -> (usize, usize) {
        let cands = candidates(s, self.include_archived);
        let ready = cands
            .iter()
            .filter(|c| {
                let id = c.id.as_str();
                let stamp = c.updated;
                self.cache.get(id).is_some_and(|x| x.stamp == stamp) || self.failed.get(id) == Some(&stamp)
            })
            .count();
        (ready, cands.len())
    }

    fn results(&self, s: &App) -> Vec<Hit> {
        let query = self.edit.text.trim().to_owned();
        let key = MatchKey {
            query: query.clone(),
            rev: self.rev,
            epoch: s.sessions_epoch,
            sessions: s.sessions.len(),
            archived: s.archive.sessions.len(),
            include_archived: self.include_archived,
            loaded: s.archive.loaded,
            tags: s.tags.rev,
        };
        if let Some(c) = &*self.matches.borrow()
            && c.key == key
        {
            return c.hits.clone();
        }
        let hits = self.compute(s, &query);
        *self.matches.borrow_mut() = Some(MatchesCache { key, hits: hits.clone() });
        hits
    }

    fn compute(&self, s: &App, query: &str) -> Vec<Hit> {
        let cands = candidates(s, self.include_archived);
        if query.is_empty() {
            let mut active: Vec<&SessionInfo> = cands.into_iter().filter(|i| !i.is_archived()).collect();
            active.sort_by_key(|i| std::cmp::Reverse(crate::workspace::activity(i)));
            return active.into_iter().take(MAX_RESULTS).map(|i| base_hit(i, false)).collect();
        }
        let keywords = terms(query);
        if keywords.is_empty() {
            return Vec::new();
        }
        let needle = keywords.join(" ");
        let mut arena = opencode_search::SearchArena::default();
        for c in &cands {
            arena.push(&title_of(c));
        }
        let fuzzy: HashMap<usize, i32> = arena
            .ranked_titles(query, MAX_RESULTS, |i| Some((0, candidates_updated(&cands, i))))
            .into_iter()
            .map(|(score, _, i)| (i, score))
            .collect();
        let mut hits: Vec<(i32, i64, Hit)> = Vec::new();
        for (idx, c) in cands.iter().enumerate() {
            let id = c.id.as_str();
            let title = title_of(c);
            let dir = c.directory.as_str();
            let tags = s.tags.of(id).join(" ");
            let title_folded = fold(&title);
            let tags_folded = fold(&tags);
            let dir_folded = fold(&crate::app::short_dir(dir));
            let id_folded = fold(id);
            let mut score = 0;
            if let Some(v) = field_score(&title_folded, &keywords, &needle, 16000) {
                score = score.max(v);
            }
            if let Some(&v) = fuzzy.get(&idx) {
                score = score.max(v.saturating_add(4000));
            }
            if let Some(v) = field_score(&tags_folded, &keywords, &needle, 6500) {
                score = score.max(v);
            }
            if let Some(v) = field_score(&dir_folded, &keywords, &needle, 4500) {
                score = score.max(v);
            }
            if let Some(v) = field_score(&id_folded, &keywords, &needle, 3000) {
                score = score.max(v);
            }
            let mut snippet = None;
            let mut more = 0;
            if let Some(cached) = self.cache.get(id)
                && cached.stamp == c.updated
            {
                let mut best: Option<(i32, &Entry)> = None;
                let mut count: usize = 0;
                for entry in &cached.entries {
                    if let Some(v) = field_score(&entry.folded, &keywords, &needle, entry.kind.weight()) {
                        count += 1;
                        if best.is_none_or(|(cur, _)| v > cur) {
                            best = Some((v, entry));
                        }
                    }
                }
                if let Some((v, entry)) = best {
                    score = score.max(v);
                    snippet = make_snippet(&entry.text, &keywords);
                    more = count.saturating_sub(1);
                }
            }
            if score == 0 {
                continue;
            }
            let mut hit = base_hit(c, c.is_archived());
            hit.snippet = snippet;
            hit.more = more;
            hits.push((score, crate::workspace::activity(c), hit));
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.id.cmp(&b.2.id)));
        hits.truncate(MAX_RESULTS);
        hits.into_iter().map(|(_, _, hit)| hit).collect()
    }
}

fn candidates_updated(cands: &[&SessionInfo], i: usize) -> i64 {
    cands.get(i).map_or(0, |c| crate::workspace::activity(c))
}

fn base_hit(info: &SessionInfo, archived: bool) -> Hit {
    let dir = info.directory.as_str();
    Hit {
        id: info.id.to_string(),
        title: title_of(info),
        detail: folder_label(dir),
        updated: crate::workspace::activity(info),
        archived,
        snippet: None,
        more: 0,
    }
}

fn folder_label(dir: &str) -> String {
    let trimmed = dir.trim_end_matches(['/', '\\']);
    opencode_kit::path::basename(trimmed).to_owned()
}

fn candidates(s: &App, include_archived: bool) -> Vec<&SessionInfo> {
    let mut seen: HashSet<&str> = HashSet::new();
    let archived = s.archive.sessions.iter().filter(|_| include_archived);
    s.sessions
        .iter()
        .chain(archived)
        .filter(|i| i.parent.is_none())
        .filter(|i| seen.insert(i.id.as_str()))
        .collect()
}

fn collapse_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(4096));
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            space = !out.is_empty();
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(ch);
        }
    }
    out
}

fn fold(text: &str) -> String {
    SearchFold::default().fold(text)
}

fn terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|t| t.trim_matches('"'))
        .filter(|t| !t.is_empty())
        .map(fold)
        .filter(|t| !t.is_empty())
        .collect()
}

fn field_score(folded: &str, keywords: &[String], needle: &str, base: i32) -> Option<i32> {
    if !keywords.iter().all(|t| folded.contains(t.as_str())) {
        return None;
    }
    let pos = keywords.iter().filter_map(|t| folded.find(t.as_str())).min().unwrap_or(0);
    let contiguous = !needle.is_empty() && folded.contains(needle);
    Some(base + if contiguous { 300 } else { 0 } - (pos.min(400) as i32 / 2))
}

fn marks(text: &str, keywords: &[String]) -> Vec<Range<usize>> {
    if text.is_empty() || keywords.is_empty() {
        return Vec::new();
    }
    let folded = SearchFold::default().fold_with_map(text);
    let hay = folded.text();
    let mut out = Vec::new();
    for term in keywords {
        if term.is_empty() {
            continue;
        }
        let mut from = 0;
        while from < hay.len() {
            let Some(rel) = hay[from..].find(term.as_str()) else { break };
            let start = from + rel;
            let end = start + term.len();
            if let Some(r) = folded.source_range(start..end) {
                out.push(r);
            }
            from = end.max(start + 1);
        }
    }
    out.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(out.len());
    for r in out {
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
            continue;
        }
        merged.push(r);
    }
    merged
}

fn make_snippet(text: &str, keywords: &[String]) -> Option<Snippet> {
    let line = collapse_ws(text);
    if line.is_empty() {
        return None;
    }
    let folded = SearchFold::default().fold_with_map(&line);
    let mut first: Option<Range<usize>> = None;
    for term in keywords {
        if let Some(pos) = folded.text().find(term.as_str())
            && let Some(r) = folded.source_range(pos..pos + term.len())
            && first.as_ref().is_none_or(|cur| r.start < cur.start)
        {
            first = Some(r);
        }
    }
    let hit = first?;
    let total_chars = line.chars().count();
    let start_char = line[..hit.start].chars().count().saturating_sub(SNIPPET_BEFORE);
    let end_char = (line[..hit.end].chars().count() + SNIPPET_AFTER).min(total_chars);
    let start_byte = line.char_indices().nth(start_char).map_or(line.len(), |(i, _)| i);
    let end_byte = line.char_indices().nth(end_char).map_or(line.len(), |(i, _)| i);
    let mut out = String::new();
    if start_char > 0 {
        out.push('…');
    }
    out.push_str(&line[start_byte..end_byte]);
    if end_char < total_chars {
        out.push('…');
    }
    let marks = marks(&out, keywords);
    Some(Snippet { text: out, marks })
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn push_entry(out: &mut Vec<Entry>, kind: EntryKind, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    out.push(Entry { kind, text: trimmed.to_owned(), folded: fold(trimmed) });
}

fn extract(messages: &[Message], out: &mut Vec<Entry>) {
    for m in messages {
        match m {
            Message::User { text, .. } => push_entry(out, EntryKind::Prompt, text.as_cow().as_ref()),
            Message::Assistant(a) => {
                for part in a.parts.iter() {
                    if let Part::Text { text } = part {
                        push_entry(out, EntryKind::Reply, text.as_cow().as_ref());
                    }
                }
            }
            Message::Note { text, .. } => push_entry(out, EntryKind::Tool, text),
            _ => {}
        }
    }
}

async fn fetch_entries(server: &Server, id: &str) -> Result<Vec<Entry>, String> {
    let sid = encode(id);
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let path = match &cursor {
            None => format!("/api/session/{sid}/message?limit={PAGE_LIMIT}&order=desc"),
            Some(c) => format!("/api/session/{sid}/message?limit={PAGE_LIMIT}&cursor={}", encode(c)),
        };
        let (page, _) = server.read_message_page(&path, false, false).await.map_err(|e| format!("{e:?}"))?;
        let count = page.messages.len();
        extract(&page.messages, &mut out);
        match page.next_cursor {
            Some(c) if count >= PAGE_LIMIT && cursor.as_deref() != Some(c.as_str()) => cursor = Some(c),
            _ => break,
        }
    }
    Ok(out)
}

fn restore_focus(s: &mut App, tx: &mut Tx) {
    if crate::term::shown(s).is_some() {
        tx.focus(opencode_feature_terminal_surface::grid::SCREEN_KEY, tx.focus_visible());
    } else if !s.panel_owns_focus() {
        s.focus_prompt(tx);
    }
}

pub fn open(s: &mut App, tx: &mut Tx) {
    if s.search.is_open() {
        return;
    }
    if s.find.is_open() {
        crate::find::close(s, tx);
    }
    s.modal_vim.remove("session-search-query");
    s.search.back = s.nav.take();
    s.search.open = true;
    s.search.edit = TextEdit::new("");
    s.search.edit.focused = true;
    s.search.seen.clear();
    s.search.active = 0;
    s.search.include_archived = true;
    s.search.queue.clear();
    s.search.failed.clear();
    s.search.matches.replace(None);
    s.edit.focused = false;
    s.tag_picker = None;
    s.task_picker = None;
    s.dir_prompt = None;
    s.rename = None;
    s.help = false;
    s.perm_menu = None;
    s.filter_ui = None;
    s.confirm = None;
    s.fetch_archived();
    tx.focus("session-search-query", tx.focus_visible());
    tx.animated();
}

pub fn close(s: &mut App, tx: &mut Tx) {
    if !s.search.is_open() {
        return;
    }
    let back = s.search.close_state();
    if !s.return_to_nav(back, tx) {
        restore_focus(s, tx);
    }
    tx.animated();
}

fn open_hit(s: &mut App, id: &str, tx: &mut Tx) {
    let archived = s.is_archived(id);
    let _ = s.search.close_state();
    s.search.back = None;
    s.nav = None;
    if archived {
        s.restore_session(id, tx);
    }
    if s.session(id).is_some() {
        s.open_session(id, tx);
    }
    restore_focus(s, tx);
    tx.instant();
}

pub fn capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.search.is_open() {
        return false;
    }
    if matches!(ev.key, Key::Modifier { .. }) {
        return false;
    }
    s.search.query_changed();
    if s.keys.hit(Scope::Dialog, "close", ev) {
        close(s, tx);
        return true;
    }
    if s.keys.hit(Scope::Dialog, "toggle-archived", ev) {
        s.search.include_archived = !s.search.include_archived;
        s.search.active = 0;
        s.search.seen = s.search.edit.text.clone();
        tx.instant();
        return true;
    }
    let n = s.search.results(s).len();
    let mut next = s.search.active;
    if ui::list_key(&s.keys, ev, &mut next, n) {
        s.search.active = next;
        s.search.seen = s.search.edit.text.clone();
        tx.focus("session-search-query", tx.focus_visible());
        tx.scroll_into_view(format!("session-search-row-{next}"));
        tx.instant();
        return true;
    }
    if s.keys.hit(Scope::Dialog, "confirm", ev) {
        let hits = s.search.results(s);
        let at = s.search.active.min(hits.len().saturating_sub(1));
        if let Some(hit) = hits.get(at) {
            let id = hit.id.clone();
            open_hit(s, &id, tx);
        } else {
            close(s, tx);
        }
        return true;
    }
    false
}

pub fn poll(s: &mut App, _tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.search.edit.text != s.search.seen {
        s.search.seen = s.search.edit.text.clone();
        s.search.active = 0;
        changed = true;
    }
    let fetches = std::mem::take(&mut s.search.fetches);
    let mut keep = Vec::new();
    for rx in fetches {
        match rx.try_recv() {
            Ok(done) => {
                s.search.pending.remove(&done.id);
                let current = s.session(&done.id).map(|i| i.updated);
                match done.result {
                    Ok(entries) => {
                        if current == Some(done.stamp) {
                            s.search.cache.insert(done.id.clone(), Cached { stamp: done.stamp, entries });
                            s.search.rev = s.search.rev.wrapping_add(1);
                        }
                    }
                    Err(_) => {
                        if current == Some(done.stamp) {
                            s.search.failed.insert(done.id.clone(), done.stamp);
                        }
                    }
                }
                changed = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => keep.push(rx),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                changed = true;
            }
        }
    }
    s.search.fetches = keep;
    if s.search.is_open() {
        if let Some(server) = s.server() {
            let cands: Vec<(String, i64)> = candidates(s, s.search.include_archived)
                .into_iter()
                .map(|i| (i.id.to_string(), i.updated))
                .collect();
            for (id, stamp) in cands {
                let cached = s.search.cache.get(&id).is_some_and(|c| c.stamp == stamp);
                let failed = s.search.failed.get(&id) == Some(&stamp);
                if cached || failed || s.search.pending.get(&id) == Some(&stamp) {
                    continue;
                }
                if s.search.queue.iter().any(|(q, _)| q == &id) {
                    continue;
                }
                s.search.queue.push_back((id, stamp));
                changed = true;
            }
            while s.search.fetches.len() < FETCH_PARALLEL {
                let Some((id, stamp)) = s.search.queue.pop_front() else { break };
                if s.session(&id).map(|i| i.updated) != Some(stamp) {
                    changed = true;
                    continue;
                }
                s.search.pending.insert(id.clone(), stamp);
                let (done_tx, done_rx) = std::sync::mpsc::channel();
                s.search.fetches.push(done_rx);
                let server = server.clone();
                let waker = s.waker.clone();
                let fetch_id = id.clone();
                let _ = opencode_kit::async_task::spawn_async("cubby-session-search", async move {
                    let result = fetch_entries(&server, &fetch_id).await;
                    let _ = done_tx.send(FetchDone { stamp, result, id: fetch_id });
                    if let Some(w) = waker {
                        w();
                    }
                });
                changed = true;
            }
        }
    } else if !s.search.queue.is_empty() {
        s.search.queue.clear();
        changed = true;
    }
    changed
}

fn relative_time(now: i64, then: i64) -> String {
    let s = (now - then).max(0) / 1000;
    let m = s / 60;
    let h = m / 60;
    let d = h / 24;
    if s < 60 {
        "now".into()
    } else if m < 60 {
        format!("{m}m")
    } else if h < 24 {
        format!("{h}h")
    } else {
        format!("{d}d")
    }
}

fn marked_text(value: String, marks: &[Range<usize>], tone: rune::Color, accent: rune::Color) -> El {
    let t = text(value).font(LABEL).color(tone).max_lines(1);
    if marks.is_empty() {
        return t;
    }
    let spans: Vec<ColorSpan> = marks
        .iter()
        .filter_map(|r| Some(ColorSpan::new(u32::try_from(r.start).ok()?, u32::try_from(r.end).ok()?, accent)))
        .collect();
    if spans.is_empty() { t } else { t.color_spans_shared(Rc::from(spans)) }
}

fn row_el(s: &App, p: &Pal, hit: &Hit, on: bool, keywords: &[String], index: usize) -> El {
    let title_marks = marks(&hit.title, keywords);
    let tone = if hit.archived { p.faint } else if on { p.text } else { p.muted };
    let title = marked_text(hit.title.clone(), &title_marks, tone, p.accent);
    let ago = relative_time(s.now_ms(), hit.updated);
    let detail = match (hit.detail.is_empty(), hit.archived) {
        (true, false) => ago,
        (true, true) => format!("archived · {ago}"),
        (false, false) => format!("{} · {ago}", hit.detail),
        (false, true) => format!("{} · archived · {ago}", hit.detail),
    };
    let bar_h = if hit.snippet.is_some() { SNIPPET_ROW_H - 14.0 } else { ROW_H - 12.0 };
    let bar = el().w(3.0).h(bar_h).radius(2.0).fill(if on { p.accent } else { p.bg_base });
    let top = row()
        .key("line")
        .w_full()
        .h(22.0)
        .gap(8.0)
        .center_y()
        .child(bar)
        .children(hit.archived.then(|| icon(&ARCHIVE, 12.0).color(p.icon_faint)))
        .child(el().grow(1.0).shrink().min_w(0.0).child(title.shrink().min_w(0.0)))
        .child(text(detail).font(LABEL).color(p.faint).max_lines(1).shrink());
    let mut body = col().key("body").w_full().gap(2.0).child(top);
    if let Some(sn) = &hit.snippet {
        let sn_text = marked_text(sn.text.clone(), &sn.marks, p.faint, p.accent);
        let mut snippet_line = row()
            .key("snippet-line")
            .w_full()
            .h(16.0)
            .pl(11.0)
            .gap(6.0)
            .center_y()
            .child(el().grow(1.0).shrink().min_w(0.0).child(sn_text.shrink().min_w(0.0)));
        if hit.more > 0 {
            snippet_line = snippet_line.child(text(format!("+{}", hit.more)).font(LABEL).color(p.faint));
        }
        body = body.child(snippet_line);
    }
    let id = hit.id.clone();
    let title_label = hit.title.clone();
    col()
        .key(format!("session-search-row-{index}"))
        .role("option")
        .label(title_label)
        .checked(on)
        .w_full()
        .px(8.0)
        .py(if hit.snippet.is_some() { 4.0 } else { 2.0 })
        .radius(6.0)
        .fill(if on { p.row_active } else { p.bg_base })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| open_hit(s, &id, tx))
        .child(body)
}

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    if !s.search.is_open() {
        return Vec::new();
    }
    let [_, win_h] = opencode_ui::widgets::dialog_window(cx, s.cfg.zoom);
    let h = (win_h * 0.6).max(280.0);
    let hits = s.search.results(s);
    let query = s.search.edit.text.trim().to_owned();
    let keywords = terms(&query);
    let active = s.search.active.min(hits.len().saturating_sub(1));
    let field = opencode_ui::popover::search_field(p, "session-search-query", &s.search.edit, "Search sessions")
        .on_edit(|s: &mut App| &mut s.search.edit);
    let loading = s.search.loading();
    let (ready, total) = s.search.progress(s);
    let meta = if loading {
        format!("{ready}/{total} indexed")
    } else if query.is_empty() {
        format!("{} recent", hits.len())
    } else {
        format!("{} found", hits.len())
    };
    let head = row()
        .key("session-search-head")
        .w_full()
        .gap(10.0)
        .center_y()
        .child(el().grow(1.0).shrink().min_w(0.0).child(field))
        .child(text(meta).key("session-search-count").font(LABEL).color(p.faint));
    let mut items: Vec<El> = hits.iter().enumerate().map(|(at, hit)| row_el(s, p, hit, at == active, &keywords, at)).collect();
    if items.is_empty() {
        let msg = if query.is_empty() {
            "No sessions yet"
        } else if loading {
            "Searching sessions…"
        } else {
            "No matching sessions"
        };
        items.push(text(msg).key("session-search-empty").font(LABEL).color(p.faint).px(10.0).h(ROW_H));
    }
    let list = col()
        .key("session-search-list")
        .w_full()
        .grow(1.0)
        .gap(2.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .children(items);
    let close_key = s.keys.label(Scope::Dialog, "close");
    let confirm_key = s.keys.label(Scope::Dialog, "confirm");
    let up = s.keys.label(Scope::Dialog, "up");
    let down = s.keys.label(Scope::Dialog, "down");
    let archived_key = s.keys.label(Scope::Dialog, "toggle-archived");
    let archived = if s.search.include_archived { "on" } else { "off" };
    let hints = format!("{up} {down} navigate · {confirm_key} open · {archived_key} archived: {archived} · {close_key} close");
    let card = col()
        .key("session-search-body")
        .w(640.0)
        .h(h)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .child(head)
        .child(list)
        .child(row().key("session-search-hints").w_full().child(el().grow(1.0)).child(text(hints).font(LABEL).color(p.faint)));
    ui::dialog("session-search", p, card, Some(96.0), close)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{app, session};
    use crate::keymap::Keymap;
    use crate::keymap::Walk;
    use rune::{Key, Mods};

    fn push(s: &mut App, id: &str, title: &str, updated: i64) -> SessionInfo {
        let info = session(id, title, "/tmp/projects/cubby", updated);
        s.sessions.push(info.clone());
        info
    }

    fn archived_session(id: &str, title: &str, at: i64) -> SessionInfo {
        opencode_kit::model::parse_session(&serde_json::json!({
            "id": id,
            "title": title,
            "location": { "directory": "/tmp/projects/cubby" },
            "time": { "created": 1, "updated": at, "archived": at },
        }))
    }

    fn cache(s: &mut App, id: &str, stamp: i64, entries: &[(EntryKind, &str)]) {
        let entries = entries
            .iter()
            .map(|(kind, text)| Entry { kind: *kind, text: (*text).to_owned(), folded: fold(text) })
            .collect();
        s.search.cache.insert(id.to_owned(), Cached { stamp, entries });
        s.search.rev = s.search.rev.wrapping_add(1);
    }

    fn key(name: &str, shift: bool) -> KeyEvent {
        KeyEvent { key: Key::Text(name.into()), mods: Mods { shift, ..Mods::NONE } }
    }

    #[test]
    fn leader_ff_opens_session_search() {
        let (k, errors) = Keymap::new(&Default::default());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(matches!(k.walk(Scope::Leader, &[key("f", false), key("f", false)]), Walk::Done("session-search")));
        let mut s = app();
        let mut tx = Tx::default();
        s.leader = Some(0.0);
        assert!(crate::workspace::capture(&mut s, &key("f", false), &mut tx));
        assert!(crate::workspace::capture(&mut s, &key("f", false), &mut tx));
        assert!(s.search.is_open());
    }

    #[test]
    fn empty_query_lists_recent_active_sessions() {
        let mut s = app();
        push(&mut s, "ses_a", "Older", 100);
        push(&mut s, "ses_b", "Newer", 300);
        let archived = archived_session("ses_z", "Archived", 900);
        s.archive.sessions.push(archived);
        let hits = s.search.results(&s);
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["ses_b", "ses_a"]);
    }

    #[test]
    fn searches_titles_content_and_ranks_title_first() {
        let mut s = app();
        push(&mut s, "ses_title", "Walrus notes", 100);
        push(&mut s, "ses_content", "Migration work", 200);
        cache(&mut s, "ses_content", 200, &[(EntryKind::Reply, "We discussed the walrus migration in detail.")]);
        s.search.edit = TextEdit::new("walrus");
        let hits = s.search.results(&s);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, "ses_title");
        assert_eq!(hits[1].id, "ses_content");
        let sn = hits[1].snippet.as_ref().expect("content snippet");
        assert!(sn.text.contains("walrus"));
        assert!(!sn.marks.is_empty());
    }

    #[test]
    fn all_query_terms_must_match() {
        let mut s = app();
        push(&mut s, "ses_a", "Unrelated", 100);
        cache(&mut s, "ses_a", 100, &[(EntryKind::Prompt, "the walrus migration finished")]);
        s.search.edit = TextEdit::new("walrus migration");
        assert_eq!(s.search.results(&s).len(), 1);
        s.search.edit = TextEdit::new("walrus zebra");
        assert!(s.search.results(&s).is_empty());
    }

    #[test]
    fn archived_sessions_appear_only_when_searching() {
        let mut s = app();
        push(&mut s, "ses_a", "Current", 100);
        let archived = archived_session("ses_old", "Old walrus thread", 50);
        s.archive.sessions.push(archived);
        s.search.edit = TextEdit::new("walrus");
        let hits = s.search.results(&s);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].archived);
    }

    #[test]
    fn ctrl_h_toggles_archived_sessions_in_search() {
        let mut s = app();
        push(&mut s, "ses_a", "Current walrus", 100);
        let archived = archived_session("ses_old", "Old walrus thread", 50);
        s.archive.sessions.push(archived);
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        s.search.edit = TextEdit::new("walrus");
        s.search.seen = "walrus".into();
        assert_eq!(s.search.results(&s).len(), 2);
        let toggle = KeyEvent { key: Key::Text("h".into()), mods: Mods { ctrl: true, ..Mods::NONE } };
        assert!(capture(&mut s, &toggle, &mut tx));
        assert!(!s.search.include_archived);
        let hits = s.search.results(&s);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "ses_a");
        assert!(capture(&mut s, &toggle, &mut tx));
        assert!(s.search.include_archived);
        assert_eq!(s.search.results(&s).len(), 2);
    }

    #[test]
    fn confirm_opens_selected_session() {
        let mut s = app();
        push(&mut s, "ses_a", "Alpha", 100);
        push(&mut s, "ses_b", "Beta search result", 200);
        s.active = Some("ses_a".into());
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        s.search.edit = TextEdit::new("beta");
        s.search.seen = "beta".into();
        assert!(capture(&mut s, &KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        assert!(!s.search.is_open());
        assert_eq!(s.active.as_deref(), Some("ses_b"));
        assert!(s.edit.focused);
    }

    #[test]
    fn opening_archived_match_restores_and_opens_it() {
        let mut s = app();
        push(&mut s, "ses_a", "Current", 100);
        let archived = archived_session("ses_old", "Old walrus thread", 50);
        s.archive.sessions.push(archived);
        s.active = Some("ses_a".into());
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        s.search.edit = TextEdit::new("walrus");
        s.search.seen = "walrus".into();
        assert!(capture(&mut s, &KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        assert_eq!(s.active.as_deref(), Some("ses_old"));
        assert!(!s.is_archived("ses_old"));
        assert!(s.session("ses_old").is_some());
    }

    #[test]
    fn arrow_keys_move_selection() {
        let mut s = app();
        push(&mut s, "ses_a", "Alpha", 100);
        push(&mut s, "ses_b", "Beta", 200);
        s.active = Some("ses_a".into());
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        assert!(capture(&mut s, &KeyEvent { key: Key::Down, mods: Mods::NONE }, &mut tx));
        assert_eq!(s.search.active, 1);
        assert!(capture(&mut s, &KeyEvent { key: Key::Up, mods: Mods::NONE }, &mut tx));
        assert_eq!(s.search.active, 0);
    }

    #[test]
    fn escape_closes_and_restores_prompt_focus() {
        let mut s = app();
        push(&mut s, "ses_a", "Alpha", 100);
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        assert!(s.search.is_open());
        assert!(capture(&mut s, &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
        assert!(!s.search.is_open());
        assert!(s.edit.focused);
    }
}
