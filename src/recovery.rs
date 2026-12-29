use std::sync::mpsc::{Receiver, TryRecvError};

use rune::Tx;

use crate::app::App;
use crate::service::{self, Recovery};

const MAX_STARTS: usize = 3;
const START_WINDOW: f64 = 600.0;

#[derive(Default)]
pub struct State {
    rx: Option<Receiver<Recovery>>,
    starts: Vec<f64>,
}

impl State {
    fn may_start(&mut self, now: f64) -> bool {
        self.starts.retain(|at| now - at < START_WINDOW);
        self.starts.len() < MAX_STARTS
    }
}

pub fn start(s: &mut App) {
    if s.recovery.rx.is_some() || !service::owns_choice(&s.cfg, s.remote.selected().is_some()) {
        return;
    }
    let Some(current) = s.link().map(|l| l.server.clone()) else { return };
    let may_start = s.recovery.may_start(s.clock);
    let (tx, rx) = std::sync::mpsc::channel();
    let (cfg, waker) = (s.cfg.clone(), s.waker.clone());
    std::thread::spawn(move || {
        let _ = tx.send(service::recover(&cfg, &current, may_start));
        if let Some(waker) = waker {
            waker();
        }
    });
    s.recovery.rx = Some(rx);
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(rx) = &s.recovery.rx else { return false };
    let recovery = match rx.try_recv() {
        Ok(recovery) => recovery,
        Err(TryRecvError::Empty) => return false,
        Err(TryRecvError::Disconnected) => {
            s.recovery.rx = None;
            return false;
        }
    };
    s.recovery.rx = None;
    if recovery.started {
        s.recovery.starts.push(s.clock);
    }
    match recovery.result {
        Ok(None) => false,
        Ok(Some(server)) => {
            s.server_replaced();
            crate::app::go_live(s, server, tx)
        }
        Err(e) => {
            s.status = Some(e);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_are_limited_within_the_window() {
        let mut state = State::default();
        for at in [0.0, 10.0, 20.0] {
            assert!(state.may_start(at));
            state.starts.push(at);
        }
        assert!(!state.may_start(30.0));
        assert!(state.may_start(START_WINDOW + 5.0));
    }

    #[test]
    fn configured_server_is_never_replaced() {
        let mut s = App::init();
        s.headless = true;
        s.cfg.server = Some("http://127.0.0.1:1".into());
        start(&mut s);
        assert!(s.recovery.rx.is_none());
    }
}
