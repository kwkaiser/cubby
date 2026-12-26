use opencode_code_view::DiffDocState;
use opencode_code_view::diff::DiffViewer;
use opencode_feature_review::{self as review, ReviewHost, ReviewPane};
use opencode_kit::client::Server;
use opencode_ui::widgets::{BODY, LABEL};
use rune::{El, Tx, col, row, text};
use rune_kit::diff::DiffMode;
use session_view::palette::Pal;

use crate::app::{App, Panel};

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

impl ReviewHost for App {
    fn review(&self) -> &ReviewPane {
        &self.review
    }
    fn review_mut(&mut self) -> &mut ReviewPane {
        &mut self.review
    }
    fn session_directory(&self, sid: &str) -> Option<&str> {
        self.session(sid).map(|i| i.directory.as_str()).filter(|d| !d.is_empty())
    }
    fn live_server(&self) -> Option<&Server> {
        self.link().map(|l| &l.server)
    }
    fn review_shown(&self) -> bool {
        self.panel == Some(Panel::Review)
    }
}

fn base(s: &App) -> Option<&str> {
    s.link().map(|l| l.server.base.as_str())
}

fn diffs(s: &App) -> &DiffDocState {
    s.active
        .as_deref()
        .and_then(|sid| s.review.session_for(sid, base(s)))
        .map_or(&s.review.empty_diffs, |r| &r.diffs)
}

fn diffs_mut(s: &mut App) -> &mut DiffDocState {
    let live = s.link().map(|l| l.server.base.clone());
    match s.active.clone() {
        Some(sid) => s.review.diffs_for_mut(&sid, live.as_deref()),
        None => &mut s.review.empty_diffs,
    }
}

pub fn open(s: &mut App, tx: &mut Tx) {
    if let Some(sid) = s.active.clone() {
        review::open_for_session(s, &sid, None, None, None, None, tx);
    }
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    if s.link().is_none() {
        return false;
    }
    review::poll(s, tx)
}

pub fn note_event(s: &mut App, ty: &str, data: &serde_json::Value) -> bool {
    review::note_event(s, ty, data)
}

pub fn panel(s: &App, p: &Pal) -> El {
    let Some(sid) = s.active.as_deref() else {
        return centered(p, "Open a session to review its changes");
    };
    let review = s.review.session_for(sid, base(s));
    let files = review.map_or(0, |r| r.diffs.files().len());
    let mode = s.review.effective_diff_mode(sid);
    let toggle = row()
        .key("review-mode")
        .role("button")
        .label("Toggle split view")
        .px(8.0)
        .h(24.0)
        .center_y()
        .radius(5.0)
        .hover_fill(p.hover)
        .cursor(rune::Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let next = if mode == DiffMode::Split { DiffMode::Unified } else { DiffMode::Split };
            review::set_diff_mode(s, next);
            tx.instant();
        })
        .child(text(if mode == DiffMode::Split { "Split" } else { "Unified" }).font(LABEL).color(p.muted));
    let header = row()
        .key("review-header")
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(text(format!("{files} changed file{}", if files == 1 { "" } else { "s" })).font(LABEL).color(p.text).grow(1.0))
        .child(toggle);
    let empty = match review {
        None => Some("Loading changes…".to_owned()),
        Some(r) if r.load.no_git() => Some("Not a git repository".to_owned()),
        Some(r) if files == 0 => Some(match r.load.failed() {
            Some(why) => why.to_owned(),
            None if r.load.ready() => "No uncommitted changes".to_owned(),
            None => "Loading changes…".to_owned(),
        }),
        Some(_) => None,
    };
    let body = if let Some(label) = empty {
        centered(p, &label)
    } else {
        DiffViewer::new("review-diff", diffs, diffs_mut)
            .sticky_headers(true)
            .overview(true)
            .on_fetch_text(|s: &mut App, f| review::request_file_text(s, f))
            .build(s, p)
    };
    col().key("review-panel").w_full().h_full().child(header).child(col().key("review-body").w_full().grow(1.0).min_h(0.0).child(body))
}

fn centered(p: &Pal, label: &str) -> El {
    col().key("panel-empty").w_full().grow(1.0).center().child(text(label.to_owned()).font(BODY).color(p.muted))
}
