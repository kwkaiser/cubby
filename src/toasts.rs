use std::collections::HashMap;

use opencode_kit::wire_error::WireError;
use opencode_ui::toast::{self, Entry, StatusToast, ToastHost};
use rune::{El, KeyEvent, LiveRegion, Tx};
use session_view::palette::Pal;

use crate::app::App;

const WARN_SECS: f64 = 10.0;
const EDGE: f32 = 16.0;
const KEY_ERRORS_SHOWN: usize = 6;

pub const CONNECTION: &str = "connection";
pub const RECOVERY: &str = "recovery";
pub const MCP_FILE: &str = "mcp-file";
pub const MCP_SERVER: &str = "mcp-server";

#[derive(Default)]
pub struct State {
    stack: StatusToast,
    held: HashMap<&'static str, (String, u64)>,
    spoken: Vec<(String, LiveRegion)>,
    pub(crate) suppress_fail: bool,
}

impl State {
    #[cfg(test)]
    pub fn shown(&self) -> Vec<String> {
        self.stack
            .stack
            .entries()
            .iter()
            .filter_map(|e| match &e.options {
                toast::Shown::Status(entry) => Some(match &entry.description {
                    Some(description) => format!("{}: {description}", entry.title),
                    None => entry.title.clone(),
                }),
                toast::Shown::Uploads => None,
            })
            .collect()
    }
}

impl ToastHost for App {
    type CustomAction = ();

    fn toast(&self) -> &StatusToast {
        &self.toasts.stack
    }
    fn toast_mut(&mut self) -> &mut StatusToast {
        &mut self.toasts.stack
    }
    fn clock(&self) -> f64 {
        self.clock
    }
    fn reduced_motion(&self) -> bool {
        self.cfg.reduced_motion
    }
    fn announce(&mut self, words: String, region: LiveRegion) {
        self.toasts.spoken.push((words, region));
    }
    fn announce_urgent(&mut self) {
        if let Some((_, region)) = self.toasts.spoken.last_mut() {
            *region = LiveRegion::Assertive;
        }
    }
}

impl opencode_kernel::AppFeedback for App {
    fn toast_say(&mut self, title: String, description: String) {
        toast::say(self, title, description);
    }
    fn toast_succeed(&mut self, title: String, description: String) {
        toast::succeed(self, title, description);
    }
    fn toast_fail(&mut self, title: String, description: String) {
        if self.toasts.suppress_fail {
            return;
        }
        toast::fail(self, title, description);
    }
}

fn described(description: String) -> Option<String> {
    Some(description).filter(|d| !d.is_empty())
}

fn wire(error: &WireError) -> String {
    toast::plain(&error.kind.to_string())
}

impl App {
    pub fn warn(&mut self, title: impl Into<String>, description: impl Into<String>) {
        let entry = Entry::new(title, described(description.into()), false);
        toast::show(self, entry, Some(WARN_SECS));
    }

    pub fn fail(&mut self, title: impl Into<String>, description: impl Into<String>) -> u64 {
        let entry = Entry::new(title, described(description.into()), true);
        let id = toast::show(self, entry, None);
        self.announce_urgent();
        id
    }

    pub fn hold(&mut self, key: &'static str, title: &str, description: impl Into<String>) -> bool {
        let description = description.into();
        let text = format!("{title}\n{description}");
        if self.toasts.held.get(key).is_some_and(|(held, _)| *held == text) {
            return false;
        }
        self.release(key);
        let id = self.fail(title, description);
        self.toasts.held.insert(key, (text, id));
        true
    }

    pub fn release(&mut self, key: &'static str) -> bool {
        let Some((_, id)) = self.toasts.held.remove(key) else { return false };
        toast::dismiss_id(self, id);
        true
    }

    pub fn startup_errors(&mut self, config: Option<String>, keys: &[String]) {
        if let Some(error) = config {
            self.fail("Couldn't load cubby's config, so the defaults are in use", error);
        }
        if keys.is_empty() {
            return;
        }
        let mut lines = keys.to_vec();
        lines.sort();
        lines.truncate(KEY_ERRORS_SHOWN);
        if keys.len() > KEY_ERRORS_SHOWN {
            lines.push(format!("and {} more", keys.len() - KEY_ERRORS_SHOWN));
        }
        self.fail("Some keybindings in cubby's config have problems", lines.join("\n"));
    }

