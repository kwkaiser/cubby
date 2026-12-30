use std::sync::mpsc::Receiver;

use opencode_kit::client::Write;
use opencode_kit::model::{OptTimestamp, SessionCold, SessionInfo};
use opencode_ui::style::CODE;
use opencode_ui::widgets::LABEL;
use rune::{Cursor, El, Tx, icon, row, text};
use rune_theme_opencode::icons::{ARCHIVE, EYE, OUTLINE_EYE_SLASH};
use session_view::palette::Pal;

use crate::app::App;
use crate::config::Remove;
use crate::keymap::Scope;
use crate::tag_sync::{self, Listing};
use crate::ui;

const LIMIT: usize = 200;

#[derive(Default)]
pub struct Archive {
    pub shown: bool,
    pub sessions: Vec<SessionInfo>,
    pub loaded: bool,
    rx: Option<Receiver<Result<Listing, String>>>,
}

#[derive(PartialEq, Eq, Debug)]
pub struct Confirm {
    pub id: String,
    pub scope: Scope,
    pub action: &'static str,
}

impl App {
    pub fn press_confirm(&mut self, id: &str, scope: Scope, action: &'static str) -> bool {
        let ask = Confirm { id: id.to_owned(), scope, action };
        let again = self.confirm.as_ref() == Some(&ask);
        self.confirm = (!again).then_some(ask);
        again
    }

    fn confirm_outcome(&self, confirm: &Confirm) -> Remove {
        if confirm.action == "remove" { self.cfg.remove } else { Remove::Delete }
    }

    fn drop_stale_confirm(&mut self) -> bool {
        let stale = self.confirm.as_ref().is_some_and(|c| {
            let target = if c.scope == Scope::Nav { self.nav.clone() } else { self.tag_target() };
            let done = self.confirm_outcome(c) == Remove::Archive && self.is_archived(&c.id);
            done || target.as_ref() != Some(&c.id)
        });
        if stale {
            self.confirm = None;
        }
        stale
    }

    pub fn archived_session(&self, id: &str) -> Option<&SessionInfo> {
        self.archive.sessions.iter().find(|s| &*s.id == id)
    }

    pub fn fetch_archived(&mut self) {
        let Some(server) = self.server() else { return };
        let path = format!("/api/session?parentID=null&archived=true&order=desc&limit={LIMIT}");
        self.archive.rx = Some(ui::background("cubby-archived", self.waker.clone(), async move {
            tag_sync::fetch(&server, &path).await.map_err(|e| format!("{e:?}"))
        }));
    }

    pub fn toggle_archived(&mut self, tx: &mut Tx) {
        self.archive.shown = !self.archive.shown;
        self.confirm = None;
        if self.archive.shown {
            self.sidebar_open = true;
            self.fetch_archived();
        }
        if let Some(cur) = self.nav.clone()
            && !self.nav_items().contains(&cur)
        {
            self.nav = self.current_item();
        }
        tx.animated();
    }

