use std::sync::mpsc::Receiver;

use opencode_kit::client::Write;
use opencode_kit::model::{OptTimestamp, SessionCold, SessionInfo};
use opencode_ui::widgets::LABEL;
use rune::{Cursor, El, Tx, icon, row, text};
use rune_theme_opencode::icons::{ARCHIVE, EYE, OUTLINE_EYE_SLASH};
use session_view::palette::Pal;

use crate::app::App;
use crate::config::Remove;
use crate::ui;
use crate::workspace::Item;

const LIMIT: usize = 200;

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
        if let Some(cur) = self.nav.clone()
            && !self.nav_items().contains(&cur)
        {
            self.nav = Some(self.current_item());
        }
        self.status = Some(if self.archive.shown { "Showing archived sessions".into() } else { "Hiding archived sessions".into() });
        tx.animated();
    }

    pub fn remove_session(&mut self, id: &str, tx: &mut Tx) {
        match self.cfg.remove {
            Remove::Archive => self.archive_session(id, tx),
            Remove::Delete => self.delete_session(id, tx),
        }
    }

    fn known_ids(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.sessions
            .iter()
            .chain(&self.archive.sessions)
            .chain(self.children.values().flatten())
            .map(|i| i.id.to_string())
            .filter(|id| seen.insert(id.clone()))
            .collect()
    }

    pub fn descendants(&self, id: &str) -> Vec<String> {
        self.known_ids().into_iter().filter(|k| self.descends(k, id)).collect()
    }

    pub fn ancestors(&self, id: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut cur = id.to_owned();
        while let Some(p) = self.parent_of(&cur) {
            if p == id || out.contains(&p) || out.len() >= 64 {
                break;
            }
            out.push(p.clone());
            cur = p;
        }
        out
    }

    fn flag_archived(&mut self, id: &str, at: Option<i64>) {
        let ts = at.map_or(OptTimestamp::NONE, OptTimestamp::some);
        let copies = self.sessions.iter_mut().chain(self.archive.sessions.iter_mut()).chain(self.children.values_mut().flatten());
        for info in copies.filter(|i| &*i.id == id) {
            match info.cold.as_mut() {
                Some(c) => c.archived = ts,
                None if at.is_some() => info.cold = Some(Box::new(SessionCold { archived: ts, rare: None })),
                None => {}
            }
        }
    }

    fn archive_one(&mut self, id: &str) {
        self.write(Write::Archive(id.to_owned()));
        if let Some(at) = self.sessions.iter().position(|s| &*s.id == id) {
            let info = self.sessions.remove(at);
            self.archive.sessions.insert(0, info);
        }
        self.flag_archived(id, Some(self.now_ms()));
        self.unseen.remove(id);
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
    }

    fn restore_one(&mut self, id: &str) {
        self.write(Write::Unarchive(id.to_owned()));
        if let Some(at) = self.archive.sessions.iter().position(|s| &*s.id == id) {
            let info = self.archive.sessions.remove(at);
            if info.parent.is_none() {
                self.sessions.push(info);
                self.sessions.sort_by_key(|i| std::cmp::Reverse(crate::workspace::activity(i)));
            }
        }
        self.flag_archived(id, None);
    }

    fn title_of(&self, id: &str) -> String {
        self.session(id).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled".into())
    }

    pub fn archive_session(&mut self, id: &str, tx: &mut Tx) {
        let title = self.title_of(id);
        let below: Vec<String> = self.descendants(id).into_iter().filter(|d| !self.is_archived(d)).collect();
        let mut hidden = below.clone();
        hidden.push(id.to_owned());
        let active_hidden = self.active.as_ref().is_some_and(|a| hidden.contains(a));
        let next = self.active.as_ref().filter(|a| hidden.contains(a)).and_then(|a| self.next_unhidden_session(a, &hidden));
        if active_hidden {
            self.park_draft();
        }
        self.archive_one(id);
        for d in &below {
            self.archive_one(d);
        }
        self.confirm_delete = None;
        self.status = Some(match below.len() {
            0 => format!("Archived “{title}”"),
            1 => format!("Archived “{title}” and 1 session under it"),
            n => format!("Archived “{title}” and {n} sessions under it"),
        });
        if active_hidden {
            self.edit = rune::TextEdit::new("");
            self.edit.focused = true;
            if let Some(next) = next {
                self.enter_session(&next, tx);
            }
        }
        tx.animated();
    }

    pub fn restore_session(&mut self, id: &str, tx: &mut Tx) {
        let title = self.title_of(id);
        let above: Vec<String> = self.ancestors(id).into_iter().filter(|a| self.is_archived(a)).collect();
        self.restore_one(id);
        for a in &above {
            self.restore_one(a);
        }
        self.confirm_delete = None;
        self.status = Some(match above.len() {
            0 => format!("Restored “{title}”"),
            1 => format!("Restored “{title}” and its parent"),
            n => format!("Restored “{title}” and {n} sessions above it"),
        });
        tx.animated();
    }

    pub fn workspace_hidden(&self, name: &str) -> bool {
        self.known_ids().iter().all(|id| self.is_archived(id) || self.workspace_of(id) != name)
            && self.tags.sessions.values().flatten().any(|t| *t == crate::tags::swept(name))
    }

    pub fn toggle_workspace_archived(&mut self, name: &str, tx: &mut Tx) {
        if name.is_empty() {
            self.status = Some("Unfiled sessions can't be hidden as a workspace".into());
            return;
        }
        let marker = crate::tags::swept(name);
        let live: Vec<String> = self.known_ids().into_iter().filter(|id| !self.is_archived(id) && self.workspace_of(id) == name).collect();
        let active_hidden = self.active.as_ref().is_some_and(|a| live.contains(a));
        let next = self.active.as_ref().filter(|a| live.contains(a)).and_then(|a| self.next_unhidden_session(a, &live));
        if active_hidden {
            self.park_draft();
        }
        if live.is_empty() {
            let swept: Vec<String> = self.tags.sessions.iter().filter(|(_, l)| l.contains(&marker)).map(|(id, _)| id.clone()).collect();
            for id in &swept {
                self.restore_one(id);
                self.tags.drop_key(id, crate::tags::SWEPT);
            }
            self.status = Some(match swept.len() {
                0 => format!("Nothing in {name} was hidden with the workspace"),
                n => format!("Restored {name} ({n} sessions)"),
            });
        } else {
            for id in &live {
                self.archive_one(id);
                self.tags.put(id, marker.clone());
            }
            self.status = Some(format!("Hid {name} ({} sessions)", live.len()));
        }
        self.save_tags();
        self.confirm_delete = None;
        if active_hidden {
            self.edit = rune::TextEdit::new("");
            self.edit.focused = true;
            if let Some(next) = next {
                self.enter_session(&next, tx);
            }
        }
        if let Some(cur) = self.nav.clone()
            && !self.nav_items().contains(&cur)
        {
            self.nav = Some(self.current_item());
        }
        tx.animated();
    }

    pub fn toggle_session_archived(&mut self, id: &str, tx: &mut Tx) {
        if self.is_archived(id) { self.restore_session(id, tx) } else { self.archive_session(id, tx) }
    }
}

