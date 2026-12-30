use rune::Tx;

use super::{App, Panel};

pub const SIDEBAR_MIN: f32 = 136.0;
pub const SIDEBAR_MAX: f32 = 640.0;
pub const PANEL_MIN: f32 = 360.0;
pub const PANEL_MAX: f32 = 1200.0;

impl App {
    pub fn sidebar_width(&self) -> f32 {
        self.cfg.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
    }

    pub fn set_sidebar_width(&mut self, width: f32) {
        let width = width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        if (self.cfg.sidebar_width - width).abs() < f32::EPSILON {
            return;
        }
        self.cfg.sidebar_width = width;
        self.tags.sidebar_width = Some(width);
        self.save_tags();
    }

    pub fn panel_max_width(&self) -> f32 {
        if self.window_w > 0.0 {
            (self.window_w - self.sidebar_width() - 360.0).clamp(PANEL_MIN, PANEL_MAX)
        } else {
            PANEL_MAX
        }
    }

    pub fn panel_width(&self) -> f32 {
        self.cfg.panel_width.clamp(PANEL_MIN, self.panel_max_width())
    }

    pub fn set_panel_width(&mut self, width: f32) {
        let width = width.clamp(PANEL_MIN, self.panel_max_width());
        if (self.cfg.panel_width - width).abs() < f32::EPSILON {
            return;
        }
        self.cfg.panel_width = width;
        self.tags.panel_width = Some(width);
        self.save_tags();
    }

    pub fn plugin_panel_id(&self, plugin: &str, panel: &str) -> Option<Panel> {
        let pi = self.plugins.find(plugin)?;
        let si = self.plugins.list[pi].panels.iter().position(|p| p.id == panel)?;
        Some(Panel::Plugin(pi as u16, si as u16))
    }

    pub(super) fn first_plugin_panel(&self, plugin: &str) -> Option<Panel> {
        let pi = self.plugins.find(plugin)?;
        (!self.plugins.list[pi].panels.is_empty()).then_some(Panel::Plugin(pi as u16, 0))
    }

    pub fn review_panel(&self) -> Option<Panel> {
        self.plugin_panel_id("task-review", "task")
    }

    pub fn panel_fullscreen(&self) -> bool {
        self.panel.is_some() && (self.panel_fullscreen || self.panel == self.review_panel())
    }

    pub fn toggle_panel_fullscreen(&mut self, tx: &mut Tx) {
        if self.panel.is_none() {
            return;
        }
        self.panel_fullscreen = !self.panel_fullscreen;
        if self.panel_fullscreen {
            self.edit.focused = false;
        }
        tx.instant();
    }

    pub fn toggle_review(&mut self, tx: &mut Tx) {
        if let Some(panel) = self.review_panel() {
            self.nav = None;
            self.toggle_panel(panel, tx);
        } else {
            self.warn("The task review plugin is disabled", "");
        }
    }

    pub fn toggle_context(&mut self, tx: &mut Tx) {
        if let Some(panel) = self.plugin_panel_id("context", "main") {
            self.toggle_panel(panel, tx);
        } else {
            self.warn("The context plugin is disabled", "");
        }
    }

    pub fn toggle_voice(&mut self, tx: &mut Tx) {
        self.toggle_panel(Panel::Voice, tx);
    }

    pub fn open_panel(&mut self, panel: Panel, tx: &mut Tx) {
        if self.panel != Some(panel) {
            self.toggle_panel(panel, tx);
        }
    }

    pub fn toggle_panel(&mut self, panel: Panel, tx: &mut Tx) {
        if panel == Panel::Steps || self.panel == Some(Panel::Steps) {
            self.steps_stamp = self.steps_stamp.wrapping_add(1);
        }
        if self.panel == Some(panel) {
            self.close_panel(tx);
            return;
        }
        self.leave_plugin_field();
        self.panel = Some(panel);
        self.panel_fullscreen = false;
        if matches!(panel, Panel::Plugin(_, _) | Panel::Voice) {
            self.edit.focused = false;
        }
        if let Some((_, normal)) = self.plugin_field_parked.take_if(|(parked, _)| *parked == panel) {
            self.plugin_field.focused = true;
            self.plugin_field_normal = normal;
        }
        tx.animated();
    }

    pub fn leave_plugin_field(&mut self) {
        if self.plugin_field.focused {
            self.plugin_field_parked = self.panel.map(|panel| (panel, self.plugin_field_normal));
        }
        self.plugin_field.focused = false;
        self.plugin_field_normal = false;
    }

    pub fn close_panel(&mut self, tx: &mut Tx) -> bool {
        self.leave_plugin_field();
        let open = self.panel.take().is_some();
        self.panel_fullscreen = false;
        self.panel_dragging = false;
        if !open {
            return false;
        }
        self.focus_session(tx);
        tx.animated();
        true
    }
}
