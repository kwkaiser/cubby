use super::*;
use crate::testing::{app, session};
use app::Panel;
use rune::{Key, Mods};

fn escape() -> KeyEvent {
    KeyEvent { key: Key::Escape, mods: Mods::NONE }
}

fn text(name: &str) -> KeyEvent {
    KeyEvent { key: Key::Text(name.into()), mods: Mods::NONE }
}

fn press(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if on_key_capture(s, ev, tx) {
        return true;
    }
    on_key(s, ev, tx)
}

fn task_review_panel(s: &mut App) -> Panel {
    s.start_plugins(None);
    s.review_panel().expect("task review panel")
}

#[test]
fn escape_closes_side_panel_and_fullscreen_then_returns_to_session() {
    let mut s = app();
    let mut tx = Tx::default();
    s.panel = Some(Panel::Steps);
    s.panel_fullscreen = true;
    s.edit.focused = false;
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
    assert!(!s.panel_fullscreen);
    assert!(s.edit.focused);
    assert!(!press(&mut s, &escape(), &mut tx));
}

fn leader_sequence(s: &mut App, keys: [&str; 2], tx: &mut Tx) {
    let leader = KeyEvent {
        key: Key::Text("a".into()),
        mods: Mods { ctrl: true, cmd: rune::KeyPlatform::current() != rune::KeyPlatform::Mac, ..Mods::NONE },
    };
    assert!(press(s, &leader, tx));
    for key in keys {
        assert!(press(s, &text(key), tx));
    }
}

#[test]
fn leader_d_sequences_toggle_panels_and_return_to_the_session() {
    let mut s = app();
    let mut tx = Tx::default();
    let review = task_review_panel(&mut s);
    let context = Panel::Plugin(s.plugins.find("context").expect("context plugin") as u16, 0);
    s.sessions.push(session("ses_a", "A", "/tmp", 100));
    s.active = Some("ses_a".into());
    s.edit.focused = true;
    for (key, panel, fullscreen) in [("r", review, true), ("s", Panel::Steps, false), ("c", context, false)] {
        leader_sequence(&mut s, ["d", key], &mut tx);
        assert_eq!(s.panel, Some(panel), "{key}");
        assert_eq!(s.panel_fullscreen(), fullscreen, "{key}");
        leader_sequence(&mut s, ["d", key], &mut tx);
        assert_eq!(s.panel, None, "{key}");
        assert!(s.edit.focused, "{key}");
    }
    leader_sequence(&mut s, ["d", "r"], &mut tx);
    leader_sequence(&mut s, ["d", "c"], &mut tx);
    assert_eq!(s.panel, Some(context));
    leader_sequence(&mut s, ["d", "r"], &mut tx);
    assert_eq!(s.panel, Some(review));
    assert!(s.panel_fullscreen());
}

#[test]
fn leader_d_voice_toggles_the_voice_panel() {
    let mut s = app();
    let mut tx = Tx::default();
    s.sessions.push(session("ses_a", "A", "/tmp", 100));
    s.active = Some("ses_a".into());
    s.edit.focused = true;
    leader_sequence(&mut s, ["d", "v"], &mut tx);
    assert_eq!(s.panel, Some(Panel::Voice));
    assert!(!s.edit.focused);
    leader_sequence(&mut s, ["d", "v"], &mut tx);
    assert_eq!(s.panel, None);
    assert!(s.edit.focused);
    leader_sequence(&mut s, ["d", "v"], &mut tx);
    assert_eq!(s.panel, Some(Panel::Voice));
    s.panel = Some(Panel::Steps);
    leader_sequence(&mut s, ["d", "v"], &mut tx);
    assert_eq!(s.panel, Some(Panel::Voice));
}

#[test]
fn steps_toggle_follows_the_active_session() {
    let mut s = app();
    let mut tx = Tx::default();
    s.active = Some("ses_a".into());
    leader_sequence(&mut s, ["d", "s"], &mut tx);
    s.active = Some("ses_b".into());
    leader_sequence(&mut s, ["d", "s"], &mut tx);
    assert_eq!(s.panel, Some(Panel::Steps));
    assert_eq!(s.steps, Some(("ses_b".into(), None)));
    leader_sequence(&mut s, ["d", "s"], &mut tx);
    assert_eq!(s.panel, None);
}

#[test]
fn toggling_review_keeps_a_comment_in_progress() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.edit.focused = false;
    s.review.field = rune::TextEdit::new("half a thought");
    s.review.field.focused = true;
    leader_sequence(&mut s, ["d", "r"], &mut tx);
    assert!(!s.review.field.focused && s.edit.focused);
    leader_sequence(&mut s, ["d", "c"], &mut tx);
    assert!(!s.review.field.focused);
    leader_sequence(&mut s, ["d", "r"], &mut tx);
    assert!(s.review.field.focused && !s.edit.focused);
    assert_eq!(s.review.field.text, "half a thought");
}

#[test]
fn escape_closes_plugin_dialog_before_panel() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.panel_fullscreen = true;
    s.plugin_dialog = Some(("context:raw".into(), serde_json::Value::Null));
    s.edit.focused = false;
    assert!(press(&mut s, &escape(), &mut tx));
    assert!(s.plugin_dialog.is_none());
    assert_eq!(s.panel, Some(panel));
    assert!(s.panel_fullscreen);
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
    assert!(!s.panel_fullscreen);
}

#[test]
fn task_review_escape_clears_inner_state_then_closes_drawer() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.edit.focused = false;
    assert!(press(&mut s, &text("v"), &mut tx));
    assert_eq!(s.panel, Some(panel));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, Some(panel));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
    assert!(s.edit.focused);
}

#[test]
fn task_review_escape_closes_drawer_when_nothing_inner_is_open() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.panel_fullscreen = true;
    s.edit.focused = false;
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
    assert!(!s.panel_fullscreen);
}

#[test]
fn inner_dialog_wins_over_task_review_escape_state() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.edit.focused = false;
    assert!(press(&mut s, &text("v"), &mut tx));
    s.plugin_dialog = Some(("context:raw".into(), serde_json::Value::Null));
    assert!(press(&mut s, &escape(), &mut tx));
    assert!(s.plugin_dialog.is_none());
    assert_eq!(s.panel, Some(panel));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, Some(panel));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
}

#[test]
fn nav_mode_consumes_escape_before_panel_close() {
    let mut s = app();
    let mut tx = Tx::default();
    s.sessions.push(session("ses_a", "A", "/tmp", 100));
    s.active = Some("ses_a".into());
    s.panel = Some(Panel::Steps);
    s.edit.focused = false;
    s.nav = s.current_item();
    assert!(press(&mut s, &escape(), &mut tx));
    assert!(s.nav.is_none());
    assert_eq!(s.panel, Some(Panel::Steps));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
}

#[test]
fn focused_review_field_and_pickers_own_escape_before_panel_close() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.edit.focused = false;
    s.review.field.focused = true;
    assert!(!on_key_capture(&mut s, &escape(), &mut tx));
    s.review.field.focused = false;

    s.open_tag_picker("", &mut tx);
    assert!(!on_key_capture(&mut s, &escape(), &mut tx));
}
