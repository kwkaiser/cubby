use super::*;
use crate::testing::app;
use rune::{Key, Mods};

fn normal(text: &str, at: usize) -> (Vim, TextEdit) {
    let mut edit = TextEdit::new(text);
    edit.set_caret(at);
    (Vim { mode: Mode::Normal, cursor: chars_before(text, at), ..Vim::default() }, edit)
}

fn keys(vim: &mut Vim, edit: &mut TextEdit, keys: &str) {
    for key in keys.split(' ') {
        match key {
            "Space" => vim.key(edit, " ", false),
            "C-r" => vim.key(edit, "r", true),
            key => vim.key(edit, key, false),
        };
    }
}

fn after(text: &str, at: usize, typed: &str) -> (String, usize) {
    let (mut vim, mut edit) = normal(text, at);
    keys(&mut vim, &mut edit, typed);
    (edit.text.clone(), edit.anchor.min(edit.focus))
}

#[test]
fn motions_move_the_block_cursor() {
    assert_eq!(after("one two three", 0, "2 w").1, 8);
    assert_eq!(after("one two three", 8, "b").1, 4);
    assert_eq!(after("one two", 0, "e").1, 2);
    assert_eq!(after("one\ntwo\nthree", 1, "j j").1, 9);
    assert_eq!(after("  one", 4, "^").1, 2);
    assert_eq!(after("one\ntwo", 0, "G").1, 4);
    assert_eq!(after("one\ntwo", 5, "g g").1, 0);
    assert_eq!(after("a.b.c", 0, "2 f .").1, 3);
    assert_eq!(after("abc", 0, "f z").1, 0);
}

#[test]
fn operators_take_motions_lines_and_words() {
    assert_eq!(after("one two", 0, "d w"), ("two".into(), 0));
    assert_eq!(after("one\ntwo\nthree", 4, "d d"), ("one\nthree".into(), 4));
    assert_eq!(after("one\ntwo", 4, "d d"), ("one".into(), 0));
    assert_eq!(after("one\ntwo\nthree", 0, "2 d d"), ("three".into(), 0));
    assert_eq!(after("a b c d e f g", 0, "2 d 3 w"), ("g".into(), 0));
    assert_eq!(after("a b c d e f g", 0, "3 d i w w x"), ("  c d e f g".into(), 1));
    assert_eq!(after("one two three", 5, "d i w"), ("one  three".into(), 4));
    assert_eq!(after("one two three", 5, "d a w"), ("one three".into(), 4));
    assert_eq!(after("one two", 0, "c w"), (" two".into(), 0));
    assert_eq!(after("ab.cd", 0, "d t ."), (".cd".into(), 0));
    assert_eq!(after("abc", 0, "d f z"), ("abc".into(), 0));
    assert_eq!(after("one\ntwo", 0, "c c"), ("\ntwo".into(), 0));
}

#[test]
fn yank_put_undo_and_redo() {
    assert_eq!(after("one\ntwo", 0, "y y p").0, "one\none\ntwo");
    assert_eq!(after("one\ntwo", 4, "y y p").0, "one\ntwo\ntwo");
    assert_eq!(after("ab", 0, "x p").0, "ba");
    assert_eq!(after("abc", 0, "x x u").0, "bc");
    assert_eq!(after("abc", 0, "x x u u C-r").0, "bc");
}

#[test]
fn edits_count_characters_not_bytes() {
    assert_eq!(after("é🎉x", 0, "l l x").0, "é🎉");
    assert_eq!(after("é🎉x", 0, "l r y").0, "éyx");
    assert_eq!(after("é", 0, "~").0, "É");
}

#[test]
fn visual_modes_select_then_operate() {
    assert_eq!(after("one two", 0, "v e d").0, " two");
    assert_eq!(after("one\ntwo\nthree", 0, "V j d").0, "three");
    let (mut vim, mut edit) = normal("one two", 0);
    keys(&mut vim, &mut edit, "v e");
    assert_eq!((edit.anchor.min(edit.focus), edit.anchor.max(edit.focus)), (0, 3));
    keys(&mut vim, &mut edit, "Escape");
    assert_eq!(vim.mode(), Mode::Normal);
}

#[test]
fn every_key_is_safe_on_empty_text() {
    for key in "h j k l w b e 0 ^ $ G x X D C Y s S p P u ~ J v V o O i a I A Delete".split(' ') {
        after("", 0, key);
        after("\n", 0, key);
        after("\n", 1, key);
        for op in ["d", "c", "y"] {
            after("", 0, &format!("{op} {key}"));
            after("a\n", 2, &format!("{op} {key}"));
        }
    }
}

#[test]
fn an_insert_is_undone_in_one_step() {
    let (mut vim, mut edit) = normal("one", 0);
    keys(&mut vim, &mut edit, "A");
    edit.insert(" two");
    keys(&mut vim, &mut edit, "Escape");
    assert_eq!(edit.text, "one two");
    keys(&mut vim, &mut edit, "u");
    assert_eq!(edit.text, "one");
}