    pub fn send_failed(&mut self, error: &WireError) {
        self.fail(toast::write_title(error.method, &error.path), wire(error));
    }

    pub fn request_failed(&mut self, error: &WireError) {
        if error.method == "GET" {
            if !self.toasts.held.contains_key(CONNECTION) {
                self.warn("Couldn't load from opencode", wire(error));
            }
        } else {
            self.warn(toast::write_title(error.method, &error.path), wire(error));
        }
    }

    pub fn plugin_toast(&mut self, variant: &str, title: String, description: String) {
        match variant {
            "error" => toast::fail(self, title, description),
            "success" => toast::succeed(self, title, description),
            _ => toast::say(self, title, description),
        }
    }
}

pub fn composer_escape(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    !s.suggest.state.is_open() && toast::key(s, ev, tx)
}

pub fn view(s: &App, p: &Pal) -> Option<El> {
    toast::view(s, p).map(|stack| stack.pin(None, None, Some(EDGE), Some(bottom())).focusable(false).preserve_focus_on_press(true))
}

fn top(key: &str) -> Option<f32> {
    rune::memo::layout_with(key, |[_, y, _, _]: [f32; 4]| y)
}

fn bottom() -> f32 {
    let root = rune::memo::layout_with("window", |[_, y, _, h]: [f32; 4]| y + h);
    let covered = ["composer", "composer-dock", "dock"].into_iter().filter_map(top).reduce(f32::min);
    root.zip(covered).map_or(EDGE, |(root, covered)| (root - covered).max(0.0) + EDGE)
}

