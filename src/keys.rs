use opencode_ui::widgets::LABEL;
use rune::{El, KeyEvent, TextEdit, Tx, col, el, row, text};
use session_view::palette::Pal;

use crate::app::App;
use crate::config::Remove;
use crate::keymap::{ACTIONS, Scope};

pub enum Target {
    Session(String),
    Tab { sid: String, id: String, number: u8 },
    Workspace(String),
}

#[derive(Clone, Copy)]
pub enum Pick {
    Tab,
    Workspace,
}

pub struct Rename {
    pub target: Target,
    pub edit: TextEdit,
}

const COMPOSER: &[(&str, &str)] = &[("/", "commands"), ("@", "mention a file or agent"), ("⏎", "send"), ("S-⏎", "new line")];

impl App {
    pub fn toggle_help(&mut self, tx: &mut Tx) {
        self.help = !self.help;
        tx.animated();
    }

    pub fn close_help(&mut self, tx: &mut Tx) {
        self.help = false;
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

    fn rename_target(&self, pick: Pick) -> Option<(Target, String)> {
        match pick {
            Pick::Tab => {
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
            Pick::Workspace => {
                let name = match &self.nav {
                    Some(crate::workspace::Item::Workspace(w)) => w.clone(),
                    Some(crate::workspace::Item::Session(id)) => self.workspace_of(id),
                    None => self.current_workspace(),
                };
                (!name.is_empty()).then(|| (Target::Workspace(name.clone()), name))
            }
        }
    }

    pub fn open_rename(&mut self, pick: Pick, tx: &mut Tx) {
        self.nav = None;
        match self.rename_target(pick) {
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
                self.status = Some(match pick {
                    Pick::Tab => "Nothing to rename yet".into(),
                    Pick::Workspace => "This session isn't in a workspace".into(),
                });
                self.close_rename(tx);
            }
        }
    }

    pub fn rename_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.keys.hit(Scope::Dialog, "close", ev) {
            self.close_rename(tx);
        } else if self.keys.hit(Scope::Dialog, "confirm", ev) {
            self.submit_rename(tx);
        } else {
            return false;
        }
        true
    }

    fn submit_rename(&mut self, tx: &mut Tx) {
        let Some(r) = self.rename.take() else { return };
        let name = r.edit.text.trim().to_owned();
        let srv = self.link().map(|l| l.server.clone());
        match r.target {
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

fn group(p: &Pal, title: &str, rows: Vec<(String, String)>) -> El {
    col()
        .w_full()
        .gap(2.0)
        .child(text(title.to_owned()).font(LABEL).color(p.text).pb(4.0))
        .children(rows.iter().map(|(k, w)| binding(p, k, w)))
}

fn rows(s: &App, scope: Scope) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut tabs = Vec::new();
    for a in ACTIONS.iter().filter(|a| a.scope == scope) {
        let keys = s.keys.labels(scope, a.id);
        if keys.is_empty() {
            continue;
        }
        if a.id.starts_with("tab-") && a.id != "tab-1" {
            if tabs.is_empty() {
                out.push((String::new(), "terminal tab".to_owned()));
            }
            tabs.push(s.keys.label(scope, a.id));
            continue;
        }
        let what = match (scope, a.id, s.cfg.remove) {
            (Scope::Nav, "remove", Remove::Delete) => "delete session (twice)",
            _ => a.what,
        };
        out.push((keys, what.to_owned()));
    }
    if let Some(row) = out.iter_mut().find(|(k, _)| k.is_empty()) {
        row.0 = match tabs.as_slice() {
            [first, _, .., last] => format!("{first} … {last}"),
            many => many.join(" / "),
        };
    }
    out
}

fn help_card(s: &App, p: &Pal) -> El {
    let leader = format!("Leader ({}, then)", s.keys.label(Scope::Global, "leader"));
    let composer = COMPOSER.iter().map(|(k, w)| ((*k).to_owned(), (*w).to_owned())).collect();
    let left = col().w(320.0).gap(18.0).child(group(p, &leader, rows(s, Scope::Leader)));
    let right = col()
        .w(340.0)
        .gap(18.0)
        .child(group(p, Scope::Nav.title(), rows(s, Scope::Nav)))
        .child(group(p, Scope::Global.title(), rows(s, Scope::Global)));
    let third = col()
        .w(340.0)
        .gap(18.0)
        .child(group(p, Scope::Picker.title(), rows(s, Scope::Picker)))
        .child(group(p, Scope::Filter.title(), rows(s, Scope::Filter)))
        .child(group(p, Scope::Dialog.title(), rows(s, Scope::Dialog)))
        .child(group(p, "Composer", composer));
    col()
        .key("help-body")
        .px(20.0)
        .py(16.0)
        .gap(14.0)
        .child(text("Keybindings").font(opencode_ui::dialog::TITLE).color(p.text))
        .child(row().gap(28.0).child(left).child(right).child(third))
}

fn pending_card(s: &App, p: &Pal) -> El {
    let title = format!("{} {}", s.keys.label(Scope::Global, "leader"), s.keys.typed_label(Scope::Leader, &s.strokes));
    let next = s.keys.continuations(Scope::Leader, &s.strokes);
    col()
        .key("pending-body")
        .w(320.0)
        .px(16.0)
        .py(14.0)
        .gap(12.0)
        .child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
        .child(col().w_full().gap(2.0).children(next.iter().map(|(k, w)| binding(p, k, w))))
}

fn rename_card(p: &Pal, r: &Rename) -> El {
    let body = col().key("rename-body").w(420.0).px(16.0).py(14.0).gap(12.0);
    let title = match &r.target {
        Target::Tab { number, .. } => format!("Tab {number}"),
        Target::Session(_) => "Session".to_owned(),
        Target::Workspace(name) => format!("Workspace {name}"),
    };
    let placeholder = match &r.target {
        Target::Workspace(name) => name.clone(),
        Target::Tab { .. } => "terminal".to_owned(),
        Target::Session(_) => "Untitled".to_owned(),
    };
    let field = opencode_ui::popover::search_field(p, "rename-field", &r.edit, &placeholder)
        .on_edit(|s: &mut App| &mut s.rename.as_mut().expect("rename").edit)
        .on_input_key(|s: &mut App, ev, tx| s.rename_key(ev, tx));
    body.child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
        .child(row().key("rename-input").w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(el().grow(1.0).child(field)))
}

pub fn overlays(s: &App, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(r) = &s.rename {
        out.extend(crate::ui::dialog("rename", p, rename_card(p, r), Some(120.0), App::close_rename));
    }
    if s.help {
        out.extend(crate::ui::dialog("help", p, help_card(s, p), Some(72.0), App::close_help));
    }
    if !s.strokes.is_empty() {
        out.extend(crate::ui::dialog("pending", p, pending_card(s, p), Some(120.0), crate::workspace::cancel_strokes));
    }
    out
}
