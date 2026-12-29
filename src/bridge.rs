use std::hash::{Hash, Hasher};

use opencode_feature_composer_input::slash::BuiltinSlashCommand;
use opencode_kit::model::{SessionInfo, Transcript};
use rune::{El, Key, KeyEvent, Tx, col, el, row, text};
use rune_psychoscript::Data;
use serde_json::{Map, Value, json};
use session_view::palette::Pal;

use crate::app::{App, Panel};

const PLUGIN_PREFIX: &str = "plugin:";

fn utf16(text: &str, byte: usize) -> usize {
    text.get(..byte.min(text.len())).map_or(0, |s| s.encode_utf16().count())
}

fn byte(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (i, c) in text.char_indices() {
        if seen >= units {
            return i;
        }
        seen += c.len_utf16();
    }
    text.len()
}

fn session_json(info: &SessionInfo, t: Option<&Transcript>, busy: bool) -> Value {
    let last = t.and_then(|t| session_view::usage::last_with_usage(t, None, |_| true));
    let model = info.model.as_deref().filter(|m| !m.id.is_empty());
    let mut s = json!({
        "id": info.id.as_str(),
        "serverId": "local",
        "directory": info.directory.as_str(),
        "title": &*info.title,
        "parentId": info.parent.as_deref(),
        "agent": (!info.agent.is_empty()).then(|| info.agent.as_str()),
        "busy": busy,
        "cost": 0.0,
        "providerId": model.map(|m| m.provider.as_str()),
        "modelId": model.map(|m| m.id.as_str()),
        "created": info.created as f64,
        "updated": info.updated as f64,
        "messages": t.map(|t| t.messages.len() as i64),
        "status": if busy { "busy" } else { "idle" },
    });
    let messages = t.map_or(0, |t| t.messages.len());
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (info.updated, messages, busy, last.as_ref().map(|(a, _)| a.id.as_str())).hash(&mut h);
    let version = (h.finish() >> 11) as i64;
    let obj = s.as_object_mut().expect("object");
    obj.insert("version".into(), json!(version));
    obj.insert("messagesVersion".into(), json!(version));
    if let Some((a, k)) = last {
        obj.insert(
            "usage".into(),
            json!({"input": k.input, "output": k.output, "reasoning": k.reasoning, "cacheRead": k.cache_read, "cacheWrite": k.cache_write}),
        );
        obj.insert("usageProviderId".into(), json!(a.model.as_ref().map(|m| m.provider.as_str())));
        obj.insert("usageModelId".into(), json!(a.model.as_ref().map(|m| m.id.as_str())));
        obj.insert("usageMessageId".into(), json!(a.id.as_str()));
        obj.insert("usageCreated".into(), json!((a.created > 0).then_some(a.created as f64)));
    }
    s
}

impl App {
    pub fn panel_key(&self) -> Option<String> {
        match self.panel? {
            Panel::Steps => None,
            Panel::Plugin(pi, si) => {
                let p = self.plugins.list.get(pi as usize)?;
                let panel = p.panels.get(si as usize)?;
                Some(format!("{}:{}", p.id, panel.id))
            }
        }
    }

    fn model_json(&self, provider: &str, id: &str, out: &mut Map<String, Value>) {
        if provider.is_empty() || id.is_empty() {
            return;
        }
        let key = format!("{provider}/{id}");
        if out.contains_key(&key) {
            return;
        }
        let found = self.pickers.catalog.models.find_first_ref(provider, id);
        let limit = found.and_then(|m| self.pickers.catalog.limits.get(&*m.key).copied());
        out.insert(
            key,
            json!({
                "providerId": provider,
                "modelId": id,
                "providerName": found.map(|m| m.group.to_string()),
                "modelName": found.map(|m| m.name.to_string()),
                "contextLimit": limit,
                "outputLimit": null,
                "paid": null,
            }),
        );
    }

    fn composer_json(&self) -> Value {
        let directory = self
            .active
            .as_deref()
            .and_then(|id| self.session(id))
            .map(|i| i.directory.to_string())
            .unwrap_or_else(|| self.directory.clone());
        let t = &self.edit.text;
        json!({
            "text": t,
            "anchor": utf16(t, self.edit.anchor),
            "focus": utf16(t, self.edit.focus),
            "focused": self.edit.focused,
            "directory": directory,
            "agent": self.selection_agent(),
        })
    }

