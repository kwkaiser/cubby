use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use opencode_feature_dictation::{self as dictation, Dictation, DictationHost, DictationTarget, HoldKey, SubmitKind};
use opencode_kit::model::Pending;
use rune::{Key, KeyEvent, TextEdit, Tx, Waker};
use session_view::dock::DockHost as _;
use session_view::dock::question;

use crate::app::App;
use crate::keymap::Scope;

pub use dictation::{cancel, dismiss_error, key, key_up, overlay, poll, preview, toolbar};

pub fn leader(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    s.leader_dictate = true;
    let took = key(s, ev, tx);
    s.leader_dictate = false;
    took
}

pub fn submit(s: &mut App, tx: &mut Tx) -> bool {
    dictation::submit(s, SubmitKind::Default, tx)
}

pub fn escape(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape || !dictation::escape_error(s) {
        return false;
    }
    tx.follow_edge();
    true
}

pub fn window_focus(s: &mut App, focused: bool, tx: &mut Tx) {
    s.blurred = !focused;
    if !focused {
        dictation::window_left(s, false, tx);
    } else if s.dictation.active() {
        tx.request_poll();
    }
}

pub fn visibility(s: &mut App, shown: bool, tx: &mut Tx) {
    if !shown {
        dictation::window_left(s, true, tx);
    }
}

impl App {
    fn route(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.active.hash(&mut h);
        h.finish()
    }

    fn composer_visible(&self) -> bool {
        !self.blurred
            && crate::term::shown(self).is_none()
            && self.nav.is_none()
            && !self.help
            && self.rename.is_none()
            && !self.voice_call.setup_open()
            && !self.voice_call.active()
            && self.pair.is_none()
            && self.servers_dialog.is_none()
            && self.dir_prompt.is_none()
            && self.tag_picker.is_none()
            && self.task_picker.is_none()
            && self.filter_ui.is_none()
            && self.plugin_dialog.is_none()
            && self.perm_menu.is_none()
            && self.pickers.open().is_none()
            && !self.providers.connect.is_open()
            && !self.mcp_modal_open()
            && !self.view.diagram.is_open()
    }

    fn dock_request(&self) -> Option<&Pending> {
        let id = session_view::dock::shown(self)?;
        self.pending.iter().find(|p| p.id() == id)
    }
}

impl DictationHost for App {
    fn dictation(&self) -> &Dictation {
        &self.dictation
    }

    fn dictation_mut(&mut self) -> &mut Dictation {
        &mut self.dictation
    }

    fn focus_dictation_prompt(&mut self, tx: &mut Tx) -> bool {
        if !self.composer_visible() || self.dock_request().is_some() {
            return false;
        }
        self.edit.focused = true;
        if tx.focused() != Some("prompt") {
            tx.focus("prompt", tx.focus_visible());
        }
        true
    }

    fn dictation_target(&self) -> Option<DictationTarget<'_>> {
        if !self.composer_visible() {
            return None;
        }
        let route = self.route();
        let Some(request) = self.dock_request() else {
            return Some(DictationTarget::Prompt { route, editing: None, shell: false });
        };
        let Pending::Form { id, fields, .. } = request else { return None };
        if self.dock_busy(id) {
            return None;
        }
        let field = self.dock.focused_field(id, fields)?;
        Some(DictationTarget::Question { route, form: id.as_str().into(), field: field.into() })
    }

    fn dictation_key_target(&self, tx: &Tx) -> Option<DictationTarget<'_>> {
        self.dictation_target().filter(|target| {
            let key = match target {
                DictationTarget::Prompt { .. } => "prompt",
                DictationTarget::Question { .. } => "q-input",
            };
            !tx.text_focused() || tx.focused() == Some(key)
        })
    }

    fn dictation_target_valid(&self, target: &DictationTarget<'_>) -> bool {
        match target {
            DictationTarget::Prompt { route, .. } => *route == self.route(),
            DictationTarget::Question { route, form, field } => {
                *route == self.route()
                    && self.pending.iter().any(|p| {
                        matches!(p, Pending::Form { id, fields, .. }
                            if id.as_str() == form.as_ref()
                                && fields.iter().any(|f| f.key == field.as_ref() && question::has_custom(f)))
                    })
            }
        }
    }

    fn dictation_can_deliver(&self, target: &DictationTarget<'_>) -> bool {
        match target {
            DictationTarget::Prompt { .. } => self.dictation_target().as_ref() == Some(target),
            DictationTarget::Question { form, .. } => {
                self.composer_visible() && self.dock_request().is_some_and(|p| p.id() == form.as_ref()) && !self.dock_busy(form)
            }
        }
    }

    fn dictation_editor(&mut self, target: &DictationTarget<'_>) -> Option<&mut TextEdit> {
        match target {
            DictationTarget::Prompt { .. } => Some(&mut self.edit),
            DictationTarget::Question { form, field, .. } => question::answer_input_mut(self, form, field),
        }
    }

    fn dictate_bind_key(&self, ev: &KeyEvent, tx: &Tx) -> Option<HoldKey> {
        if !self.leader_dictate && !(tx.key_repeat() && self.dictation.active()) {
            return None;
        }
        let chord = self.keys.chords(Scope::Leader, "dictate").find(|c| c.matches_tx(ev, tx))?;
        if !self.dictation.active() && !self.composer_visible() {
            return None;
        }
        Some(HoldKey { chord: chord.key(), physical: tx.physical_key() })
    }

    fn dictate_keycaps(&self) -> Vec<String> {
        let Some(key) = self.keys.chords(Scope::Leader, "dictate").next() else { return Vec::new() };
        let leader = self.keys.chords(Scope::Global, "leader").next();
        let strokes: Vec<_> = leader.into_iter().chain(std::iter::once(key)).collect();
        opencode_ui::keymap::sequence::caps(&strokes)
    }

    fn dictation_notice_anchor(&self) -> &'static str {
        match self.dock_request() {
            Some(Pending::Form { .. }) => "q-input",
            Some(_) => "composer",
            None => "mic",
        }
    }

    fn hex_support_dir(&self) -> Option<PathBuf> {
        Some(rune::dirs::AppDirs::new("hex")?.data().to_owned())
    }

    fn dictation_waker(&self) -> Option<Waker> {
        self.waker.clone()
    }

    fn submit_prompt(&mut self, _kind: SubmitKind, launch_from: Option<&str>, tx: &mut Tx) {
        self.send_from(launch_from.unwrap_or("prompt"), tx);
    }
}