#[test]
fn composer_options_and_disabling() {
    let mut s = app();
    s.cfg.plugins.insert("vim".into(), serde_json::json!({"startInNormal": true}));
    s.start_vim();
    assert_eq!(s.composer_mode.as_deref(), Some("NORMAL"));
    let mut s = app();
    s.cfg.plugins.insert("vim".into(), serde_json::json!({"showInsert": true}));
    s.start_vim();
    assert_eq!(s.composer_mode.as_deref(), Some("INSERT"));
    let mut s = app();
    s.cfg.disabled_plugins.push("vim".into());
    s.start_vim();
    assert!(!s.vim_key(&KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut Tx::default()));
}

#[test]
fn composer_leaves_shortcuts_alone_in_normal_mode() {
    let mut s = app();
    let mut tx = Tx::default();
    s.start_vim();
    s.edit = TextEdit::new("abc");
    assert!(!s.vim_key(&KeyEvent { key: Key::Text("x".into()), mods: Mods::NONE }, &mut tx));
    assert!(s.vim_key(&KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
    assert!(!s.vim_key(&KeyEvent { key: Key::Text("x".into()), mods: Mods { ctrl: true, ..Mods::NONE } }, &mut tx));
    assert!(s.vim_key(&KeyEvent { key: Key::Text("0".into()), mods: Mods::NONE }, &mut tx));
    assert!(s.vim_key(&KeyEvent { key: Key::Text("x".into()), mods: Mods::NONE }, &mut tx));
    assert_eq!(s.edit.text, "bc");
}

#[test]
fn modal_vim_edits_the_directory_prompt() {
    let mut s = app();
    s.start_vim();
    let mut tx = Tx::default();
    s.open_directory_prompt(&mut tx);
    let edit = &mut s.dir_prompt.as_mut().expect("directory prompt").edit;
    *edit = TextEdit::new("notes");
    edit.focused = true;
    edit.set_caret(edit.text.len());
    assert!(modal_key(&mut s, "dir-path", &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
    assert_eq!(s.modal_vim["dir-path"].mode(), Mode::Normal);
    assert!(modal_key(&mut s, "dir-path", &KeyEvent { key: Key::Text("x".into()), mods: Mods::NONE }, &mut tx));
    assert_eq!(s.dir_prompt.as_ref().expect("directory prompt").edit.text, "note");
    assert!(!modal_key(&mut s, "dir-path", &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
    assert!(modal_key(&mut s, "dir-path", &KeyEvent { key: Key::Text("i".into()), mods: Mods::NONE }, &mut tx));
    assert!(!modal_key(&mut s, "dir-path", &KeyEvent { key: Key::Text("s".into()), mods: Mods::NONE }, &mut tx));
}

#[test]
fn modal_vim_edits_the_model_picker_search() {
    use opencode_pickers::{Kind, PickerHost as _};
    let mut s = app();
    s.start_vim();
    let mut tx = Tx::default();
    s.open_picker(Kind::Model);
    *s.pickers.search = TextEdit::new("claude");
    s.pickers.search.focused = true;
    assert!(modal_key(&mut s, "picker-search", &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
    assert_eq!(s.modal_vim["picker-search"].mode(), Mode::Normal);
    assert!(modal_key(&mut s, "picker-search", &KeyEvent { key: Key::Text("x".into()), mods: Mods::NONE }, &mut tx));
    assert_eq!(s.pickers.search.text, "claud");
    assert!(!modal_key(&mut s, "picker-search", &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
}

#[test]
fn modal_vim_edits_the_question_custom_answer() {
    use opencode_kit::model::parse_form;
    let mut s = app();
    s.start_vim();
    s.sessions.push(crate::testing::session("ses_a", "A", "/tmp", 100));
    s.active = Some("ses_a".into());
    s.pending.push(parse_form(&serde_json::json!({
        "id": "frm_1",
        "sessionID": "ses_a",
        "fields": [{
            "key": "pick",
            "type": "text",
            "title": "Pick one",
            "custom": true,
            "options": [{"value": "a", "label": "A"}]
        }]
    })).expect("form"));
    let mut tx = Tx::default();
    session_view::dock::question::type_text(&mut s, "mine");
    assert!(modal_key(&mut s, "q-input", &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
    assert_eq!(s.modal_vim["q-input:frm_1/pick"].mode(), Mode::Normal);
    assert!(modal_key(&mut s, "q-input", &KeyEvent { key: Key::Text("x".into()), mods: Mods::NONE }, &mut tx));
    assert_eq!(s.dock.typed["frm_1/pick"].text, "min");
    assert!(s.dock.custom_on("frm_1/pick"));
    assert!(!modal_key(&mut s, "q-input", &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
}
