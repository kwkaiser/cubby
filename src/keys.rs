use opencode_ui::widgets::LABEL;
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use session_view::palette::Pal;

use crate::app::App;
use crate::config::Remove;

pub enum Target {
    Choose,
    Session(String),
    Tab { sid: String, id: String, number: u8 },
    Workspace(String),
}

pub struct Rename {
    pub target: Target,
    pub edit: TextEdit,
}

type Group = (&'static str, &'static [(&'static str, &'static str)]);

const LEADER: Group = ("Leader (C-a, then)", &[
    ("w", "navigation mode"),
    ("n", "new session"),
    ("c", "workspace"),
    ("C", "new session in directory"),
    ("t", "tags"),
    ("h", "show / hide archived"),
    ("H", "archive / restore session"),
    ("x ×2", "delete session"),
    ("1", "chat tab"),
    ("2 … 0", "terminal tab"),
    ("q", "close terminal tab"),
    ("r w / r s", "rename tab / workspace"),
    ("s", "steps panel"),
    ("d", "cycle timeline detail"),
    ("b b", "toggle sidebar"),
    ("b t", "sidebar tag filter"),
    ("i", "connect a provider"),
    ("p", "pair a device"),
    ("o", "servers"),
    ("C-a", "send C-a to the terminal"),
    ("?", "this list"),
]);

const TAGS: Group = ("Tags (C-a t) / workspaces (C-a c)", &[
    ("tab", "mark / unmark"),
    ("⏎", "apply marked tags"),
    ("ctrl-⏎", "create typed tag + apply"),
    ("ctrl-x ×2", "delete tag everywhere"),
    ("key=value", "one value per key"),
    ("filter: tab", "toggle tag"),
    ("filter: ctrl-c", "clear filter"),
    ("esc", "close"),
]);

const DIALOGS: Group = ("Dialogs", &[
    ("↑ ↓ / ctrl-n p", "move"),
    ("tab", "complete a path"),
    ("ctrl-d", "forget a server"),
    ("esc", "close"),
]);

const COMPOSER: Group = ("Composer", &[("/", "commands"), ("@", "mention a file or agent"), ("⏎", "send"), ("shift-⏎", "new line")]);

fn nav(remove: Remove) -> Group {
    match remove {
        Remove::Archive => ("Navigation mode", &[
            ("j / k", "move"),
            ("J / K", "reorder / change workspace"),
            ("g / G", "first / last"),
            ("h / l", "fold / unfold"),
            ("⏎ / o", "open"),
            ("n", "new session here"),
            ("t / c", "tags / workspace"),
            ("y / p", "yank / put under"),
            ("d d", "archive session"),
            ("u", "restore archived"),
            ("D D", "delete session"),
            ("q / esc", "leave"),
        ]),
        Remove::Delete => ("Navigation mode", &[
            ("j / k", "move"),
            ("J / K", "reorder / change workspace"),
            ("g / G", "first / last"),
            ("h / l", "fold / unfold"),
            ("⏎ / o", "open"),
            ("n", "new session here"),
            ("t / c", "tags / workspace"),
            ("y / p", "yank / put under"),
            ("d d / D D", "delete session"),
            ("u", "restore archived"),
            ("q / esc", "leave"),
        ]),
    }
}

impl App {
    pub fn toggle_help(&mut self, tx: &mut Tx) {
        self.help = !self.help;
        tx.animated();
    }

    pub fn close_help(&mut self, tx: &mut Tx) {
        self.help = false;
        tx.animated();
    }

    pub fn open_rename(&mut self, tx: &mut Tx) {
        self.rename = Some(Rename { target: Target::Choose, edit: TextEdit::new("") });
        self.nav = None;
        tx.animated();
    }

