use std::sync::mpsc::Receiver;

use opencode_kit::client::Write;
use opencode_kit::model::SessionInfo;
use opencode_ui::widgets::LABEL;
use rune::{Cursor, El, Tx, el, icon, row, text};
use rune_theme_opencode::icons::{ARCHIVE, FOLDER, RESET, TRASH};
use session_view::palette::Pal;

use crate::app::{App, short_dir};
use crate::config::Remove;
use crate::ui;
use crate::workspace::{Item, Workspace};

const LIMIT: usize = 200;
const ROW_H: f32 = 30.0;

#[derive(Default)]
pub struct Archive {
    pub shown: bool,
    pub sessions: Vec<SessionInfo>,
    pub loaded: bool,
    rx: Option<Receiver<Result<Vec<SessionInfo>, String>>>,
}

impl App {
    pub fn archived_session(&self, id: &str) -> Option<&SessionInfo> {
        self.archive.sessions.iter().find(|s| &*s.id == id)
    }

    pub fn fetch_archived(&mut self) {
        let Some(server) = self.link().map(|l| l.server.clone()) else { return };
        let path = format!("/api/session?parentID=null&archived=true&order=desc&limit={LIMIT}");
        self.archive.rx = Some(ui::background("wyrda-archived", self.waker.clone(), async move {
            server.fetch_sessions(&path).await.map_err(|e| format!("{e:?}"))
        }));
    }

    pub fn toggle_archived(&mut self, tx: &mut Tx) {
        self.archive.shown = !self.archive.shown;
        self.confirm_delete = None;
        if self.archive.shown {
            self.sidebar_open = true;
            self.fetch_archived();
        }
        if self.nav.is_some() {
            self.nav = self.nav_items().into_iter().next();
        }
        tx.animated();
    }

    pub fn remove_session(&mut self, id: &str, tx: &mut Tx) {
        match self.cfg.remove {
            Remove::Archive => self.archive_session(id, tx),
            Remove::Delete => self.delete_session(id, tx),
        }
    }

    pub fn archive_session(&mut self, id: &str, tx: &mut Tx) {
        self.write(Write::Archive(id.to_owned()));
        let title = self.session(id).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled".into());
        if let Some(at) = self.sessions.iter().position(|s| &*s.id == id) {
            let info = self.sessions.remove(at);
            self.archive.sessions.insert(0, info);
        }
        self.unseen.remove(id);
        self.confirm_delete = None;
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        self.status = Some(format!("Archived “{title}” · C-a a shows archived"));
        tx.animated();
    }

    pub fn restore_session(&mut self, id: &str, tx: &mut Tx) {
        self.write(Write::Unarchive(id.to_owned()));
        if let Some(at) = self.archive.sessions.iter().position(|s| &*s.id == id) {
            let info = self.archive.sessions.remove(at);
            let dir = info.directory.to_string();
            self.sessions.push(info);
            self.sessions.sort_by_key(|i| std::cmp::Reverse(i.updated));
            if self.archived_workspaces.contains(&dir) {
                self.restore_workspace(&dir, tx);
            }
            self.sync_workspaces();
        }
        self.confirm_delete = None;
        tx.animated();
    }

    pub fn restore_workspace(&mut self, dir: &str, tx: &mut Tx) {
        self.archived_workspaces.retain(|d| d != dir);
        if !self.workspaces.iter().any(|w| w.dir == dir) {
            self.workspaces.push(Workspace { dir: dir.to_owned(), open: true, pinned: true });
        }
        self.save_workspaces();
        tx.animated();
    }

    pub fn archive_items(&self) -> Vec<Item> {
        let mut out: Vec<Item> = self.archived_workspaces.iter().cloned().map(Item::Workspace).collect();
        out.extend(grouped(self).into_iter().flat_map(|(_, ss)| ss.into_iter().map(|s| Item::Session(s.id.to_string()))));
        out
    }

    pub fn restore_item(&mut self, item: &Item, tx: &mut Tx) {
        match item {
            Item::Workspace(d) => self.restore_workspace(&d.clone(), tx),
            Item::Session(id) => self.restore_session(&id.clone(), tx),
        }
    }
}

fn grouped(s: &App) -> Vec<(String, Vec<&SessionInfo>)> {
    let mut out: Vec<(String, Vec<&SessionInfo>)> = Vec::new();
    for info in &s.archive.sessions {
        let dir = info.directory.to_string();
        match out.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, list)) => list.push(info),
            None => out.push((dir, vec![info])),
        }
    }
    out
}

pub fn poll(s: &mut App) -> bool {
    match ui::take(&mut s.archive.rx) {
        Some(Ok(list)) => {
            s.archive.sessions = list.into_iter().filter(|i| i.parent.is_none()).collect();
            s.archive.loaded = true;
            true
        }
        Some(Err(e)) => {
            s.status = Some(format!("Couldn't load archived sessions: {e}"));
            true
        }
        None => false,
    }
}

fn button(p: &Pal, key: String, label: &'static str, glyph: &'static rune::Icon, on: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .size(22.0, 22.0)
        .center()
        .radius(5.0)
        .hover_fill(p.pressed)
        .cursor(Cursor::Pointer)
        .on_press(on)
        .child(icon(glyph, 14.0).color(p.icon_faint))
}

pub fn remove_button(s: &App, p: &Pal, id: &str) -> El {
    let id = id.to_owned();
    if s.cfg.remove == Remove::Delete {
        return delete_button(s, p, &id);
    }
    button(p, format!("archive-{id}"), "Archive session", &ARCHIVE, move |s, tx| s.archive_session(&id, tx))
}

