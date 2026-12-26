use std::future::Future;
use std::sync::mpsc::Receiver;

use opencode_ui::widgets::{DialogKind, dialog_card, modal};
use rune::{El, Key, KeyEvent, Tx, Waker};
use serde_json::Value;
use session_view::palette::Pal;

use crate::app::App;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub fn data(v: &Value) -> &Value {
    if v["data"].is_object() { &v["data"] } else { v }
}

pub fn background<T: Send + 'static>(name: &'static str, waker: Option<Waker>, work: impl Future<Output = T> + Send + 'static) -> Receiver<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = opencode_kit::async_task::spawn_async(name, async move {
        let _ = tx.send(work.await);
        if let Some(w) = waker {
            w();
        }
    });
    rx
}

pub fn list_key(ev: &KeyEvent, active: &mut usize, len: usize) -> bool {
    let last = len.saturating_sub(1);
    let ctrl = |keys: [&str; 2]| matches!(&ev.key, Key::Text(t) if ev.mods.ctrl && keys.contains(&t.as_str()));
    if ev.key == Key::Down || ctrl(["n", "j"]) {
        *active = (*active + 1).min(last);
    } else if ev.key == Key::Up || ctrl(["p", "k"]) {
        *active = active.saturating_sub(1);
    } else {
        return false;
    }
    true
}

pub fn dialog(key: &str, p: &Pal, card: El, top: Option<f32>, dismiss: fn(&mut App, &mut Tx)) -> Vec<El> {
    let card = dialog_card(p, DialogKind::List).key(format!("{key}-card")).on_press(|_s: &mut App, _tx: &mut Tx| {}).child(card);
    let mut layers = modal(key, p, card, top);
    if let Some(scrim) = layers.first_mut() {
        *scrim = std::mem::replace(scrim, rune::el()).on_press(dismiss);
    }
    layers
}

pub fn take<T>(slot: &mut Option<Receiver<Result<T, String>>>) -> Option<Result<T, String>> {
    let got = match slot.as_ref()?.try_recv() {
        Ok(v) => v,
        Err(std::sync::mpsc::TryRecvError::Empty) => return None,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("The request stopped".into()),
    };
    *slot = None;
    Some(got)
}
