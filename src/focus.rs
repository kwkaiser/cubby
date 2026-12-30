use opencode_feature_terminal_surface::grid::SCREEN_KEY;
use rune::Tx;

use crate::app::App;

impl App {
    pub fn focus_prompt(&mut self, tx: &mut Tx) {
        self.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
    }

    pub fn focus_session(&mut self, tx: &mut Tx) {
        if crate::term::shown(self).is_some() {
            tx.focus(SCREEN_KEY, tx.focus_visible());
        } else {
            self.focus_prompt(tx);
        }
    }

    pub fn return_to_nav(&mut self, back: Option<String>, tx: &mut Tx) -> bool {
        let Some(item) = back else { return false };
        self.nav = if self.nav_items().contains(&item) { Some(item) } else { self.current_item() };
        tx.focus("sidebar", tx.focus_visible());
        true
    }
}