    fn selection_agent(&self) -> Option<String> {
        use opencode_pickers::PickerHost as _;
        let agent = self.selection().agent;
        (!agent.is_empty()).then_some(agent)
    }

    fn current_task(&self) -> Value {
        let directory = self
            .active
            .as_deref()
            .and_then(|id| self.session(id))
            .map(|i| i.directory.to_string())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| self.directory.clone());
        let active = self.active.as_deref().unwrap_or("");
        let associated = self.active.as_deref().and_then(|id| self.tags.task(id)).unwrap_or("");
        let key = format!("{active}\0{directory}\0{associated}");
        {
            let cache = self.plugin_task.borrow();
            if let Some((cached, task)) = cache.as_ref()
                && *cached == key
            {
                return task.clone();
            }
        }
        let task = crate::tmt::active_task(self)
            .or_else(|| if self.active.is_none() { crate::tmt::task_for_dir(&self.directory) } else { None })
            .map(|t| t.to_json())
            .unwrap_or(Value::Null);
        *self.plugin_task.borrow_mut() = Some((key, task.clone()));
        task
    }

    fn plugin_state(&self, dark: bool) -> (Value, u64) {
        let mut sessions = Map::new();
        let mut models = Map::new();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (id, t) in &self.transcripts {
            let Some(info) = self.session(id) else { continue };
            let busy = self.busy.contains(id.as_str());
            let s = session_json(info, Some(t), busy);
            s.get("version").map(|v| v.to_string()).hash(&mut h);
            if let (Some(p), Some(m)) = (s.get("usageProviderId").and_then(Value::as_str), s.get("usageModelId").and_then(Value::as_str)) {
                self.model_json(p, m, &mut models);
            }
            if let (Some(p), Some(m)) = (s.get("providerId").and_then(Value::as_str), s.get("modelId").and_then(Value::as_str)) {
                self.model_json(p, m, &mut models);
            }
            sessions.insert(id.clone(), s);
        }
        let panel_key = self.panel_key();
        let panel_fullscreen = self.panel_fullscreen();
        let theme = self.cfg.theme.clone().unwrap_or_else(|| crate::theme::DEFAULT.to_owned());
        let live = self.link().is_some();
        let task = self.current_task();
        (
            &self.active,
            &panel_key,
            dark,
            &theme,
            live,
            &self.plugin_dialog,
            self.pickers.catalog.models.len(),
            self.edit.text.len(),
            self.edit.focus,
            &task,
            self.panel_width().to_bits(),
        )
            .hash(&mut h);
        panel_fullscreen.hash(&mut h);
        self.window_w.to_bits().hash(&mut h);
        let state = json!({
            "routed": self.active,
            "task": task,
            "sessions": sessions,
            "models": models,
            "dark": dark,
            "theme": theme,
            "live": live,
            "panelKey": panel_key,
            "panelOpen": self.panel.is_some(),
            "panelWidth": self.panel_width(),
            "panelFullscreen": panel_fullscreen,
            "windowWidth": self.window_w,
            "dialog": self.plugin_dialog.as_ref().map(|(k, _)| k.clone()),
            "dialogData": self.plugin_dialog.as_ref().map(|(_, d)| d.clone()),
            "popover": null,
            "composer": self.composer_json(),
        });
        (state, h.finish())
    }

    fn push_plugin_state(&mut self) -> bool {
        let dark = self.dark;
        let (state, stamp) = self.plugin_state(dark);
        let server = self.link().map(|l| l.server.clone());
        self.plugins.set_state(state, stamp, dark, server)
    }

    pub fn sync_plugins(&mut self, tx: &mut Tx) -> bool {
        self.dark = self.dark_seen.get();
        let mut changed = self.push_plugin_state();
        changed |= self.plugins.poll(self.clock, tx);
        if self.apply_plugin_actions(tx) {
            self.push_plugin_state();
            changed = true;
        }
        changed
    }

    fn open_plugin_panel(&mut self, plugin: &str, id: &str, toggle: bool, tx: &mut Tx) {
        let (plugin, id) = id.split_once(':').unwrap_or((plugin, id));
        let Some(pi) = self.plugins.find(plugin) else { return };
        let Some(si) = self.plugins.list[pi].panels.iter().position(|p| p.id == id) else { return };
        let panel = Panel::Plugin(pi as u16, si as u16);
        if toggle || self.panel != Some(panel) {
            self.toggle_panel(panel, tx);
        }
        if self.panel == Some(panel) {
            self.edit.focused = false;
        }
    }

    pub fn apply_plugin_actions(&mut self, tx: &mut Tx) -> bool {
        let actions = self.plugins.take_actions();
        if actions.is_empty() {
            return false;
        }
        for a in actions {
            let s = |k: &str| a.data.get(k).and_then(Value::as_str).map(str::to_owned);
            match a.kind.as_str() {
                "toast" => self.status = s("title").map(|t| match s("description") { Some(d) => format!("{t}: {d}"), None => t }),
                "openPanel" => self.open_plugin_panel(&a.plugin, &s("id").unwrap_or_default(), false, tx),
                "togglePanel" => self.open_plugin_panel(&a.plugin, &s("id").unwrap_or_default(), true, tx),
                "closePanel" => {
                    self.close_panel(tx);
                }
                "togglePanelFullscreen" => self.toggle_panel_fullscreen(tx),
                "openDialog" => self.plugin_dialog = Some((format!("{}:{}", a.plugin, s("id").unwrap_or_default()), a.data.get("data").cloned().unwrap_or(Value::Null))),
                "closeDialog" => self.plugin_dialog = None,
                "newSession" => self.new_session(tx),
                "copy" => {
                    if let Some(t) = s("text") {
                        tx.copy(t);
                    }
                }
                "open" => {
                    if let Some(t) = s("target") {
                        if t.contains("://") {
                            let _ = tx.open_url_redacted(&t);
                        } else {
                            opencode_plugin_runtime::open_path::open_local_path(std::path::Path::new(&t));
                        }
                    }
                }
                "runCommand" => self.run_app_command(&s("id").unwrap_or_default(), tx),
                "setText" => {
                    let t = s("text").unwrap_or_default();
                    let focused = self.edit.focused;
                    self.edit = rune::TextEdit::new(&t);
                    self.edit.focused = focused;
                    self.edit.set_caret(t.len());
                }
                "insertText" => self.edit.insert(&s("text").unwrap_or_default()),
                "setSelection" => {
                    let n = |k: &str| a.data.get(k).and_then(Value::as_u64).unwrap_or(0) as usize;
                    let (anchor, focus) = (byte(&self.edit.text, n("anchor")), byte(&self.edit.text, n("focus")));
                    self.edit.set_selection(anchor, focus);
                }
                "focus" => self.edit.focused = true,
                "mode" => self.composer_mode = s("mode").filter(|m| !m.is_empty()),
                "pluginField" => {
                    let text = s("text").unwrap_or_default();
                    let focus = a.data.get("focus").and_then(Value::as_bool).unwrap_or(true);
                    let sel_anchor = a.data.get("selAnchor").and_then(Value::as_u64);
                    let sel_focus = a.data.get("selFocus").and_then(Value::as_u64);
                    self.plugin_field = rune::TextEdit::new(&text);
                    self.plugin_field.focused = focus;
                    if let (Some(anchor), Some(focus)) = (sel_anchor, sel_focus) {
                        let (anchor, focus) = (byte(&text, anchor as usize), byte(&text, focus as usize));
                        self.plugin_field.set_selection(anchor, focus);
                    } else {
                        self.plugin_field.set_caret(text.len());
                    }
                }
                "pluginFieldMode" => {
                    self.plugin_field_normal = a.data.get("normal").and_then(Value::as_bool).unwrap_or(false);
                }
                "pluginFieldBlur" => {
                    self.plugin_field.focused = false;
                    self.plugin_field_normal = false;
                }
                "blurComposer" => self.edit.focused = false,
                "reveal" => {
                    if let (Some(scope), Some(key)) = (s("scope"), s("key")) {
                        tx.scroll_into_view_in(scope, key);
                    }
                }
                "refreshTask" => *self.plugin_task.borrow_mut() = None,
                "send" => {
                    use session_view::composer::ComposerHost as _;
                    self.composer_send(tx);
                }
                _ => {}
            }
        }
        tx.instant();
        true
    }

    pub fn dismiss_plugin_dialog(&mut self, tx: &mut Tx) {
        if let Some((key, _)) = self.plugin_dialog.take()
            && let Some((plugin, _)) = key.split_once(':')
            && let Some(pi) = self.plugins.find(plugin)
        {
            let _ = self.plugins.list[pi].script.call("dismissDialog", []);
        }
        tx.instant();
    }

    fn run_app_command(&mut self, id: &str, tx: &mut Tx) {
        match id {
            "session.new" => self.new_session(tx),
            "review.toggle" => self.toggle_review(tx),
            _ => {}
        }
    }

    fn key_event_data(ev: &KeyEvent) -> Option<Data> {
        let name = match &ev.key {
            Key::Text(t) => t.clone(),
            Key::Command(c) => c.to_string(),
            Key::Enter => "Enter".into(),
            Key::Backspace => "Backspace".into(),
            Key::Delete => "Delete".into(),
            Key::Left => "ArrowLeft".into(),
            Key::Right => "ArrowRight".into(),
            Key::Up => "ArrowUp".into(),
            Key::Down => "ArrowDown".into(),
            Key::Home => "Home".into(),
            Key::End => "End".into(),
            Key::PageUp => "PageUp".into(),
            Key::PageDown => "PageDown".into(),
            Key::Escape => "Escape".into(),
            Key::Tab => "Tab".into(),
            _ => return None,
        };
        Some(Data::from_json(&json!({
            "key": name,
            "shift": ev.mods.shift,
            "ctrl": ev.mods.ctrl,
            "alt": ev.mods.alt,
            "meta": ev.mods.logo || ev.mods.cmd && !ev.mods.ctrl,
        })))
    }

    pub fn plugin_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.plugins.any_keys() {
            return false;
        }
        if self.suggest.state.is_open() && matches!(ev.key, Key::Escape | Key::Enter | Key::Up | Key::Down | Key::Tab) {
            return false;
        }
        let Some(event) = Self::key_event_data(ev) else { return false };
        self.plugins.patch_composer(self.composer_json());
        let handled = self.plugins.key(event);
        self.apply_plugin_actions(tx);
        if handled {
            tx.instant();
        }
        handled
    }

    pub fn plugin_panel_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if matches!(ev.key, Key::Modifier { .. }) || !self.plugins.any_panel_keys() {
            return false;
        }
        let Some(key) = self.panel_key() else { return false };
        let Some((plugin, _)) = key.split_once(':') else { return false };
        let Some(event) = Self::key_event_data(ev) else { return false };
        let handled = self.plugins.panel_key(plugin, event);
        self.apply_plugin_actions(tx);
        if handled {
            tx.instant();
        }
        handled
    }

    pub fn panel_is_plugin(&self) -> bool {
        matches!(self.panel, Some(Panel::Plugin(_, _)))
    }

    pub fn plugin_slash_commands(&self) -> Vec<BuiltinSlashCommand> {
        let mut out = Vec::new();
        for p in &self.plugins.list {
            for c in &p.commands {
                let Some(name) = &c.slash else { continue };
                let id: &'static str = Box::leak(format!("{PLUGIN_PREFIX}{}:{}", p.id, c.id).into_boxed_str());
                out.push(BuiltinSlashCommand {
                    id,
                    name: name.clone(),
                    title: c.title.clone(),
                    description: c.description.clone(),
                    keys: Vec::new(),
                    args: false,
                    complete: None,
                });
            }
        }
        out
    }

    pub fn run_plugin_command(&mut self, id: &str) -> bool {
        let Some(rest) = id.strip_prefix(PLUGIN_PREFIX) else { return false };
        let Some((plugin, cmd)) = rest.split_once(':') else { return false };
        if let Some(pi) = self.plugins.find(plugin) {
            self.plugins.run_command(pi, cmd, None);
        }
        true
    }
}

