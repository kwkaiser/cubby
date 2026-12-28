use opencode_feature_find::{self as feature, Find, FindHost};
use opencode_kit::model::Transcript;
use opencode_ui::palette::Pal;
use rune::{El, Key, KeyEvent, Mods, Tx};
use session_view::disclosure::Disclosures;

use crate::app::App;
use crate::keymap::Scope;

fn timeline_visible(s: &App) -> bool {
    crate::term::shown(s).is_none()
}

fn blocked(s: &App) -> bool {
    s.tag_picker.is_some()
        || s.task_picker.is_some()
        || s.search.is_open()
        || s.dir_prompt.is_some()
        || s.rename.is_some()
        || s.filter_ui.is_some()
        || s.pair.is_some()
        || s.servers_dialog.is_some()
        || s.plugin_dialog.is_some()
        || s.help
        || s.costs.open
        || s.plugin_field.focused
        || s.panel_is_plugin()
        || s.providers.connect.is_open()
        || s.mcp_modal_open()
        || s.dictation.active()
        || s.view.diagram.is_open()
}

fn can_open(s: &App) -> bool {
    s.active.is_some()
        && timeline_visible(s)
        && !blocked(s)
        && (!s.edit.focused || s.composer_mode.as_deref() == Some("NORMAL"))
}

fn restore_focus(s: &mut App, tx: &mut Tx) {
    if blocked(s) {
        return;
    }
    if crate::term::shown(s).is_some() {
        tx.focus(opencode_feature_terminal_surface::grid::SCREEN_KEY, tx.focus_visible());
    } else {
        s.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
    }
}

impl FindHost for App {
    fn find(&self) -> &Find {
        &self.find
    }

    fn find_mut(&mut self) -> &mut Find {
        &mut self.find
    }

    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.transcripts.get(session)
    }

    fn prepare_full_transcript(&mut self, session: &str) {
        if let Some(t) = self.transcripts.get_mut(session) {
            t.unpack_all();
        }
    }

    fn transcript_version(&self, session: &str) -> u64 {
        self.transcript_rev(session)
    }

    fn transcript_source_id(&self) -> u64 {
        1
    }

    fn session_revert(&self, session: &str) -> Option<&str> {
        self.session(session).and_then(|s| s.revert())
    }

    fn expanded(&self) -> &Disclosures {
        &self.view.expanded
    }

    fn expanded_mut(&mut self) -> &mut Disclosures {
        &mut self.view.expanded
    }

    fn fold_user_messages(&self) -> bool {
        true
    }

    fn composer_focused_mut(&mut self) -> &mut bool {
        &mut self.edit.focused
    }

    fn find_previews_enabled(&self) -> bool {
        true
    }

    fn timeline_visible(&self) -> bool {
        timeline_visible(self)
    }
}

pub fn open(s: &mut App, tx: &mut Tx) {
    if s.active.is_none() || !timeline_visible(s) || blocked(s) {
        return;
    }
    s.nav = None;
    opencode_feature_composer_input::suggestions::suggest_drop(s);
    feature::open(s, tx);
    if s.find.is_focused() {
        s.find_was_open = true;
        tx.focus("find-input", tx.focus_visible());
    }
    tx.instant();
}

pub fn close(s: &mut App, tx: &mut Tx) {
    if !s.find.is_open() {
        return;
    }
    feature::close(s, tx);
    s.find_was_open = false;
    restore_focus(s, tx);
    tx.instant();
}

fn commit(s: &mut App, tx: &mut Tx) {
    s.find.input.focused = false;
    s.find_was_open = true;
    tx.blur();
    tx.instant();
}

