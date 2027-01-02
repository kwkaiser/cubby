use opencode_feature_composer_input::suggestions;
use opencode_kit::client::Write;
use opencode_kit::model::Transcript;
use opencode_pickers::{DRAFT, Effort, PickerHost, Pickers, Selection};
use rune::{KeyEvent, TextEdit, Tx};
use rune_knobs::Knobs;
use session_view::TimelineHost;
use session_view::composer::ComposerHost;
use session_view::palette::Pal;

use super::{App, short_dir};

impl opencode_kernel::AppEnv for App {
    fn clock(&self) -> f64 {
        self.clock
    }
    fn now_ms(&self) -> i64 {
        App::now_ms(self)
    }
    fn is_live(&self) -> bool {
        self.link().is_some()
    }
    fn reduced_motion(&self) -> bool {
        self.cfg.reduced_motion
    }
    fn waker(&self) -> Option<rune::Waker> {
        self.waker.clone()
    }
    fn active_session_id(&self) -> Option<&str> {
        self.active.as_deref()
    }
}

impl opencode_ui::popup::PopupHost for App {
    fn popup(&self) -> &opencode_ui::popup::Popup<Self> {
        &self.popup
    }
    fn popup_mut(&mut self) -> &mut opencode_ui::popup::Popup<Self> {
        &mut self.popup
    }
    fn knobs(&self) -> &Knobs {
        &self.knobs
    }
    fn clock(&self) -> f64 {
        self.clock
    }
    fn native_menus(&self) -> bool {
        false
    }
    fn on_focus_taken(&mut self) {
        self.edit.focused = false;
    }
    fn over_modal(&self) -> bool {
        self.mcp_modal_open() || self.voice_call.setup_open() || self.settings.page_open()
    }
}

impl TimelineHost for App {
    fn knobs(&self) -> &Knobs {
        &self.knobs
    }
    fn clock(&self) -> f64 {
        self.clock
    }
    fn now_ms(&self) -> i64 {
        App::now_ms(self)
    }
    fn active_session_id(&self) -> Option<&str> {
        self.active.as_deref()
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.transcripts.get(session)
    }
    fn message_footer(&self, p: &Pal, info: &session_view::timeline::MessageFooterInfo<'_>) -> Vec<rune::El> {
        crate::steps::footer(self, p, info)
    }
    fn message_footer_version(&self) -> u64 {
        1 + self.steps_stamp
    }
    fn timeline_detail(&self) -> session_view::detail::Detail {
        self.cfg.detail_with(self.detail_preset)
    }
    fn content_width(&self) -> f32 {
        self.session_content_w
    }
    fn with_transcript<R>(&self, session: &str, f: impl FnOnce(&Transcript) -> R) -> Option<R> {
        self.transcripts.get(session).map(f)
    }
    fn is_session_live(&self, session: &str) -> bool {
        self.busy.contains(session)
    }
    fn fold_user_messages(&self) -> bool {
        true
    }
    fn reduced_motion(&self) -> bool {
        self.cfg.reduced_motion
    }
    fn user_glow_at(&self, id: &str) -> Option<f64> {
        self.arrivals.glow_at(id)
    }
    fn can_open_subagent(&self) -> bool {
        true
    }
    fn resolve_subagent<'a>(
        &'a self,
        parent: &str,
        target: session_view::activity::events::SubagentTarget<'a>,
    ) -> Option<&'a str> {
        use session_view::activity::events::SubagentTarget;
        match target {
            SubagentTarget::Confirmed(id) => Some(id),
            SubagentTarget::Unconfirmed(id) => self.is_known_child(parent, id).then_some(id),
            SubagentTarget::ByTitle(description) => self.newest_child(parent, description),
            SubagentTarget::None => None,
        }
    }
    fn subagent_waiting(&self, child: &str) -> bool {
        self.pending.iter().any(|p| {
            let session = p.session();
            session == child || self.descends(session, child)
        })
    }
    fn open_subagent(&mut self, parent: &str, child: &str, title: &str, agent: &str, tx: &mut Tx) {
        self.ensure_child_session(parent, child, title, agent);
        self.open_session(child, tx);
    }
    fn open_link(&mut self, url: &str, tx: &mut Tx) {
        let _ = tx.open_url_redacted(url);
    }
    fn find_row_version(&self, row_key: &str) -> u64 {
        self.find.row_version(row_key)
    }
    fn find_text_highlights(&self, p: &Pal, row_key: &str) -> Vec<rune::TextHighlight> {
        self.find.text_highlights(p, row_key)
    }
    fn find_markdown_highlights(&self, p: &Pal, row_key: &str) -> Vec<(&[std::ops::Range<usize>], rune_kit::Highlight)> {
        self.find.markdown_highlights(p, row_key)
    }
    fn find_row_hits(&self, row_key: &str) -> Option<(&[Vec<std::ops::Range<usize>>], Option<usize>)> {
        self.find.row_hits(row_key)
    }
    fn has_markdown_code_blocks() -> bool {
        true
    }
    fn may_match_markdown_code_block(language: &str) -> bool {
        language.eq_ignore_ascii_case("mermaid")
    }
    fn markdown_code_block(p: &Pal, language: &str, key: &str, code: &str, streaming: bool) -> Option<rune::El> {
        crate::diagrams::code_block(p, language, key, code, streaming)
    }
    session_view::delegate_view_state!(view);
}

