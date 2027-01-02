mod app;
mod archive;
mod autotag;
mod bridge;
mod config;
mod connect;
mod default_model;
mod diagrams;
mod dictation;
mod dock;
mod events;
mod filter;
mod find;
mod focus;
mod keymap;
mod keys;
mod mcp;
mod mcp_json;
mod notices;
mod paths;
mod picker;
mod plugins;
mod recovery;
mod remote;
mod review;
mod scenes;
mod search;
mod service;
mod settings;
mod session_poll;
mod shell;
mod skills;
mod steps;
mod suggest;
mod sync;
mod tag_sync;
mod tags;
mod tasks;
mod term;
#[cfg(test)]
mod testing;
mod theme;
mod tmt;
mod toasts;
mod ui;
mod view;
mod vim;
mod voice;
mod voice_audio;
mod voice_bedrock;
mod voice_call;
mod voice_cues;
mod voice_log;
mod voice_options;
mod voice_realtime;
mod voice_sessions;
mod voice_wake;
mod voice_watch;
mod workspace;

use rune::{App as Runtime, AppSpec, KeyEvent, Tx, Waker};

use app::App;

fn setup(s: &mut App, waker: Waker) {
    s.setup(waker);
}

fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    s.clock = now;
    let mut changed = s.themes.poll(&s.directory, s.cfg.theme.as_deref(), now);
    let scheme = match s.forced_dark() {
        Some(true) => rune::ColorScheme::Dark,
        Some(false) => rune::ColorScheme::Light,
        None => rune::ColorScheme::System,
    };
    if s.scheme != Some(scheme) {
        s.scheme = Some(scheme);
        tx.set_color_scheme(scheme);
    }
    changed |= app::link::poll_conn(s, tx);
    changed |= recovery::poll(s, tx);
    changed |= app::link::poll_catalog(s);
    changed |= app::prefetch::poll(s, tx);
    app::prefetch::poll_hover(s, now, tx);
    changed |= events::poll(s, tx);
    changed |= session_poll::poll(s, now, tx);
    changed |= s.poll_unseen(tx);
    if !s.headless {
        changed |= tag_sync::poll(s, tx);
    }
    changed |= autotag::poll(s, tx);
    changed |= shell::poll(s);
    changed |= suggest::poll(s, tx);
    changed |= s.sync_plugins(tx);
    changed |= review::poll(s, tx);
    changed |= dock::sync(s, tx);
    changed |= term::poll(s, tx);
    changed |= workspace::poll_leader(s, tx);
    changed |= steps::poll(s, tx);
    changed |= find::poll(s, tx);
    changed |= view::poll_drawer(s, tx);
    changed |= remote::poll(s, tx);
    changed |= archive::poll(s);
    changed |= search::poll(s, tx);
    changed |= connect::poll(s, tx);
    changed |= mcp::poll(s, tx);
    changed |= mcp_json::poll(s);
    changed |= skills::poll(s, tx);
    changed |= opencode_ui::popup::poll(s, tx);
    changed |= dictation::poll(s, now, tx);
    changed |= voice_call::poll(s, tx);
    changed |= settings::poll(s);
    changed |= default_model::poll(s);
    let held = session_view::jump::held(s);
    changed |= s.arrivals.poll(&s.knobs, now, tx, held.as_ref());
    changed |= s.view.media.poll();
    changed |= session_view::poll(s, now, tx);
    changed |= opencode_pickers::hover::poll(s, now, tx);
    changed |= toasts::poll(s, now, tx);
    vim::prune(s);
    changed
}

fn on_key_capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if settings::key_capture(s, ev, tx) {
        return true;
    }
    if voice_call::key_capture(s, ev, tx) {
        return true;
    }
    if s.voice_call.setup_open() || s.settings.page_open() {
        return false;
    }
    if let Some(focused) = tx.focused().map(str::to_owned)
        && vim::modal_key(s, &focused, ev, tx)
    {
        return true;
    }
    if search::capture(s, ev, tx) {
        return true;
    }
    if s.popup.is_open() {
        return opencode_ui::popup::key(s, ev, tx);
    }
    let close = s.keys.hit(keymap::Scope::Dialog, "close", ev);
    let leading = s.leader.is_some() || !s.strokes.is_empty();
    let panel_key = !leading && s.panel == Some(app::Panel::Review) && !s.edit.focused && !s.review.field.focused && s.task_picker.is_none() && !s.search.is_open();
    if panel_key && !close && review::key(s, ev, tx) {
        return true;
    }
    if find::capture(s, ev, tx)
        || workspace::capture(s, ev, tx)
        || connect::key(s, ev, tx)
        || mcp::key(s, ev, tx)
        || dictation::key(s, ev, tx)
        || term::key(s, ev, tx)
    {
        return true;
    }
    panel_key && close && review::key(s, ev, tx)
}

fn on_visibility(s: &mut App, shown: bool, tx: &mut Tx) {
    dictation::visibility(s, shown, tx);
    opencode_ui::toast::visibility(s, shown, tx);
}

fn on_ime(s: &mut App, ime: &rune::Ime, _tx: &mut Tx) -> bool {
    !s.voice_call.setup_open() && !s.settings.page_open() && term::ime(s, ime)
}

fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.search.is_open() || s.mcp_modal_open() || s.voice_call.setup_open() || s.settings.page_open() {
        return false;
    }
    let close = s.keys.hit(keymap::Scope::Dialog, "close", ev);
    if close && s.view.diagram.is_open() {
        session_view::diagram::close(s, tx);
        return true;
    }
    if session_view::dock::shown(s).is_some() && session_view::dock::question_key(s, ev, tx) {
        return true;
    }
    if s.keys.hit(keymap::Scope::Global, "review", ev) {
        s.toggle_review(tx);
        return true;
    }
    if s.keys.hit(keymap::Scope::Global, "new-session", ev) {
        s.new_session(tx);
        return true;
    }
    if dictation::escape(s, ev, tx) {
        return true;
    }
    if close && s.confirm.take().is_some() {
        tx.instant();
        return true;
    }
    if opencode_ui::toast::key(s, ev, tx) {
        return true;
    }
    if close && s.panel.is_some() {
        return s.close_panel(tx);
    }
    false
}

static FONTS: &[&[u8]] = &[
    rune_theme_opencode::FONTS[0],
    rune_theme_opencode::FONTS[1],
    rune_theme_opencode::FONTS[2],
    include_bytes!("../assets/fonts/OpenMono-Regular.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Bold.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Italic.ttf"),
];

static ICON_FONTS: &[&[u8]] = &[include_bytes!("../assets/fonts/OpenMono-Icons.ttf")];

static APP_ICON: &[u8] = include_bytes!("../assets/icon/icon.png");

fn main() {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("{}", env!("CUBBY_GIT_HASH"));
        return;
    }
    if std::env::args().any(|a| a == "--print-keys") {
        print!("{}", keymap::defaults_toml());
        return;
    }
    if let Err(e) = rune::set_app_icon(APP_ICON) {
        eprintln!("cubby: {e}");
    }
    let spec = AppSpec {
        scenes: scenes::SCENES,
        fonts: FONTS,
        families: ("Inter", "OpenMono"),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((640.0, 420.0)),
        ..AppSpec::new("cubby", (1280.0, 820.0), App::init, view::view)
    };
    Runtime::new(spec)
        .lazy_pua_fonts(ICON_FONTS)
        .on_key_capture(on_key_capture)
        .on_ime(on_ime)
        .on_visibility(on_visibility)
        .settle_ready(std::time::Duration::from_secs(30), App::settled)
        .run();
}

#[cfg(test)]
mod tests;