pub fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    for (words, region) in s.toasts.spoken.drain(..) {
        tx.announce(words, region);
    }
    toast::poll(s, now, tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Panel;
    use crate::testing::app;
    use opencode_kernel::AppFeedback as _;
    use opencode_kit::wire_error::WireKind;
    use rune::{Key, Mods};
    use session_view::composer::ComposerHost as _;

    fn escape(s: &mut App, tx: &mut Tx) -> bool {
        crate::on_key(s, &KeyEvent { key: Key::Escape, mods: Mods::NONE }, tx)
    }

    fn keymap_errors(text: &str) -> Vec<String> {
        let cfg: crate::config::Config = toml::from_str(text).unwrap();
        crate::keymap::Keymap::new(&cfg.keys).1
    }

    #[test]
    fn startup_errors_stay_until_dismissed() {
        let mut s = app();
        let mut tx = Tx::default();
        let keys = keymap_errors("[keys.leader]\nsidebarr = \"e\"\n");
        s.startup_errors(Some("~/config.toml, line 3: expected a value".into()), &keys);
        let shown = s.toasts.shown();
        assert_eq!(shown.len(), 2);
        assert!(shown[0].contains("line 3: expected a value"));
        assert!(shown[1].contains("keys.leader.sidebarr: unknown action"));
        poll(&mut s, 0.0, &mut tx);
        s.clock = 3600.0;
        poll(&mut s, 3600.0, &mut tx);
        assert_eq!(s.toasts.shown().len(), 2);
        assert!(escape(&mut s, &mut tx));
        assert!(escape(&mut s, &mut tx));
        assert!(s.toasts.shown().is_empty());
        assert!(!escape(&mut s, &mut tx));
    }

    #[test]
    fn a_clean_start_shows_nothing() {
        let mut s = app();
        s.startup_errors(None, &[]);
        assert!(s.toasts.shown().is_empty());
        assert!(view(&s, &s.pal(true)).is_none());
    }

    #[test]
    fn long_key_error_lists_are_cut_with_a_count() {
        let mut s = app();
        let keys: Vec<String> = (0..9).map(|i| format!("keys.nav.k{i}: unknown action")).collect();
        s.startup_errors(None, &keys);
        let shown = s.toasts.shown().remove(0);
        assert!(shown.contains("k5") && !shown.contains("k6"));
        assert!(shown.ends_with("and 3 more"));
    }

    #[test]
    fn warnings_expire_and_leave_escape_alone() {
        let mut s = app();
        let mut tx = Tx::default();
        s.panel = Some(Panel::Steps);
        s.toggle_mcp_dialog(&mut tx);
        assert_eq!(s.toasts.shown(), ["MCPs need a live opencode server"]);
        assert!(escape(&mut s, &mut tx));
        assert_eq!(s.panel, None);
        assert_eq!(s.toasts.shown().len(), 1);
        s.clock = WARN_SECS + 0.1;
        assert!(poll(&mut s, WARN_SECS + 0.1, &mut tx));
        assert!(s.toasts.shown().is_empty());
    }

    #[test]
    fn notices_leave_keyboard_focus_alone() {
        let mut s = app();
        let mut tx = Tx::default();
        s.edit.focused = true;
        s.fail("Broken", "");
        poll(&mut s, 0.0, &mut tx);
        assert!(s.edit.focused);
        assert!(escape(&mut s, &mut tx));
        assert!(s.edit.focused);
    }

    #[test]
    fn composer_escape_leaves_insert_mode_before_dismissing() {
        let mut s = app();
        let mut tx = Tx::default();
        s.plugins.boot(&[], Default::default(), None);
        s.apply_plugin_actions(&mut tx);
        let ev = KeyEvent { key: Key::Escape, mods: Mods::NONE };
        s.fail("Broken", "");
        assert!(s.composer_on_key(&ev, &mut tx));
        assert_eq!(s.composer_mode.as_deref(), Some("NORMAL"));
        assert_eq!(s.toasts.shown(), ["Broken"]);
        assert!(s.composer_on_key(&ev, &mut tx));
        assert!(s.toasts.shown().is_empty());
        assert_eq!(s.composer_mode.as_deref(), Some("NORMAL"));
    }

    #[test]
    fn composer_escape_dismisses_without_vim() {
        let mut s = app();
        let mut tx = Tx::default();
        let ev = KeyEvent { key: Key::Escape, mods: Mods::NONE };
        assert!(!s.composer_on_key(&ev, &mut tx));
        s.fail("Broken", "");
        assert!(s.composer_on_key(&ev, &mut tx));
        assert!(!s.composer_on_key(&ev, &mut tx));
    }

    #[test]
    fn a_held_notice_is_not_repeated_until_released() {
        let mut s = app();
        let mut tx = Tx::default();
        assert!(s.hold(CONNECTION, "Lost", "Trying"));
        assert!(escape(&mut s, &mut tx));
        assert!(!s.hold(CONNECTION, "Lost", "Trying"));
        assert!(s.toasts.shown().is_empty());
        assert!(s.hold(CONNECTION, "Lost", "Still trying"));
        assert_eq!(s.toasts.shown(), ["Lost: Still trying"]);
        assert!(s.release(CONNECTION));
        assert!(s.toasts.shown().is_empty());
        assert!(s.hold(CONNECTION, "Lost", "Trying"));
    }

    #[test]
    fn failed_reads_are_quiet_while_the_connection_is_down() {
        let mut s = app();
        let read = WireError::new("GET", "/api/session", WireKind::TimedOut);
        let write = WireError::new("DELETE", "/api/session/ses_a", WireKind::TimedOut);
        s.hold(CONNECTION, "Lost", "");
        s.request_failed(&read);
        assert_eq!(s.toasts.shown().len(), 1);
        s.request_failed(&write);
        assert_eq!(s.toasts.shown().len(), 2);
        s.release(CONNECTION);
        s.request_failed(&read);
        assert!(s.toasts.shown().iter().any(|t| t.starts_with("Couldn't load from opencode")));
    }

    #[test]
    fn plugin_and_opencode_toasts_are_shown() {
        let mut s = app();
        let mut tx = Tx::default();
        s.plugin_toast("error", "Copy failed".into(), "too large".into());
        s.plugin_toast("default", "Copied".into(), String::new());
        s.toast_fail("Request failed".into(), "no".into());
        assert_eq!(s.toasts.shown(), ["Copy failed: too large", "Copied", "Request failed: no"]);
        s.clock = 60.0;
        poll(&mut s, 60.0, &mut tx);
        assert_eq!(s.toasts.shown(), ["Copy failed: too large", "Request failed: no"]);
    }
}
