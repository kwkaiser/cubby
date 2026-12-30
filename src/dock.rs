use opencode_kit::client::{Request, Write};
use opencode_kit::model::{Pending, parse_form, parse_permission};
use opencode_ui::palette::Elevate as _;
use opencode_ui::widgets::LABEL;
use rune::{Align, Cursor, El, Side, Tx, col, el, row, text};
use session_view::palette::Pal;
use serde_json::Value;
use session_view::dock::{Dock, DockHost};

use crate::app::App;

impl App {
    fn root_of<'a>(&'a self, id: &'a str) -> &'a str {
        let mut cur = id;
        while let Some(parent) = self.session(cur).and_then(|i| i.parent.as_deref()) {
            cur = parent;
        }
        cur
    }

    pub fn load_pending(&mut self, session: &str) {
        self.sync.pending_epoch += 1;
        let directory = self.session(session).map(|i| i.directory.as_str().to_owned());
        self.read(Request::Pending { session: session.to_owned(), directory, epoch: self.sync.pending_epoch });
    }

    pub fn pending_event(&mut self, ty: &str, data: &Value) -> bool {
        match ty {
            "permission.asked" | "form.created" => {
                let parsed = if ty == "form.created" { parse_form(data) } else { parse_permission(data) };
                let Some(p) = parsed else { return false };
                self.note_request(p.id(), true);
                if self.pending.iter().any(|q| q.id() == p.id()) {
                    return false;
                }
                self.pending.push(p);
                true
            }
            "permission.replied" | "form.replied" | "form.cancelled" => {
                let id = ["requestID", "formID", "id"].iter().find_map(|k| data[*k].as_str()).unwrap_or("");
                self.note_request(id, false);
                let before = self.pending.len();
                self.pending.retain(|p| p.id() != id);
                self.replying.remove(id);
                before != self.pending.len()
            }
            _ => false,
        }
    }

    fn take_form(&mut self, id: &str) -> Option<(String, Option<String>)> {
        let p = self.pending.iter().find(|p| p.id() == id)?;
        Some((p.session().to_owned(), p.directory().map(str::to_owned)))
    }
}

const MENU_KEY: &str = "permission-menu";

pub fn menu(s: &App, p: &Pal) -> Vec<El> {
    let Some(id) = s.perm_menu.clone() else { return Vec::new() };
    let scrim = el().key("permission-menu-scrim").absolute(0.0, 0.0).w_full().h_full().on_press(|s: &mut App, tx: &mut Tx| {
        s.perm_menu = None;
        tx.instant();
    });
    let once = row()
        .key("permission-once")
        .role("menuitem")
        .label("Allow once")
        .focusable(true)
        .h(28.0)
        .px(10.0)
        .center_y()
        .radius(5.0)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            s.perm_menu = None;
            session_view::dock::permission::decide(s, &id, "once", tx);
        })
        .child(text("Allow once").font(LABEL).color(p.text));
    let card = col()
        .key("permission-menu-card")
        .role("menu")
        .padding(4.0)
        .min_w(140.0)
        .radius(8.0)
        .fill(p.layer1)
        .elevate(p.floating)
        .child(once)
        .anchored_fit(MENU_KEY.to_owned(), Side::Top, Align::End, 6.0);
    vec![scrim, card]
}

pub fn sync(s: &mut App, tx: &mut Tx) -> bool {
    let permission = session_view::dock::permission::sync(s);
    let mut changed = permission;
    if s.dock.confirm_armed() {
        let now = s.clock;
        changed |= session_view::dock::question::poll(s, now, tx);
    }
    if permission {
        session_view::dock::morph(s, tx);
    }
    changed
}

impl DockHost for App {
    fn dock(&self) -> &Dock {
        &self.dock
    }
    fn dock_mut(&mut self) -> &mut Dock {
        &mut self.dock
    }
    fn dock_pending(&self, id: &str) -> Vec<Pending> {
        let root = self.root_of(id);
        self.pending.iter().filter(|p| self.root_of(p.session()) == root).cloned().collect()
    }
    fn dock_parent(&self, id: &str) -> Option<String> {
        self.session(id).and_then(|i| i.parent.as_deref().map(str::to_owned))
    }
    fn dock_session_label(&self, id: &str) -> Option<String> {
        let info = self.session(id)?;
        let title = info.title.trim();
        (!title.is_empty()).then(|| title.to_owned())
    }
    fn dock_permission_menu(&self, id: &str, trigger: El) -> El {
        let id = id.to_owned();
        trigger.key(MENU_KEY).expanded(self.perm_menu.is_some()).on_press(move |s: &mut App, tx: &mut Tx| {
            s.perm_menu = if s.perm_menu.is_some() { None } else { Some(id.clone()) };
            tx.instant();
        })
    }
    fn dock_automation_schedule(&self, _trigger: &opencode_kit::model::AutomationTrigger) -> String {
        String::new()
    }
    fn dock_reply_permission(&mut self, id: &str, decision: &str) {
        let Some(session) = self.pending.iter().find(|p| p.id() == id).map(|p| p.session().to_owned()) else { return };
        self.replying.insert(id.to_owned());
        self.write(Write::Permission { session, request: id.to_owned(), decision: decision.to_owned() });
    }
    fn dock_submit_form(&mut self, id: &str) {
        let Some(Pending::Form { fields, .. }) = self.pending.iter().find(|p| p.id() == id) else { return };
        let Some(answer) = self.dock.answer(id, fields) else {
            self.warn("Answer the questions first", "");
            return;
        };
        let Some((session, directory)) = self.take_form(id) else { return };
        self.replying.insert(id.to_owned());
        self.write(Write::Form { session, form: id.to_owned(), answer, directory });
    }
    fn dock_dismiss_form(&mut self, id: &str) {
        let Some((session, directory)) = self.take_form(id) else { return };
        self.replying.insert(id.to_owned());
        self.write(Write::CancelForm { session, form: id.to_owned(), directory });
    }
    fn dock_waiting(&self, id: &str) -> bool {
        self.pending.iter().any(|p| p.id() == id)
    }
    fn dock_busy(&self, id: &str) -> bool {
        self.replying.contains(id)
    }
}