pub fn capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Modifier { .. }) || s.leader.is_some() || !s.strokes.is_empty() {
        return false;
    }
    if !timeline_visible(s) || blocked(s) {
        return false;
    }
    if s.find.is_focused() {
        if s.find.input.is_composing() {
            return false;
        }
        if s.keys.hit(Scope::Find, "commit", ev) && ev.mods == Mods::NONE {
            commit(s, tx);
            return true;
        }
        if s.keys.hit(Scope::Find, "close", ev) {
            close(s, tx);
            return true;
        }
        return false;
    }
    if s.find.is_open() {
        if s.keys.hit(Scope::Find, "close", ev) {
            close(s, tx);
            return true;
        }
        if s.keys.hit(Scope::Find, "next", ev) {
            feature::step(s, 1, tx);
            return true;
        }
        if s.keys.hit(Scope::Find, "previous", ev) {
            feature::step(s, -1, tx);
            return true;
        }
        if s.keys.hit(Scope::Find, "open", ev) {
            open(s, tx);
            return true;
        }
        return false;
    }
    if can_open(s) && s.keys.hit(Scope::Find, "open", ev) {
        open(s, tx);
        return true;
    }
    false
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let was_open = s.find_was_open;
    let changed = feature::poll(s, tx);
    let is_open = s.find.is_open();
    s.find_was_open = is_open;
    if was_open && !is_open {
        restore_focus(s, tx);
        tx.instant();
        return true;
    }
    changed
}

pub fn bar(s: &App, p: &Pal) -> Option<El> {
    if !timeline_visible(s) {
        return None;
    }
    feature::bar::<App>(s, p)
}

pub fn preview_overlay(s: &App, p: &Pal) -> Option<El> {
    if !timeline_visible(s) {
        return None;
    }
    feature::preview_overlay::<App>(s, p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Key, Mods};

    fn key(name: &str) -> KeyEvent {
        KeyEvent { key: Key::Text(name.into()), mods: Mods::NONE }
    }

    fn shifted(name: &str) -> KeyEvent {
        KeyEvent { key: Key::Text(name.into()), mods: Mods { shift: true, ..Mods::NONE } }
    }

    #[test]
    fn find_keys_are_neovim_like() {
        let (k, errors) = crate::keymap::Keymap::new(&Default::default());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(k.find(Scope::Find, &key("/")), Some("open"));
        assert_eq!(k.find(Scope::Find, &key("n")), Some("next"));
        assert_eq!(k.find(Scope::Find, &shifted("N")), Some("previous"));
        assert_eq!(k.find(Scope::Find, &KeyEvent { key: Key::Enter, mods: Mods::NONE }), Some("commit"));
        assert_eq!(k.find(Scope::Find, &KeyEvent { key: Key::Escape, mods: Mods::NONE }), Some("close"));
    }

    #[test]
    fn leader_opens_find() {
        let (k, errors) = crate::keymap::Keymap::new(&Default::default());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(matches!(k.walk(Scope::Leader, &[key("f")]), crate::keymap::Walk::Prefix));
        assert!(matches!(
            k.walk(Scope::Leader, &[key("f"), key("s")]),
            crate::keymap::Walk::Done("find")
        ));
    }

    #[test]
    fn find_matches_and_steps_with_neovim_keys() {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_a",
            "title": "Find test",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 100 },
        })));
        s.active = Some("ses_a".into());
        let now = s.now_ms();
        let page = serde_json::json!({"data": [
            {"id": "msg_u1", "type": "user", "time": {"created": now - 1000}, "text": "first walrus note"},
            {"id": "msg_a1", "type": "assistant", "time": {"created": now}, "content": [
                {"type": "text", "text": "reply walrus thing"},
            ]},
        ]});
        let messages = opencode_kit::model::parse_messages(&page);
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), messages));
        s.note_transcript_changed("ses_a");
        let mut tx = Tx::default();
        open(&mut s, &mut tx);
        assert!(s.find.is_open());
        assert!(s.find.is_focused());
        s.find.input.replace_text("walrus");
        feature::typed(&mut s, &mut tx);
        for _ in 0..200 {
            poll(&mut s, &mut tx);
            if s.find.count() > 0 && !s.find.counting() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(s.find.count(), 2);
        let pal = s.pal(true);
        assert!(!s.find.text_highlights(&pal, "u-msg_u1").is_empty());
        assert!(capture(&mut s, &KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        assert!(!s.find.is_focused());
        assert!(s.find.is_open());
        assert!(capture(&mut s, &key("n"), &mut tx));
        assert_eq!(s.find.active_index(), 1);
        assert!(capture(&mut s, &shifted("N"), &mut tx));
        assert_eq!(s.find.active_index(), 0);
        assert!(capture(&mut s, &key("/"), &mut tx));
        assert!(s.find.is_focused());
        assert!(capture(&mut s, &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
        assert!(!s.find.is_open());
        assert!(s.edit.focused);
    }
}