pub fn archive_workspace_button(p: &Pal, dir: &str) -> El {
    let dir = dir.to_owned();
    button(p, format!("ws-archive-{dir}"), "Archive workspace", &ARCHIVE, move |s, tx| s.archive_workspace(&dir, tx))
}

pub fn delete_button(s: &App, p: &Pal, id: &str) -> El {
    let id = id.to_owned();
    if s.confirm_delete.as_deref() == Some(id.as_str()) {
        return row()
            .key(format!("confirm-{id}"))
            .role("button")
            .label("Confirm delete")
            .px(8.0)
            .h(22.0)
            .center_y()
            .radius(5.0)
            .fill(p.danger)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut App, tx: &mut Tx| s.delete_session(&id, tx))
            .child(text("Delete").font(LABEL).color(p.bg_base));
    }
    button(p, format!("delete-{id}"), "Delete session permanently", &TRASH, move |s, tx| {
        s.confirm_delete = Some(id.clone());
        tx.instant();
    })
}

pub fn toggle(s: &App, p: &Pal) -> El {
    let on = s.archive.shown;
    row()
        .key("archive-toggle")
        .role("button")
        .label(if on { "Show workspaces" } else { "Show archived" })
        .checked(on)
        .px(6.0)
        .h(22.0)
        .gap(4.0)
        .center_y()
        .radius(5.0)
        .fill(if on { p.row_active } else { p.bg_deep })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut App, tx: &mut Tx| s.toggle_archived(tx))
        .child(icon(&ARCHIVE, 13.0).color(if on { p.icon } else { p.icon_faint }))
        .child(text(if on { "Done" } else { "Archived" }).font(LABEL).color(if on { p.text } else { p.faint }))
}

fn ring(s: &App, p: &Pal, item: Item, r: El) -> El {
    if s.nav.as_ref() == Some(&item) { r.border(1.0, p.accent) } else { r }
}

fn base_row(key: String, label: String, indent: f32, p: &Pal) -> El {
    row()
        .key(key)
        .role("listitem")
        .label(label)
        .w_full()
        .h(ROW_H)
        .pl(indent)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(p.bg_deep)
        .hover_fill(p.hover)
}

fn section(label: &str, p: &Pal) -> El {
    text(label.to_owned()).key(format!("archive-section-{label}")).font(LABEL).color(p.faint).px(10.0).pt(6.0)
}

fn dir_name(dir: &str) -> String {
    std::path::Path::new(dir).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.to_owned())
}

pub fn rows(s: &App, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
    if !s.archived_workspaces.is_empty() {
        out.push(section("Workspaces", p));
        for dir in &s.archived_workspaces {
            let restore = dir.clone();
            let r = base_row(format!("archived-ws-{dir}"), short_dir(dir), 6.0, p)
                .child(icon(&FOLDER, 15.0).color(p.icon_muted))
                .child(text(dir_name(dir)).font(LABEL).color(p.muted).max_lines(1).grow(1.0).shrink().min_w(0.0))
                .child(button(p, format!("restore-ws-{dir}"), "Restore workspace", &RESET, move |s, tx| s.restore_workspace(&restore, tx)));
            out.push(ring(s, p, Item::Workspace(dir.clone()), r));
        }
    }
    let groups = grouped(s);
    if !groups.is_empty() {
        out.push(section("Sessions", p));
    }
    for (dir, list) in groups {
        out.push(
            row()
                .key(format!("archived-dir-{dir}"))
                .h(ROW_H - 6.0)
                .pl(10.0)
                .gap(6.0)
                .center_y()
                .child(icon(&FOLDER, 13.0).color(p.icon_faint))
                .child(text(dir_name(&dir)).font(LABEL).color(p.faint).max_lines(1)),
        );
        for info in list {
            let id = info.id.to_string();
            let title = if info.title.is_empty() { "Untitled".to_owned() } else { info.title.to_string() };
            let (open, restore) = (id.clone(), id.clone());
            let active = s.active.as_deref() == Some(id.as_str());
            let r = base_row(format!("archived-{id}"), title.clone(), 22.0, p)
                .fill(if active { p.row_active } else { p.bg_deep })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&open, tx))
                .child(text(title).font(LABEL).color(if active { p.text } else { p.muted }).max_lines(1).grow(1.0).shrink().min_w(0.0))
                .child(button(p, format!("restore-{id}"), "Restore session", &RESET, move |s, tx| s.restore_session(&restore, tx)))
                .child(delete_button(s, p, &id));
            out.push(ring(s, p, Item::Session(id), r));
        }
    }
    if out.is_empty() {
        let msg = if s.archive.loaded || s.link().is_none() { "Nothing archived" } else { "Loading archived sessions…" };
        out.push(text(msg).key("archive-empty").font(LABEL).color(p.faint).px(10.0).h(ROW_H));
    }
    out
}

pub fn nav_hint(s: &App) -> &'static str {
    match (s.archive.shown, s.cfg.remove) {
        (true, _) => "ARCHIVED  j/k move · u restore · ⏎ open · DD delete · a back · esc",
        (false, Remove::Archive) => "NAV  j/k move · h/l fold · ⏎ open · n new · dd archive · DD delete · x archive workspace · a archived · esc",
        (false, Remove::Delete) => "NAV  j/k move · h/l fold · ⏎ open · n new · dd delete · x archive workspace · a archived · esc",
    }
}

pub fn delete_key(s: &mut App, cur: &Item, next: Option<Item>, tx: &mut Tx) {
    let Item::Session(id) = cur else { return };
    let id = id.clone();
    if s.confirm_delete.as_deref() == Some(id.as_str()) {
        s.nav = next;
        s.status = None;
        s.delete_session(&id, tx);
    } else {
        s.confirm_delete = Some(id);
        s.status = Some("Press D again to delete permanently".into());
    }
}