    pub fn close_rename(&mut self, tx: &mut Tx) {
        self.rename = None;
        if crate::term::shown(self).is_some() {
            tx.focus(opencode_feature_terminal_surface::grid::SCREEN_KEY, tx.focus_visible());
        } else {
            self.edit.focused = true;
            tx.focus("prompt", tx.focus_visible());
        }
        tx.animated();
    }

    fn rename_target(&self, pick: &str) -> Option<(Target, String)> {
        match pick {
            "w" => {
                if let Some((sid, id)) = crate::term::shown(self) {
                    let tab = crate::term::tabs(self, sid).into_iter().find(|t| t.id == id)?;
                    let current = match tab.title.split_once(':') {
                        Some((_, name)) => name.to_owned(),
                        None if tab.title.parse::<u8>().is_ok() => String::new(),
                        None => tab.title.clone(),
                    };
                    return Some((Target::Tab { sid: sid.to_owned(), id: id.to_owned(), number: tab.number }, current));
                }
                let sid = self.active.clone().filter(|id| self.session(id).is_some())?;
                let title = self.session(&sid).map(|i| i.title.to_string()).unwrap_or_default();
                Some((Target::Session(sid), title))
            }
            "s" => {
                let name = match &self.nav {
                    Some(crate::workspace::Item::Workspace(w)) => w.clone(),
                    Some(crate::workspace::Item::Session(id)) => self.workspace_of(id),
                    None => self.current_workspace(),
                };
                (!name.is_empty()).then(|| (Target::Workspace(name.clone()), name))
            }
            _ => None,
        }
    }

    pub fn rename_choose(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(r) = &self.rename else { return false };
        if !matches!(r.target, Target::Choose) {
            return false;
        }
        if matches!(ev.key, Key::Modifier { .. }) {
            return true;
        }
        let pick = match &ev.key {
            Key::Text(t) if !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt => t.clone(),
            _ => String::new(),
        };
        match self.rename_target(&pick) {
            Some((target, current)) => {
                let mut edit = TextEdit::new(&current);
                edit.focused = true;
                edit.set_caret(current.len());
                self.rename = Some(Rename { target, edit });
                self.edit.focused = false;
                tx.focus("rename-field", tx.focus_visible());
                tx.animated();
            }
            None => {
                match pick.as_str() {
                    "w" => self.status = Some("Nothing to rename yet".into()),
                    "s" => self.status = Some("This session isn't in a workspace".into()),
                    _ => {}
                }
                self.close_rename(tx);
            }
        }
        true
    }

    pub fn rename_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        match ev.key {
            Key::Escape => self.close_rename(tx),
            Key::Enter => self.submit_rename(tx),
            _ => return false,
        }
        true
    }

    fn submit_rename(&mut self, tx: &mut Tx) {
        let Some(r) = self.rename.take() else { return };
        let name = r.edit.text.trim().to_owned();
        let srv = self.link().map(|l| l.server.clone());
        match r.target {
            Target::Choose => {}
            Target::Workspace(old) => {
                let (from, to) = (crate::tags::workspace(&old), crate::tags::workspace(&name));
                if name.is_empty() || name == old {
                } else if name.chars().any(char::is_whitespace) {
                    self.status = Some("Workspace names can't contain spaces".into());
                } else if self.tags.defined.contains(&to) {
                    self.status = Some(format!("{to} already exists"));
                } else {
                    self.tags.define(&from);
                    self.tags.rename(&from, &to);
                    if self.draft_workspace.as_deref() == Some(old.as_str()) {
                        self.draft_workspace = Some(name.clone());
                    }
                    if let Some(crate::workspace::Item::Workspace(w)) = &mut self.nav
                        && *w == old
                    {
                        *w = name.clone();
                    }
                    self.save_tags();
                }
            }
            Target::Tab { sid, id, number } => {
                let title = if name.is_empty() { number.to_string() } else { format!("{number}:{name}") };
                let wk = opencode_feature_terminal_surface::terminal_workspace_key_for_session(self, &sid);
                if let Some(t) = self.terms.pane.workspaces.get_mut(&wk).and_then(|w| w.tabs.iter_mut().find(|t| t.id == id)) {
                    t.title = title.clone();
                    t.custom_title = true;
                }
                if let Some(srv) = srv {
                    let _ = opencode_kit::async_task::spawn_async("wyrda-terminal-name", async move {
                        let _ = srv.terminal_rename(&id, Some(&title)).await;
                    });
                }
            }
            Target::Session(sid) => {
                if name.is_empty() {
                    self.close_rename(tx);
                    return;
                }
                if let Some(info) = self.sessions.iter_mut().find(|i| i.id.as_ref() as &str == sid) {
                    info.title = name.clone().into();
                }
                if let Some(srv) = srv {
                    let _ = opencode_kit::async_task::spawn_async("wyrda-session-name", async move {
                        let _ = srv.rename_session(&sid, &name).await;
                    });
                }
            }
        }
        self.close_rename(tx);
    }
}

