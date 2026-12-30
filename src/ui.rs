use std::future::Future;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use opencode_kit::async_task;
use opencode_ui::widgets::{DialogKind, dialog_card, modal};
use rune::{El, KeyEvent, Tx, Waker};
use serde_json::Value;
use session_view::palette::Pal;

use crate::app::App;
use crate::keymap::{Keymap, Scope};

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub fn data(v: &Value) -> &Value {
    if v["data"].is_object() { &v["data"] } else { v }
}

pub fn background<T: Send + 'static>(name: &'static str, waker: Option<Waker>, work: impl Future<Output = T> + Send + 'static) -> Receiver<T> {
    let (tx, rx) = channel();
    deliver(name, waker, tx, Duration::ZERO, work);
    rx
}

pub fn deliver<T: Send + 'static>(name: &'static str, waker: Option<Waker>, replies: Sender<T>, delay: Duration, work: impl Future<Output = T> + Send + 'static) {
    let _ = async_task::spawn_async(name, async move {
        async_task::sleep_async(delay).await;
        let _ = replies.send(work.await);
        if let Some(w) = waker {
            w();
        }
    });
}

pub fn list_key(keys: &Keymap, ev: &KeyEvent, active: &mut usize, len: usize) -> bool {
    let last = len.saturating_sub(1);
    if keys.hit(Scope::Dialog, "down", ev) {
        *active = (*active + 1).min(last);
    } else if keys.hit(Scope::Dialog, "up", ev) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::wake_channel;
    use std::time::Instant;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn delivers_the_reply_after_the_delay_then_wakes() {
        let (waker, woken) = wake_channel();
        let (tx, rx) = channel();
        let delay = Duration::from_millis(50);
        let start = Instant::now();
        deliver("test-deliver", Some(waker), tx, delay, async { 7 });
        woken.recv_timeout(WAIT).unwrap();
        assert!(start.elapsed() >= delay);
        assert_eq!(rx.try_recv(), Ok(7));
    }

    #[test]
    fn delivers_without_a_waker() {
        let (tx, rx) = channel();
        deliver("test-deliver", None, tx, Duration::ZERO, async { 7 });
        assert_eq!(rx.recv_timeout(WAIT), Ok(7));
    }
}