pub fn poll(s: &mut App) -> bool {
    match ui::take(&mut s.archive.rx) {
        Some(Ok(list)) => {
            s.archive.sessions = list.into_iter().filter(|i| i.parent.is_none()).collect();
            s.archive.loaded = true;
            s.want_children();
            true
        }
        Some(Err(e)) => {
            s.status = Some(format!("Couldn't load archived sessions: {e}"));
            true
        }
        None => false,
    }
}

pub fn confirm_chip(p: &Pal, id: &str) -> El {
    let id = id.to_owned();
    row()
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
        .child(text("Delete").font(LABEL).color(p.bg_base))
}

pub fn toggle(s: &App, p: &Pal) -> El {
    let on = s.archive.shown;
    row()
        .key("archive-toggle")
        .role("button")
        .label(if on { "Hide archived" } else { "Show archived" })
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
        .child(text("Archived").font(LABEL).color(if on { p.text } else { p.faint }))
        .child(icon(if on { &EYE } else { &OUTLINE_EYE_SLASH }, 13.0).color(if on { p.icon } else { p.icon_faint }))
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
        s.status = Some(format!("Press {} again to delete permanently", s.keys.label(crate::keymap::Scope::Nav, "delete")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(ids: &[(&str, &str)], active: &str) -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        let dir = s.directory.clone();
        for (i, (id, workspace)) in ids.iter().enumerate() {
            let info = opencode_kit::model::parse_session(&serde_json::json!({
                "id": id,
                "title": id,
                "location": { "directory": dir },
                "time": { "created": 1, "updated": 100 - i as i64 },
            }));
            s.sessions.push(info);
            s.tags.define(&crate::tags::workspace(workspace));
            s.tags.put(id, crate::tags::workspace(workspace));
        }
        s.active = Some(active.to_owned());
        s
    }

    #[test]
    fn hiding_active_session_focuses_next_unhidden_session() {
        let mut s = app(&[("ses_a", "one"), ("ses_b", "two"), ("ses_c", "two")], "ses_a");
        let mut tx = Tx::default();
        s.archive_session("ses_a", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_b"));
    }

    #[test]
    fn hiding_last_session_focuses_previous_unhidden_session() {
        let mut s = app(&[("ses_a", "one"), ("ses_b", "two"), ("ses_c", "two")], "ses_c");
        let mut tx = Tx::default();
        s.archive_session("ses_c", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_b"));
    }

    #[test]
    fn hiding_workspace_focuses_next_unhidden_session() {
        let mut s = app(&[("ses_a", "one"), ("ses_b", "two")], "ses_a");
        let mut tx = Tx::default();
        s.toggle_workspace_archived("one", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_b"));
    }

    #[test]
    fn hiding_active_session_keeps_its_draft_with_the_session() {
        let mut s = app(&[("ses_a", "one"), ("ses_b", "two")], "ses_a");
        s.edit = rune::TextEdit::new("draft for a");
        s.edit.focused = true;
        let mut tx = Tx::default();
        s.archive_session("ses_a", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_b"));
        assert_eq!(s.edit.text, "");
        assert!(!s.drafts.contains_key(crate::app::DRAFT_KEY));
        s.open_session("ses_a", &mut tx);
        assert_eq!(s.edit.text, "draft for a");
    }
}