impl ComposerHost for App {
    fn composer_edit(&self) -> &TextEdit {
        &self.edit
    }
    fn composer_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.edit
    }
    fn composer_busy(&self) -> bool {
        self.active.as_ref().is_some_and(|id| self.busy.contains(id) || self.shell_running(id))
    }
    fn composer_send(&mut self, tx: &mut Tx) {
        if self.suggest.state.is_open() {
            return;
        }
        if crate::dictation::submit(self, tx) {
            return;
        }
        self.send_from("prompt", tx);
    }
    fn composer_stop(&mut self, tx: &mut Tx) {
        if let Some(id) = self.active.clone() {
            if !self.busy.contains(&id) && self.shell_running(&id) {
                self.stop_shell(&id);
            } else {
                self.write(Write::Interrupt(id));
            }
        }
        tx.instant();
    }
    fn composer_on_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.suggest.state.is_open() && crate::dictation::escape(self, ev, tx) {
            return true;
        }
        let resting = self.composer_mode.as_deref() == Some("NORMAL");
        if resting && crate::toasts::composer_escape(self, ev, tx) {
            return true;
        }
        if self.plugin_key(ev, tx) || !self.suggest_owns(ev) && self.vim_key(ev, tx) || crate::toasts::composer_escape(self, ev, tx) {
            return true;
        }
        if self.composer_busy() && session_view::composer::is_stop_shortcut_tx(ev, tx) {
            self.composer_stop(tx);
            return true;
        }
        if suggestions::suggest_key(self, ev, tx) {
            return true;
        }
        suggestions::history_key(self, ev, tx)
    }
    fn composer_dictating(&self) -> bool {
        self.dictation.active()
    }
    fn composer_before_editor(&self, p: &Pal) -> Option<rune::El> {
        crate::dictation::preview(self, p)
    }
    fn composer_on_change(&mut self, tx: &mut Tx) {
        crate::dictation::dismiss_error(self);
        self.plugins.text_changed(&self.edit.text);
        if self.shell_mode() {
            suggestions::suggest_drop(self);
        } else {
            suggestions::suggest_input(self, tx);
        }
    }
    fn composer_shell_mode(&self) -> bool {
        self.shell_mode()
    }
    fn composer_active_popup(&self) -> Option<&'static str> {
        let state = &self.suggest.state;
        if state.context().is_some() {
            Some("mentions")
        } else if state.commands().is_some() {
            Some("commands")
        } else {
            None
        }
    }
    fn composer_active_option(&self) -> Option<String> {
        let state = &self.suggest.state;
        let id = state.active()?;
        if state.context().is_some() {
            Some(format!("mention-{id}"))
        } else {
            Some(format!("command-{id}"))
        }
    }
    fn composer_placeholder(&self) -> String {
        if self.active.is_some() {
            return "Ask anything…".into();
        }
        format!("New session in {}", short_dir(&self.directory))
    }
    fn composer_face(&self, p: &Pal) -> Option<Vec<rune::El>> {
        session_view::dock::face(self, p)
    }
    fn composer_face_bare(&self) -> bool {
        session_view::dock::bare(self)
    }
    fn composer_toolbar_items(&self, p: &Pal, _scope: &str, _queues: bool) -> Vec<rune::El> {
        vec![rune::row().key("toolbar-items").grow(1.0).shrink().min_w(0.0).h(28.0).gap(2.0).center_y().children(opencode_pickers::view::triggers(self, p))]
    }
    fn composer_toolbar_trailing(&self, p: &Pal, _scope: &str) -> Vec<rune::El> {
        let mic = crate::dictation::toolbar(self, p).map(|mic| mic.mr(6.0));
        let phone = crate::voice_call::toolbar(self, p).mr(6.0);
        crate::bridge::mode_badge(self, p).into_iter().chain(mic).chain(Some(phone)).collect()
    }
}

impl PickerHost for App {
    fn knobs(&self) -> &Knobs {
        &self.knobs
    }
    fn composer_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.edit
    }
    fn pickers(&self) -> &Pickers {
        &self.pickers
    }
    fn pickers_mut(&mut self) -> &mut Pickers {
        &mut self.pickers
    }
    fn picker_agent_enabled(&self) -> bool {
        false
    }
    fn picker_zoom(&self) -> f32 {
        self.cfg.zoom
    }
    fn picker_scope(&self) -> String {
        self.active.clone().unwrap_or_else(|| DRAFT.to_owned())
    }
    fn picker_draft(&self) -> bool {
        self.active.is_none()
    }
    fn picker_running(&self) -> Option<Selection> {
        let info = self.session(self.active.as_deref()?)?;
        Some(Selection {
            model: info.model.as_deref().cloned().unwrap_or_default(),
            agent: info.agent.as_str().to_owned(),
            effort: Effort::Chosen,
        })
    }
    fn picker_fallback_model(&self) -> Option<opencode_kit::model::ModelRef> {
        crate::default_model::preferred(self).or_else(|| self.pickers.fallback_model())
    }
    fn with_inherited(&self, pick: Selection) -> Selection {
        crate::default_model::with_variant(self, pick)
    }
    fn picker_model_actions(&self) -> Vec<opencode_pickers::ModelAction> {
        crate::connect::picker_actions()
    }
    fn picker_model_action(&mut self, _action: opencode_pickers::ModelAction, tx: &mut Tx) {
        self.open_connect(None, tx);
    }
    fn picker_model_opening(&mut self, _tx: &mut Tx) {
        self.modal_vim.remove("picker-search");
    }
}
