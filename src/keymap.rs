use std::collections::HashMap;
use std::fmt::Write as _;

use rune::{Chord, ChordKey, ChordMod, KeyEvent, KeyPlatform};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    Global,
    Leader,
    Nav,
    Dialog,
    Picker,
    Filter,
}

impl Scope {
    pub const ALL: [Scope; 6] = [Scope::Global, Scope::Leader, Scope::Nav, Scope::Dialog, Scope::Picker, Scope::Filter];

    pub fn id(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Leader => "leader",
            Scope::Nav => "nav",
            Scope::Dialog => "dialog",
            Scope::Picker => "picker",
            Scope::Filter => "filter",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Scope::Global => "Global",
            Scope::Leader => "Leader",
            Scope::Nav => "Navigation mode",
            Scope::Dialog => "Dialogs",
            Scope::Picker => "Tags / workspaces",
            Scope::Filter => "Sidebar filter",
        }
    }

    fn sequences(self) -> bool {
        self == Scope::Leader
    }
}

pub struct Action {
    pub scope: Scope,
    pub id: &'static str,
    pub keys: &'static [&'static str],
    pub what: &'static str,
}

const fn act(scope: Scope, id: &'static str, keys: &'static [&'static str], what: &'static str) -> Action {
    Action { scope, id, keys, what }
}

use Scope::{Dialog, Filter, Global, Leader, Nav, Picker};

pub const ACTIONS: &[Action] = &[
    act(Global, "leader", &["ctrl+a"], "leader"),
    act(Global, "new-session", &["mod+n"], "new session"),
    act(Global, "review", &["mod+shift+r"], "review panel"),
    act(Leader, "navigate", &["w"], "navigation mode"),
    act(Leader, "new-session", &["n"], "new session"),
    act(Leader, "workspace", &["c"], "workspace"),
    act(Leader, "new-session-in-directory", &["C"], "new session in directory"),
    act(Leader, "tags", &["t"], "tags"),
    act(Leader, "toggle-archived", &["h"], "show / hide archived"),
    act(Leader, "archive", &["H"], "archive / restore session"),
    act(Leader, "delete", &["x"], "delete session (twice)"),
    act(Leader, "tab-1", &["1"], "chat tab"),
    act(Leader, "tab-2", &["2"], "terminal tab 2"),
    act(Leader, "tab-3", &["3"], "terminal tab 3"),
    act(Leader, "tab-4", &["4"], "terminal tab 4"),
    act(Leader, "tab-5", &["5"], "terminal tab 5"),
    act(Leader, "tab-6", &["6"], "terminal tab 6"),
    act(Leader, "tab-7", &["7"], "terminal tab 7"),
    act(Leader, "tab-8", &["8"], "terminal tab 8"),
    act(Leader, "tab-9", &["9"], "terminal tab 9"),
    act(Leader, "tab-10", &["0"], "terminal tab 10"),
    act(Leader, "close-tab", &["q"], "close terminal tab"),
    act(Leader, "rename-tab", &["r w"], "rename tab"),
    act(Leader, "rename-workspace", &["r s"], "rename workspace"),
    act(Leader, "steps", &["s"], "steps panel"),
    act(Leader, "cycle-detail", &["d"], "cycle timeline detail"),
    act(Leader, "sidebar", &["b b"], "toggle sidebar"),
    act(Leader, "tag-filter", &["b t"], "sidebar tag filter"),
    act(Leader, "connect", &["i"], "connect a provider"),
    act(Leader, "pair", &["p"], "pair a device"),
    act(Leader, "servers", &["o"], "servers"),
    act(Leader, "send-leader", &["ctrl+a"], "send the leader to the terminal"),
    act(Leader, "help", &["?"], "this list"),
    act(Nav, "down", &["j", "down"], "move down"),
    act(Nav, "up", &["k", "up"], "move up"),
    act(Nav, "move-down", &["J"], "reorder down / next workspace"),
    act(Nav, "move-up", &["K"], "reorder up / previous workspace"),
    act(Nav, "first", &["g"], "first"),
    act(Nav, "last", &["G"], "last"),
    act(Nav, "fold", &["h", "left"], "fold / parent"),
    act(Nav, "unfold", &["l", "right"], "unfold / open"),
    act(Nav, "open", &["enter", "o"], "open"),
    act(Nav, "new-session", &["n"], "new session here"),
    act(Nav, "tags", &["t"], "tags"),
    act(Nav, "workspace", &["c"], "workspace"),
    act(Nav, "yank", &["y"], "yank"),
    act(Nav, "put", &["p"], "put under"),
    act(Nav, "remove", &["d"], "archive session (twice)"),
    act(Nav, "restore", &["u"], "restore archived"),
    act(Nav, "delete", &["D"], "delete session (twice)"),
    act(Nav, "leave", &["q", "escape"], "leave"),
    act(Dialog, "down", &["down", "ctrl+n", "ctrl+j"], "move down"),
    act(Dialog, "up", &["up", "ctrl+p", "ctrl+k"], "move up"),
    act(Dialog, "confirm", &["enter"], "confirm"),
    act(Dialog, "complete", &["tab"], "complete a path"),
    act(Dialog, "forget-server", &["ctrl+d"], "forget a server"),
    act(Dialog, "close", &["escape"], "close"),
    act(Picker, "mark", &["tab"], "mark / unmark"),
    act(Picker, "apply", &["enter"], "apply marked tags"),
    act(Picker, "create", &["mod+enter", "ctrl+enter"], "create typed tag + apply"),
    act(Picker, "delete", &["ctrl+x"], "delete tag everywhere (twice)"),
    act(Filter, "toggle", &["tab"], "toggle tag"),
    act(Filter, "clear", &["ctrl+c"], "clear filter"),
    act(Filter, "close", &["escape", "enter"], "close"),
];

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Spec {
    One(String),
    Many(Vec<String>),
}

impl Spec {
    fn items(&self) -> Vec<&str> {
        match self {
            Spec::One(s) => vec![s.as_str()],
            Spec::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

pub type Overrides = HashMap<String, HashMap<String, Spec>>;

type Seq = Vec<Chord>;

pub enum Walk {
    Done(&'static str),
    Prefix,
    Miss,
}

#[derive(Default)]
pub struct Keymap {
    binds: Vec<Vec<Seq>>,
}

fn stroke(token: &str) -> Result<Chord, String> {
    let last = token.rsplit('+').next().unwrap_or(token);
    let upper = last.len() == 1 && last.chars().all(|c| c.is_ascii_uppercase());
    let chord = Chord::parse(token).map_err(|e| e.to_string())?;
    Ok(if upper && !chord.has(ChordMod::Shift) { chord.with(ChordMod::Shift) } else { chord })
}

fn sequence(spec: &str) -> Result<Seq, String> {
    spec.split_whitespace().map(stroke).collect()
}

fn parse(scope: Scope, specs: &[&str]) -> Result<Vec<Seq>, String> {
    let mut out = Vec::new();
    for spec in specs {
        let spec = spec.trim();
        if spec.is_empty() || spec.eq_ignore_ascii_case("none") {
            continue;
        }
        let seq = sequence(spec).map_err(|e| format!("“{spec}”: {e}"))?;
        if seq.len() > 1 && !scope.sequences() {
            return Err(format!("“{spec}”: only leader keys can be sequences"));
        }
        out.push(seq);
    }
    Ok(out)
}

impl Keymap {
    pub fn new(over: &Overrides) -> (Self, Vec<String>) {
        let mut errors = Vec::new();
        let mut binds: Vec<Vec<Seq>> = ACTIONS.iter().map(|a| parse(a.scope, a.keys).expect("default keys parse")).collect();
        for (scope_id, actions) in over {
            let Some(scope) = Scope::ALL.into_iter().find(|s| s.id() == scope_id) else {
                errors.push(format!("keys.{scope_id}: unknown section"));
                continue;
            };
            for (id, spec) in actions {
                let Some(at) = ACTIONS.iter().position(|a| a.scope == scope && a.id == id) else {
                    errors.push(format!("keys.{scope_id}.{id}: unknown action"));
                    continue;
                };
                match parse(scope, &spec.items()) {
                    Ok(seqs) => binds[at] = seqs,
                    Err(e) => errors.push(format!("keys.{scope_id}.{id}: {e}")),
                }
            }
        }
        let explicit = |scope: &str, id: &str| over.get(scope).is_some_and(|a| a.contains_key(id));
        if explicit("global", "leader") && !explicit("leader", "send-leader") {
            let at = |scope, id| ACTIONS.iter().position(|a| a.scope == scope && a.id == id).expect("action");
            binds[at(Leader, "send-leader")] = binds[at(Global, "leader")].clone();
        }
        let map = Self { binds };
        errors.extend(map.conflicts());
        (map, errors)
    }

    fn conflicts(&self) -> Vec<String> {
        let mut out = Vec::new();
        for scope in Scope::ALL {
            let acts: Vec<&Action> = ACTIONS.iter().filter(|a| a.scope == scope).collect();
            for (i, a) in acts.iter().enumerate() {
                for b in &acts[i + 1..] {
                    let clash = self.seqs(scope, a.id).iter().find(|x| self.seqs(scope, b.id).contains(x));
                    if let Some(seq) = clash {
                        out.push(format!("keys.{}: {} and {} are both bound to {}", scope.id(), a.id, b.id, label_seq(seq)));
                    }
                }
            }
        }
        out
    }

    fn seqs(&self, scope: Scope, id: &str) -> &[Seq] {
        ACTIONS.iter().position(|a| a.scope == scope && a.id == id).and_then(|i| self.binds.get(i)).map_or(&[], Vec::as_slice)
    }

    fn actions(scope: Scope) -> impl Iterator<Item = &'static Action> {
        ACTIONS.iter().filter(move |a| a.scope == scope)
    }

    pub fn hit(&self, scope: Scope, id: &str, ev: &KeyEvent) -> bool {
        self.seqs(scope, id).iter().any(|s| s.len() == 1 && s[0].matches(ev))
    }

    pub fn find(&self, scope: Scope, ev: &KeyEvent) -> Option<&'static str> {
        Self::actions(scope).find(|a| self.hit(scope, a.id, ev)).map(|a| a.id)
    }

    fn candidates(&self, scope: Scope, typed: &[KeyEvent]) -> Vec<(&'static Action, &Seq)> {
        let mut out = Vec::new();
        for a in Self::actions(scope) {
            for s in self.seqs(scope, a.id) {
                if s.len() >= typed.len() && s.iter().zip(typed).all(|(c, ev)| c.matches(ev)) {
                    out.push((a, s));
                }
            }
        }
        out
    }

    pub fn walk(&self, scope: Scope, typed: &[KeyEvent]) -> Walk {
        let mut prefix = false;
        for (a, s) in self.candidates(scope, typed) {
            if s.len() == typed.len() {
                return Walk::Done(a.id);
            }
            prefix = true;
        }
        if prefix { Walk::Prefix } else { Walk::Miss }
    }

    pub fn typed_label(&self, scope: Scope, typed: &[KeyEvent]) -> String {
        self.candidates(scope, typed).first().map(|(_, s)| label_seq(&s[..typed.len()])).unwrap_or_default()
    }

    pub fn continuations(&self, scope: Scope, typed: &[KeyEvent]) -> Vec<(String, &'static str)> {
        let mut out: Vec<(String, &'static str)> = Vec::new();
        for (a, s) in self.candidates(scope, typed) {
            let Some(next) = s.get(typed.len()) else { continue };
            let what = if s.len() == typed.len() + 1 { a.what } else { "…" };
            let key = label(next);
            if !out.iter().any(|(k, _)| *k == key) {
                out.push((key, what));
            }
        }
        out
    }

    pub fn label(&self, scope: Scope, id: &str) -> String {
        self.seqs(scope, id).first().map(|s| label_seq(s)).unwrap_or_default()
    }

    pub fn labels(&self, scope: Scope, id: &str) -> String {
        self.seqs(scope, id).iter().map(|s| label_seq(s)).collect::<Vec<_>>().join(" / ")
    }

    pub fn leader(&self, id: &str) -> String {
        format!("{} {}", self.label(Global, "leader"), self.label(Leader, id))
    }
}

pub fn label(c: &Chord) -> String {
    let mac = KeyPlatform::current() == KeyPlatform::Mac;
    let key = c.key();
    let letter = matches!(key, ChordKey::Char(ch) if ch.is_ascii_alphabetic());
    let mut out = String::new();
    for m in c.mods_on(KeyPlatform::current()) {
        out.push_str(match m {
            ChordMod::Ctrl => "C-",
            ChordMod::Primary if mac => "⌘",
            ChordMod::Primary => "C-",
            ChordMod::Alt => "M-",
            ChordMod::Shift if letter => "",
            ChordMod::Shift => "S-",
            ChordMod::Super => "super-",
            ChordMod::Hyper => "H-",
        });
    }
    let shifted = c.has(ChordMod::Shift);
    match key {
        ChordKey::Char(' ') => out.push_str("space"),
        ChordKey::Char(ch) if shifted && letter => out.push(ch.to_ascii_uppercase()),
        ChordKey::Char(ch) => out.push(ch),
        ChordKey::Enter => out.push('⏎'),
        ChordKey::Tab => out.push_str("tab"),
        ChordKey::Escape => out.push_str("esc"),
        ChordKey::Backspace => out.push('⌫'),
        ChordKey::Delete => out.push_str("del"),
        ChordKey::Up => out.push('↑'),
        ChordKey::Down => out.push('↓'),
        ChordKey::Left => out.push('←'),
        ChordKey::Right => out.push('→'),
        ChordKey::Home => out.push_str("home"),
        ChordKey::End => out.push_str("end"),
        ChordKey::PageUp => out.push_str("pgup"),
        ChordKey::PageDown => out.push_str("pgdn"),
        ChordKey::Function(n) => {
            let _ = write!(out, "F{n}");
        }
        _ => {
            let _ = write!(out, "{}", Chord::new(key));
        }
    }
    out
}

pub fn label_seq(s: &[Chord]) -> String {
    s.iter().map(label).collect::<Vec<_>>().join(" ")
}

pub fn defaults_toml() -> String {
    let mut out = String::new();
    for scope in Scope::ALL {
        let _ = writeln!(out, "[keys.{}]", scope.id());
        for a in Keymap::actions(scope) {
            let keys = a.keys.iter().map(|k| format!("{k:?}")).collect::<Vec<_>>().join(", ");
            let value = if a.keys.len() == 1 { keys } else { format!("[{keys}]") };
            let _ = writeln!(out, "{:<26} = {value:<36} # {}", a.id, a.what);
        }
        out.push('\n');
    }
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use rune::{Key, Mods};

    use super::*;

    fn text(t: &str, shift: bool) -> KeyEvent {
        KeyEvent { key: Key::Text(t.into()), mods: Mods { shift, ..Mods::NONE } }
    }

    fn ctrl(t: &str) -> KeyEvent {
        KeyEvent { key: Key::Text(t.into()), mods: Mods { ctrl: true, cmd: KeyPlatform::current() != KeyPlatform::Mac, ..Mods::NONE } }
    }

    fn overrides(toml: &str) -> Overrides {
        #[derive(Deserialize)]
        struct File {
            keys: Overrides,
        }
        toml::from_str::<File>(toml).expect("toml").keys
    }

    #[test]
    fn defaults_have_no_errors() {
        let (_, errors) = Keymap::new(&Overrides::new());
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn uppercase_needs_shift() {
        let (k, _) = Keymap::new(&Overrides::new());
        assert_eq!(k.find(Scope::Nav, &text("J", true)), Some("move-down"));
        assert_eq!(k.find(Scope::Nav, &text("j", false)), Some("down"));
        assert_eq!(k.find(Scope::Leader, &text("?", true)), Some("help"));
    }

    #[test]
    fn leader_sequences() {
        let (k, _) = Keymap::new(&Overrides::new());
        assert!(k.hit(Scope::Global, "leader", &ctrl("a")));
        assert!(matches!(k.walk(Scope::Leader, &[text("b", false)]), Walk::Prefix));
        assert!(matches!(k.walk(Scope::Leader, &[text("b", false), text("t", false)]), Walk::Done("tag-filter")));
        assert!(matches!(k.walk(Scope::Leader, &[text("b", false), text("z", false)]), Walk::Miss));
        let next = k.continuations(Scope::Leader, &[text("r", false)]);
        assert_eq!(next, vec![("w".to_owned(), "rename tab"), ("s".to_owned(), "rename workspace")]);
    }

    #[test]
    fn overrides_replace_defaults() {
        let (k, errors) = Keymap::new(&overrides(
            r#"
            [keys.global]
            leader = "ctrl+b"
            [keys.nav]
            down = ["n", "down"]
            new-session = "none"
            [keys.leader]
            sidebar = "e"
            "#,
        ));
        assert!(errors.is_empty(), "{errors:?}");
        assert!(k.hit(Scope::Global, "leader", &ctrl("b")));
        assert!(!k.hit(Scope::Global, "leader", &ctrl("a")));
        assert_eq!(k.find(Scope::Nav, &text("n", false)), Some("down"));
        assert_eq!(k.find(Scope::Nav, &text("j", false)), None);
        assert!(matches!(k.walk(Scope::Leader, &[text("e", false)]), Walk::Done("sidebar")));
        assert!(matches!(k.walk(Scope::Leader, &[ctrl("b")]), Walk::Done("send-leader")));
        assert_eq!(k.label(Scope::Nav, "new-session"), "");
    }

    #[test]
    fn bad_config_is_reported() {
        let (_, errors) = Keymap::new(&overrides(
            r#"
            [keys.nope]
            x = "a"
            [keys.nav]
            fly = "f"
            down = "k"
            first = "g g"
            last = "ctrl+nonsense"
            "#,
        ));
        let joined = errors.join("\n");
        assert!(joined.contains("keys.nope: unknown section"), "{joined}");
        assert!(joined.contains("keys.nav.fly: unknown action"), "{joined}");
        assert!(joined.contains("keys.nav.first"), "{joined}");
        assert!(joined.contains("keys.nav.last"), "{joined}");
        assert!(joined.contains("down and up are both bound to k"), "{joined}");
    }

    #[test]
    fn defaults_round_trip() {
        let text = defaults_toml();
        let (_, errors) = Keymap::new(&overrides(&text));
        assert!(errors.is_empty(), "{errors:?}");
    }
}