fn binding(p: &Pal, key: &str, what: &str) -> El {
    row()
        .w_full()
        .h(22.0)
        .gap(10.0)
        .center_y()
        .child(row().w(110.0).child(text(key.to_owned()).font(opencode_ui::style::CODE).color(p.accent).max_lines(1)))
        .child(text(what.to_owned()).font(LABEL).color(p.muted).max_lines(1).shrink().min_w(0.0))
}

fn group(p: &Pal, (title, keys): Group) -> El {
    col()
        .w_full()
        .gap(2.0)
        .child(text(title).font(LABEL).color(p.text).pb(4.0))
        .children(keys.iter().map(|(k, w)| binding(p, k, w)))
}

fn help_card(s: &App, p: &Pal) -> El {
    let left = col().w(320.0).gap(18.0).child(group(p, LEADER));
    let right = col().w(320.0).gap(18.0).child(group(p, nav(s.cfg.remove))).child(group(p, TAGS));
    let third = col().w(300.0).gap(18.0).child(group(p, COMPOSER)).child(group(p, DIALOGS));
    col()
        .key("help-body")
        .px(20.0)
        .py(16.0)
        .gap(14.0)
        .child(text("Keybindings").font(opencode_ui::dialog::TITLE).color(p.text))
        .child(row().gap(28.0).child(left).child(right).child(third))
}

fn rename_card(p: &Pal, r: &Rename) -> El {
    let body = col().key("rename-body").w(420.0).px(16.0).py(14.0).gap(12.0);
    match &r.target {
        Target::Choose => body
            .child(text("Rename").font(opencode_ui::dialog::TITLE).color(p.text))
            .child(col().w_full().gap(2.0).child(binding(p, "w", "tab")).child(binding(p, "s", "workspace"))),
        target => {
            let title = match target {
                Target::Tab { number, .. } => format!("Tab {number}"),
                Target::Session(_) => "Session".to_owned(),
                Target::Workspace(name) => format!("Workspace {name}"),
                Target::Choose => String::new(),
            };
            let placeholder = match target {
                Target::Workspace(name) => name.clone(),
                Target::Tab { .. } => "terminal".to_owned(),
                _ => "Untitled".to_owned(),
            };
            let field = opencode_ui::popover::search_field(p, "rename-field", &r.edit, &placeholder)
                .on_edit(|s: &mut App| &mut s.rename.as_mut().expect("rename").edit)
                .on_input_key(|s: &mut App, ev, tx| s.rename_key(ev, tx));
            body.child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
                .child(row().key("rename-input").w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(el().grow(1.0).child(field)))
        }
    }
}

pub fn overlays(s: &App, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(r) = &s.rename {
        out.extend(crate::ui::dialog("rename", p, rename_card(p, r), Some(120.0), App::close_rename));
    }
    if s.help {
        out.extend(crate::ui::dialog("help", p, help_card(s, p), Some(72.0), App::close_help));
    }
    out
}