pub fn panel_tabs(s: &App, p: &Pal) -> Vec<(Panel, String)> {
    let _ = p;
    let mut tabs = Vec::new();
    if s.steps.is_some() {
        tabs.push((Panel::Steps, "Steps".to_owned()));
    }
    for (pi, plugin) in s.plugins.list.iter().enumerate() {
        for (si, panel) in plugin.panels.iter().enumerate() {
            tabs.push((Panel::Plugin(pi as u16, si as u16), panel.title.clone()));
        }
    }
    tabs
}

fn themed(script: &rune_psychoscript::Script, name: &str, dark: bool) -> El {
    let key = format!("{}{name}-{}", script.memo_prefix(), if dark { "dark" } else { "light" });
    script.render_uncached::<App>(name, dark).key(key)
}

pub fn plugin_panel(s: &App, pi: u16) -> El {
    match s.plugins.list.get(pi as usize) {
        Some(p) => {
            let body = crate::plugins::nodes::with_field_snapshot(s.plugin_field.clone(), || themed(&p.script, "panel", s.dark_seen.get()));
            col().key(format!("plugin-panel-{}", p.id)).w_full().grow(1.0).min_h(0.0).child(body)
        }
        None => el(),
    }
}

pub fn dialog(s: &App, p: &Pal) -> Option<El> {
    let (key, _) = s.plugin_dialog.as_ref()?;
    let (plugin, _) = key.split_once(':')?;
    let script = &s.plugins.list.get(s.plugins.find(plugin)?)?.script;
    let body = themed(script, "dialog", p.dark);
    Some(
        col()
            .key("plugin-dialog-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .padding(40.0)
            .fill(p.scrim)
            .on_press(|s: &mut App, tx: &mut Tx| s.dismiss_plugin_dialog(tx))
            .child(
                col()
                    .key("plugin-dialog")
                    .w_full()
                    .max_w(1100.0)
                    .h_full()
                    .radius(12.0)
                    .fill(p.bg_base)
                    .border(1.0, p.border)
                    .on_press(|_s: &mut App, _tx: &mut Tx| {})
                    .child(body),
            ),
    )
}

pub fn mode_badge(s: &App, p: &Pal) -> Option<El> {
    let mode = s.composer_mode.as_ref()?;
    Some(
        row()
            .key("composer-mode")
            .px(8.0)
            .h(20.0)
            .center_y()
            .radius(4.0)
            .fill(p.row_active)
            .child(text(mode.clone()).font(opencode_ui::widgets::LABEL).color(p.text)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(1);

    fn temp_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cubby-bridge-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_task(root: &Path, base: &Path, topic: &str, updated: &str) -> PathBuf {
        let dir = root.join("a").join(topic);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".tmt"), format!("topic={topic}\nbase={}\nbranch=u/me/{topic}-1\n", base.display())).unwrap();
        fs::write(dir.join(".tmt-status"), format!("state=running\nupdated={updated}\nmessage=\n")).unwrap();
        let wt = dir.join("repo");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), "gitdir: /tmp/missing\n").unwrap();
        dir
    }

    fn add_session(s: &mut App, id: &str, title: &str, directory: &Path) {
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": id,
            "title": title,
            "location": { "directory": directory },
            "time": { "created": 1, "updated": 100 },
        })));
    }

    #[test]
    fn current_task_tracks_active_session_and_association_changes() {
        let root = temp_root();
        let base = root.join("base");
        fs::create_dir_all(&base).unwrap();
        let old = make_task(&root, &base, "old", "2026-12-27T00:00:00Z");
        let new = make_task(&root, &base, "new", "2026-12-28T00:00:00Z");
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        add_session(&mut s, "ses_a", "A", &base);
        add_session(&mut s, "ses_b", "B", &base);
        s.active = Some("ses_a".into());

        assert_eq!(s.current_task()["topic"], Value::Null);
        s.tags.set_task("ses_a", Some(old.to_string_lossy().into_owned()));
        assert_eq!(s.current_task()["topic"], "old");
        s.tags.set_task("ses_a", Some(new.to_string_lossy().into_owned()));
        assert_eq!(s.current_task()["topic"], "new");
        s.tags.set_task("ses_b", Some(old.to_string_lossy().into_owned()));
        s.active = Some("ses_b".into());
        assert_eq!(s.current_task()["topic"], "old");
        s.tags.set_task("ses_b", None);
        assert_eq!(s.current_task(), Value::Null);
        s.tags.set_task("ses_b", Some(root.join("missing").to_string_lossy().into_owned()));
        assert_eq!(s.current_task(), Value::Null);
        let _ = fs::remove_dir_all(&root);
    }
}