    pub fn remove_session(&mut self, id: &str, how: Remove, tx: &mut Tx) {
        match how {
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
        while let Some(p) = self.subagent_parent(&cur) {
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

    pub fn archive_session(&mut self, id: &str, tx: &mut Tx) {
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
        self.confirm = None;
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
        let above: Vec<String> = self.ancestors(id).into_iter().filter(|a| self.is_archived(a)).collect();
        self.restore_one(id);
        for a in &above {
            self.restore_one(a);
        }
        self.confirm = None;
        tx.animated();
    }

    pub fn toggle_session_archived(&mut self, id: &str, tx: &mut Tx) {
        if self.is_archived(id) { self.restore_session(id, tx) } else { self.archive_session(id, tx) }
    }
}

pub fn poll(s: &mut App) -> bool {
    let stale = s.drop_stale_confirm();
    let loaded = match ui::take(&mut s.archive.rx) {
        Some(Ok(list)) => {
            tag_sync::listed(s, &list.tags);
            s.archive.sessions = list.sessions.into_iter().filter(|i| i.parent.is_none()).collect();
            s.archive.loaded = true;
            s.want_children();
            true
        }
        Some(Err(e)) => {
            s.warn("Couldn't load archived sessions", opencode_ui::toast::plain(&e));
            true
        }
        None => false,
    };
    stale || loaded
}

pub fn confirm_chip(s: &App, p: &Pal, id: &str) -> Option<El> {
    let confirm = s.confirm.as_ref().filter(|c| c.id == id)?;
    let how = s.confirm_outcome(confirm);
    let (label, what) = match how {
        Remove::Archive => ("Confirm archive", "Archive"),
        Remove::Delete => ("Confirm delete", "Delete"),
    };
    let key = match confirm.scope {
        Scope::Leader => s.keys.leader(confirm.action),
        scope => s.keys.label(scope, confirm.action),
    };
    let id = id.to_owned();
    let chip = row()
        .key(format!("confirm-{id}"))
        .role("button")
        .label(label)
        .px(8.0)
        .h(22.0)
        .gap(6.0)
        .center_y()
        .radius(5.0)
        .fill(p.danger)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let next = s.neighbor(&id);
            s.remove_session(&id, how, tx);
            s.keep_nav(next);
        })
        .child(text(what).font(LABEL).color(p.bg_base).max_lines(1))
        .child(text(key).font(CODE).color(p.bg_base).max_lines(1));
    Some(chip)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::app_with;

    fn app(ids: &[&str], active: &str) -> App {
        let mut s = app_with(ids);
        s.active = Some(active.to_owned());
        s
    }

    #[test]
    fn hiding_active_session_focuses_next_unhidden_session() {
        let mut s = app(&["ses_a", "ses_b", "ses_c"], "ses_a");
        let mut tx = Tx::default();
        s.archive_session("ses_a", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_b"));
    }

    #[test]
    fn hiding_last_session_focuses_previous_unhidden_session() {
        let mut s = app(&["ses_a", "ses_b", "ses_c"], "ses_c");
        let mut tx = Tx::default();
        s.archive_session("ses_c", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_b"));
    }

    #[test]
    fn archiving_source_keeps_fork_live() {
        let mut s = app(&["ses_source"], "ses_source");
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_fork",
            "title": "Fork",
            "fork": { "sessionID": "ses_source" },
            "location": { "directory": s.directory },
            "time": { "created": 1, "updated": 99 },
        })));
        let mut tx = Tx::default();
        s.archive_session("ses_source", &mut tx);
        assert!(s.is_archived("ses_source"));
        assert!(!s.is_archived("ses_fork"));
        assert_eq!(s.active.as_deref(), Some("ses_fork"));
    }

    #[test]
    fn archiving_parent_archives_subagents() {
        let mut s = app(&["ses_parent"], "ses_parent");
        let child = opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_child",
            "title": "Child",
            "parentID": "ses_parent",
            "location": { "directory": s.directory },
            "time": { "created": 1, "updated": 10 },
        }));
        s.children.insert("ses_parent".into(), vec![child]);
        let mut tx = Tx::default();
        s.archive_session("ses_parent", &mut tx);
        assert!(s.is_archived("ses_parent"));
        assert!(s.is_archived("ses_child"));
    }

    #[test]
    fn hiding_active_session_keeps_its_draft_with_the_session() {
        let mut s = app(&["ses_a", "ses_b"], "ses_a");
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

    fn nav_app(ids: &[&str]) -> App {
        let mut s = app(ids, ids[0]);
        s.nav = Some(ids[0].to_owned());
        s
    }

    fn press(s: &mut App, key: &str) {
        let shift = key.chars().any(char::is_uppercase);
        let ev = rune::KeyEvent { key: rune::Key::Text(key.into()), mods: rune::Mods { shift, ..rune::Mods::NONE } };
        assert!(crate::workspace::capture(s, &ev, &mut Tx::default()), "{key}");
    }

    fn chip(s: &App, id: &str) -> Option<(String, Vec<String>)> {
        let el = confirm_chip(s, &session_view::palette::pal(true), id)?;
        let words = el.children.iter().filter_map(|c| c.text.as_ref()).map(|t| t.content.to_string()).collect();
        Some((el.key_ref().unwrap_or_default().to_owned(), words))
    }

    fn words(s: &App, id: &str) -> Vec<String> {
        chip(s, id).map(|(_, words)| words).unwrap_or_default()
    }

    #[test]
    fn remove_shows_its_chip_then_archives() {
        let mut s = nav_app(&["ses_a", "ses_b"]);
        assert!(chip(&s, "ses_a").is_none());
        press(&mut s, "d");
        assert_eq!(chip(&s, "ses_a"), Some(("confirm-ses_a".to_owned(), vec!["Archive".to_owned(), "d".to_owned()])));
        assert!(chip(&s, "ses_b").is_none());
        assert!(!s.is_archived("ses_a"));
        press(&mut s, "d");
        assert!(s.is_archived("ses_a"));
        assert_eq!(s.confirm, None);
        assert_eq!(s.nav.as_deref(), Some("ses_b"));
    }

    #[test]
    fn remove_chip_follows_config_and_keymap() {
        let mut s = nav_app(&["ses_a", "ses_b"]);
        s.cfg = toml::from_str("remove = \"delete\"\n[keys.nav]\nremove = \"z\"\n").unwrap();
        s.keys = crate::keymap::Keymap::new(&s.cfg.keys).0;
        press(&mut s, "z");
        assert_eq!(words(&s, "ses_a"), ["Delete", "z"]);
        press(&mut s, "z");
        assert!(s.session("ses_a").is_none());
        assert_eq!(s.confirm, None);
    }

    #[test]
    fn leader_delete_chip_shows_the_whole_sequence() {
        let mut s = app(&["ses_a"], "ses_a");
        assert!(!s.press_confirm("ses_a", Scope::Leader, "delete"));
        assert_eq!(words(&s, "ses_a"), ["Delete".to_owned(), s.keys.leader("delete")]);
        assert!(!s.drop_stale_confirm());
    }

    #[test]
    fn remove_and_delete_do_not_confirm_each_other() {
        let mut s = nav_app(&["ses_a", "ses_b"]);
        press(&mut s, "d");
        press(&mut s, "D");
        assert_eq!(words(&s, "ses_a"), ["Delete", "D"]);
        press(&mut s, "d");
        assert_eq!(words(&s, "ses_a"), ["Archive", "d"]);
        assert!(s.session("ses_a").is_some() && !s.is_archived("ses_a"));
    }

    #[test]
    fn other_nav_actions_disarm_remove() {
        for key in ["j", "k", "J", "G", "u", "t", "n", "o", "q"] {
            let mut s = nav_app(&["ses_a", "ses_b"]);
            press(&mut s, "d");
            assert!(s.confirm.is_some());
            press(&mut s, key);
            assert_eq!(s.confirm, None, "{key}");
        }
    }

    #[test]
    fn confirm_drops_when_its_row_is_no_longer_the_target() {
        let mut s = nav_app(&["ses_a", "ses_b"]);
        press(&mut s, "d");
        assert!(!poll(&mut s));
        assert!(s.confirm.is_some());
        s.nav = None;
        assert!(poll(&mut s));
        assert_eq!(s.confirm, None);
        s.nav = Some("ses_a".into());
        press(&mut s, "d");
        s.nav = Some("ses_b".into());
        assert!(poll(&mut s));
        assert_eq!(s.confirm, None);
    }

    #[test]
    fn remove_does_not_arm_on_an_archived_session() {
        let mut s = nav_app(&["ses_a", "ses_b"]);
        s.archive.shown = true;
        s.archive_session("ses_b", &mut Tx::default());
        s.nav = Some("ses_b".into());
        press(&mut s, "d");
        assert_eq!(s.confirm, None);
        press(&mut s, "D");
        assert_eq!(words(&s, "ses_b"), ["Delete", "D"]);
    }
}
