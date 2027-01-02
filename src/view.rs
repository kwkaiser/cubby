use opencode_kit::model::SessionInfo;
use opencode_ui::widgets::{BODY, BODY_MED, LABEL};
use rune::{Cursor, Cx, Drag, El, Phase, Spring, SpringPair, Transition, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons::{BRAIN, FOLDER, FORK, SPEECH_BUBBLE, TERMINAL};
use session_view::TimelineHost;
use session_view::composer::dock;
use session_view::palette::Pal;

use crate::app::link::Conn;
use crate::app::panels::{PANEL_MIN, SIDEBAR_MAX, SIDEBAR_MIN};
use crate::app::{App, Panel, short_dir};
use crate::ui;
use crate::workspace::LineageStep;

const ROW_H: f32 = 30.0;
const GLIDE: Spring = Spring::new(0.26, 0.0);
const SIDE: Spring = Spring::new(0.3, 0.0);

fn inert_when(e: El, on: bool) -> El {
    if on { e.inert() } else { e }
}

fn side_spring(reduced: bool) -> Spring {
    if reduced { Spring::NONE } else { SIDE }
}

fn fade(reduced: bool) -> Transition {
    if reduced {
        return Transition::none();
    }
    Transition::scale(0.96).springs(SpringPair::new(Spring::new(0.22, 0.0), Spring::new(0.20, 0.0)))
}

fn glide(reduced: bool) -> Spring {
    if reduced { Spring::NONE } else { GLIDE }
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    cx.zoom(s.cfg.zoom);
    session_view::scroller::set_device_scale(cx.env().scale);
    let p = &s.pal(cx.system_dark());
    s.note_dark(p.dark);
    let rm = s.cfg.reduced_motion || cx.system_reduced_motion();
    let titlebar_inset = cx.titlebar_inset();
    let shown = sync_drawer(s);
    let shell = if s.panel_fullscreen() {
        col()
            .key("shell")
            .w_full()
            .h_full()
            .fill(p.bg_deep)
            .child(
                row()
                    .key("main-body")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .children(shown.map(|shown| fullscreen_panel(s, p, rm, shown, titlebar_inset))),
            )
    } else {
        let main = col()
            .key("main")
            .motion(glide(rm))
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h_full()
            .fill(p.bg_base)
            .child(header(s, p, if s.sidebar_open { 0.0 } else { titlebar_inset }))
            .children(lineage_bar(s, p, rm))
            .child(
                row()
                    .key("main-body")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(body(s, p, cx, rm)),
            );
        let side = drawer(s, p, rm, shown);
        row()
            .key("shell")
            .w_full()
            .h_full()
            .fill(p.bg_deep)
            .child(sidebar(s, p, rm))
            .child(main)
            .children(side)
            .children(s.sidebar_open.then(|| resize_handle(s.sidebar_width(), &SIDEBAR_RESIZE)))
    };
    let mut layers = vec![shell];
    layers.extend(session_view::overlays(s, p, cx));
    layers.extend(crate::find::preview_overlay(s, p));
    layers.extend(crate::suggest::overlays(s, p, cx));
    layers.extend(crate::dictation::overlay(s, p));
    layers.extend(crate::voice_call::overlays(s, p));
    layers.extend(crate::settings::overlays(s, p, titlebar_inset));
    layers.extend(picker_layer(s, p));
    layers.extend(crate::dock::menu(s, p));
    layers.extend(crate::bridge::dialog(s, p));
    layers.extend(opencode_feature_terminal_surface::paste::dialog(s, p, cx));
    layers.extend(directory_prompt(s, p));
    layers.extend(crate::remote::overlays(s, p));
    layers.extend(crate::connect::overlays(s, p, cx));
    layers.extend(crate::mcp::overlays(s, p, cx));
    layers.extend(crate::tags::overlays(s, p, cx));
    layers.extend(crate::tasks::overlays(s, p, cx));
    layers.extend(crate::search::overlays(s, p, cx));
    layers.extend(crate::keys::overlays(s, p));
    layers.extend(opencode_ui::popup::view(s, p));
    layers.extend(crate::toasts::view(s, p));
    el().key("window")
        .w_full()
        .h_full()
        .on_layout(|s: &mut App, r: [f32; 4]| s.window_w = r[2])
        .on_key_up(|s: &mut App, ev, tx| crate::dictation::key_up(s, ev, tx))
        .on_window_focus(|s: &mut App, focused, tx| crate::dictation::window_focus(s, focused, tx))
        .children(layers)
}

fn sync_drawer(s: &App) -> Option<Panel> {
    match (s.panel, s.drawer.get()) {
        (Some(panel), _) => s.drawer.set(Some((panel, None))),
        (None, Some((panel, None))) => s.drawer.set(Some((panel, Some(s.clock)))),
        _ => {}
    }
    s.panel.or_else(|| s.drawer.get().map(|(panel, _)| panel))
}

fn panel_body(s: &App, p: &Pal, rm: bool, shown: Panel) -> El {
    match shown {
        Panel::Steps => crate::steps::panel(s, p, rm),
        Panel::Voice => crate::voice_call::panel(s, p),
        Panel::Review => crate::review::panel(s, p),
        Panel::Plugin(pi, _) => crate::bridge::plugin_panel(s, pi),
    }
}

fn fullscreen_panel(s: &App, p: &Pal, rm: bool, shown: Panel, titlebar_inset: f32) -> El {
    col()
        .key("side-panel")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .fill(p.bg_base)
        .child(panel_tabs(s, p, titlebar_inset))
        .child(panel_body(s, p, rm, shown))
}

fn drawer(s: &App, p: &Pal, rm: bool, shown: Option<Panel>) -> Option<El> {
    let width = s.panel_width();
    let inner = shown.map(|shown| {
        let panel = col()
            .key("side-panel")
            .h_full()
            .fill(p.bg_base)
            .border_sides([1.0, 0.0, 0.0, 0.0], p.border)
            .child(panel_tabs(s, p, 0.0))
            .child(panel_body(s, p, rm, shown));
        if s.panel_dragging {
            panel.live_width(&s.panel_live)
        } else {
            panel.w(width)
        }
    });
    let slot = row().key("side-drawer").h_full();
    let slot = if s.panel.is_some() && s.panel_dragging {
        slot.live_width(&s.panel_live)
    } else {
        slot.animated_width(if s.panel.is_some() { width } else { 0.0 }, side_spring(rm))
    };
    let slot = slot.clip_x().children(inner).children(s.panel.map(|_| resize_handle(0.0, &PANEL_RESIZE)));
    Some(inert_when(slot, s.panel.is_none()))
}

pub fn poll_drawer(s: &mut App, tx: &mut Tx) -> bool {
    let Some((_, Some(closed))) = s.drawer.get() else { return false };
    if s.panel.is_some() {
        return false;
    }
    let left = closed + 0.5 - s.clock;
    if left <= 0.0 {
        s.drawer.set(None);
        return true;
    }
    tx.wake_after(std::time::Duration::from_secs_f64(left));
    false
}

fn picker_layer(s: &App, p: &Pal) -> Vec<El> {
    use opencode_pickers::PickerHost as _;
    let layer = opencode_pickers::view::layer(s, p);
    let centered = s.pickers.open().is_some_and(|k| k == opencode_pickers::Kind::Model && !s.picker_uses_presets() && !s.picker_uses_drawer(k));
    if !centered || layer.is_empty() {
        return layer;
    }
    let gutter = |key: &'static str, w: f32| {
        el().key(key)
            .w(w)
            .h_full()
            .fill(p.scrim)
            .on_press(|s: &mut App, tx: &mut Tx| {
                tx.instant();
                s.close_picker(true);
            })
    };
    let fullscreen = s.panel_fullscreen();
    let left = (s.sidebar_open && !fullscreen).then(|| gutter("picker-gutter-left", s.sidebar_width()));
    let right = (s.panel.is_some() && !fullscreen).then(|| gutter("picker-gutter-right", s.panel_width()));
    vec![
        row()
            .key("picker-frame")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(left)
            .child(el().key("picker-center").grow(1.0).shrink().min_w(0.0).h_full().children(layer))
            .children(right),
    ]
}

pub fn cost_label(cost: f64) -> Option<String> {
    match cost {
        c if c.is_nan() || c <= 0.0 => None,
        c if c < 0.01 => Some("<$0.01".to_owned()),
        c => Some(format!("${c:.2}")),
    }
}

fn header(s: &App, p: &Pal, titlebar_inset: f32) -> El {
    let status: Option<El> = match &s.conn {
        Conn::Connecting(_) => Some(text("Connecting to opencode…").font(LABEL).color(p.muted)),
        Conn::Failed(e) => Some(text(e.clone()).font(LABEL).color(p.danger).max_lines(1)),
        Conn::Live(_) => None,
    };
    let remote = s.remote.selected().map(|r| {
        row().key("remote-server").px(8.0).h(22.0).gap(5.0).center_y().radius(5.0).fill(p.row_active)
            .role("button").label("Servers").cursor(Cursor::Pointer)
            .on_press(|s: &mut App, tx: &mut Tx| s.open_servers(tx))
            .child(icon(&rune_theme_opencode::icons::GLOBE, 12.0).color(p.icon))
            .child(text(r.name.clone()).font(LABEL).color(p.text).max_lines(1))
    });
    let leader = (s.leader.is_some() || !s.strokes.is_empty()).then(|| {
        let keys = std::iter::once(s.keys.label(crate::keymap::Scope::Global, "leader"))
            .chain(Some(s.keys.typed_label(crate::keymap::Scope::Leader, &s.strokes)).filter(|t| !t.is_empty()))
            .collect::<Vec<_>>()
            .join(" ");
        row().key("leader").px(8.0).h(22.0).center_y().radius(5.0).fill(p.accent)
            .child(text(keys).font(LABEL).color(p.bg_base))
    });
    let nav = s.nav.is_some().then(|| {
        row().key("nav-mode").px(8.0).h(22.0).center_y().radius(5.0).fill(p.row_active)
            .child(text(if s.archive.shown { "NAV · ARCHIVED" } else { "NAV" }).font(LABEL).color(p.text).max_lines(1))
    });
    row()
        .key("header")
        .w_full()
        .h(44.0)
        .pl(16.0 + titlebar_inset)
        .pr(16.0)
        .gap(10.0)
        .center_y()
        .child(tab_strip(s, p))
        .child(el().grow(1.0))
        .children(crate::find::bar(s, p))
        .children(s.active.as_deref().and_then(|id| cost_label(s.session_cost(id))).map(|c| {
            text(c).key("session-cost").font(LABEL).color(p.muted).max_lines(1)
        }))
        .children(nav)
        .children(remote)
        .children(leader)
        .children(status)
        .children(s.review_panel().map(|panel| panel_toggle(s, p, panel, "Review")))
}

fn lineage_chip(p: &Pal, step: &LineageStep, active: bool, previous: Option<&str>, rm: bool) -> El {
    let id = step.id.clone();
    let title = text(step.title.clone()).font(LABEL).color(if active { p.text } else { p.muted }).max_lines(1).shrink().min_w(0.0);
    let label = match (step.fork, previous) {
        (true, Some(from)) => format!("Forked from {from}: {}", step.title),
        _ => step.title.clone(),
    };
    let base = row()
        .key(format!("lineage-{id}"))
        .px(6.0)
        .h(22.0)
        .gap(4.0)
        .center_y()
        .radius(5.0)
        .shrink()
        .min_w(0.0)
        .motion(glide(rm))
        .children(step.fork.then(|| icon(&FORK, 12.0).color(if active { p.icon } else { p.icon_faint })));
    if active {
        base.fill(p.row_active).child(title)
    } else {
        let open = id;
        base.role("button")
            .label(label)
            .hover_fill(p.hover)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&open, tx))
            .child(title)
    }
}

fn lineage_bar(s: &App, p: &Pal, rm: bool) -> Option<El> {
    let id = s.active.as_deref()?;
    let chain = s.lineage(id);
    if chain.len() <= 1 {
        return None;
    }
    let mut items: Vec<El> = Vec::new();
    for (i, step) in chain.iter().enumerate() {
        if i > 0 {
            items.push(text("›").font(LABEL).color(p.faint).shrink());
        }
        let previous = i.checked_sub(1).map(|j| chain[j].title.as_str());
        items.push(lineage_chip(p, step, i + 1 == chain.len(), previous, rm));
    }
    Some(row().key("lineage-bar").w_full().h(32.0).px(16.0).gap(6.0).center_y().scroll_x().children(items))
}

struct Resize {
    key: &'static str,
    sign: f32,
    range: fn(&App) -> (f32, f32),
    width: fn(&App) -> f32,
    set: fn(&mut App, f32),
    live: fn(&App) -> &rune::Live<f32>,
    dragging: fn(&mut App) -> &mut bool,
}

const SIDEBAR_RESIZE: Resize = Resize {
    key: "sidebar-resize",
    sign: 1.0,
    range: |_| (SIDEBAR_MIN, SIDEBAR_MAX),
    width: App::sidebar_width,
    set: App::set_sidebar_width,
    live: |s| &s.sidebar_live,
    dragging: |s| &mut s.sidebar_dragging,
};

const PANEL_RESIZE: Resize = Resize {
    key: "panel-resize",
    sign: -1.0,
    range: |s| (PANEL_MIN, s.panel_max_width()),
    width: App::panel_width,
    set: App::set_panel_width,
    live: |s| &s.panel_live,
    dragging: |s| &mut s.panel_dragging,
};

fn resize_handle(at: f32, r: &'static Resize) -> El {
    let dragged = |s: &App, d: &Drag| {
        let (min, max) = (r.range)(s);
        (d.data + r.sign * d.dx).clamp(min, max)
    };
    el().key(r.key).absolute(at, 0.0).w(8.0).h_full().cursor(Cursor::ResizeColumn).on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| match d.phase {
        Phase::Down => {
            let start = (r.width)(s);
            d.data = start;
            *(r.dragging)(s) = true;
            (r.live)(s).snap(start);
            tx.instant();
        }
        Phase::Move => {
            (r.live)(s).snap(dragged(s, d));
            tx.live_only();
        }
        Phase::Up => {
            let width = if d.cancelled() { d.data } else { dragged(s, d) };
            *(r.dragging)(s) = false;
            (r.set)(s, width);
            (r.live)(s).snap((r.width)(s));
            tx.instant();
        }
    })
}

fn tab_strip(s: &App, p: &Pal) -> El {
    let tabs = s.active.as_deref().map(|sid| crate::term::tabs(s, sid)).unwrap_or_default();
    let current = crate::term::active_number(s);
    let chip = |n: u8, label: String, glyph: &'static rune::Icon| {
        let on = n == current;
        row()
            .key(format!("tab-{n}"))
            .role("tab")
            .label(label.clone())
            .checked(on)
            .px(8.0)
            .h(24.0)
            .gap(5.0)
            .center_y()
            .radius(6.0)
            .fill(if on { p.row_active } else { p.bg_base })
            .hover_fill(p.hover)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut App, tx: &mut Tx| crate::term::goto_tab(s, n, tx))
            .child(icon(glyph, 14.0).color(if on { p.icon } else { p.icon_faint }))
            .child(text(label).font(LABEL).color(if on { p.text } else { p.muted }).max_lines(1))
    };
    let mut chips = vec![chip(1, "1 chat".into(), &SPEECH_BUBBLE)];
    chips.extend(tabs.iter().map(|t| chip(t.number, crate::term::label(t), &TERMINAL)));
    row().key("tab-strip").gap(2.0).center_y().shrink().min_w(0.0).clip_x().children(chips)
}

fn directory_prompt(s: &App, p: &Pal) -> Vec<El> {
    let Some(prompt) = s.dir_prompt.as_ref() else { return Vec::new() };
    let matches = prompt.matches();
    let field = opencode_ui::popover::search_field(p, "dir-path", &prompt.edit, "Directory for the new session")
        .on_edit(|s: &mut App| &mut s.dir_prompt.as_mut().expect("prompt").edit)
        .on_input_key(|s: &mut App, ev, tx| s.directory_prompt_key(ev, tx));
    let rows: Vec<El> = matches
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let on = i == prompt.active;
            let dir = m.clone();
            row()
                .key(format!("dir-match-{i}"))
                .w_full()
                .h(28.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .fill(if on { p.row_active } else { p.bg_base })
                .hover_fill(p.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    if let Some(pr) = &mut s.dir_prompt {
                        let shown = format!("{}/", short_dir(&dir));
                        pr.edit = rune::TextEdit::new(&shown);
                        pr.edit.focused = true;
                        pr.edit.set_caret(shown.len());
                        pr.active = 0;
                    }
                    tx.focus("dir-path", tx.focus_visible());
                    tx.instant();
                })
                .child(icon(&FOLDER, 14.0).color(p.icon_faint))
                .child(text(short_dir(m)).font(LABEL).color(if on { p.text } else { p.muted }).max_lines(1))
        })
        .collect();
    let card = col()
        .key("dir-body")
        .w(560.0)
        .px(8.0)
        .py(8.0)
        .gap(6.0)
        .child(text("New session in directory").font(BODY_MED).color(p.text).px(6.0).pt(4.0))
        .child(row().key("dir-field").w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(field))
        .child(col().key("dir-matches").w_full().gap(1.0).children(rows));
    ui::dialog("directory", p, card, Some(120.0), App::close_directory_prompt)
}

fn panel_tabs(s: &App, p: &Pal, titlebar_inset: f32) -> El {
    let tabs: Vec<El> = crate::bridge::panel_tabs(s)
        .into_iter()
        .enumerate()
        .map(|(i, (panel, title))| {
            let on = s.panel == Some(panel);
            row()
                .key(format!("panel-tab-{i}"))
                .role("tab")
                .label(title.clone())
                .checked(on)
                .px(10.0)
                .h(26.0)
                .center_y()
                .radius(6.0)
                .fill(if on { p.row_active } else { p.bg_base })
                .hover_fill(p.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    if s.panel != Some(panel) {
                        s.toggle_panel(panel, tx);
                    }
                })
                .child(text(title).font(LABEL).color(if on { p.text } else { p.muted }))
        })
        .collect();
    row()
        .key("panel-tabs")
        .w_full()
        .h(44.0)
        .pl(10.0 + titlebar_inset)
        .pr(10.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 0.0, 1.0], p.border)
        .children(tabs)
}

fn panel_toggle(s: &App, p: &Pal, panel: Panel, label: &'static str) -> El {
    let on = s.panel == Some(panel);
    row()
        .key(format!("toggle-{label}"))
        .role("button")
        .label(label)
        .checked(on)
        .focusable(true)
        .px(10.0)
        .h(26.0)
        .center_y()
        .radius(6.0)
        .fill(if on { p.row_active } else { p.bg_base })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| s.toggle_panel(panel, tx))
        .child(text(label).font(LABEL).color(if on { p.text } else { p.muted }))
}

fn body(s: &App, p: &Pal, cx: &Cx<App>, rm: bool) -> El {
    let area = cx.layout_with("main-body", |r| (r[2], r[3])).unwrap_or(s.terms.area.get());
    s.terms.area.set(area);
    if let Some((sid, id)) = crate::term::shown(s) {
        return col()
            .key("body")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .min_h(0.0)
            .child(crate::term::surface(s, p, cx, sid, id));
    }
    session_view::style::set_content_w(s.content_width());
    let timeline = match s.active.as_deref() {
        Some(id) => s
            .with_transcript(id, |t| session_view::timeline_area(s, p, id, Some(t), Vec::new(), None))
            .unwrap_or_else(|| session_view::timeline_area(s, p, id, None, Vec::new(), None)),
        None => empty(s, p),
    };
    col()
        .key("body")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .on_layout_tx(|s: &mut App, r: [f32; 4], tx: &mut Tx| {
            let width = (r[2] - session_view::style::sides()).max(0.0);
            if (s.session_content_w - width).abs() > 0.5 {
                s.session_content_w = width;
                tx.instant();
            }
        })
        .center()
        .child(
            col()
                .key("column")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(
                    col()
                        .key(format!("view-{}", s.active.as_deref().unwrap_or("draft")))
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .transition(if rm { Transition::none() } else { Transition::opacity().hold_layout() })
                        .child(timeline),
                )
                .child(dock(s, p)),
        )
}

fn empty(s: &App, p: &Pal) -> El {
    col()
        .key("empty")
        .w_full()
        .grow(1.0)
        .center()
        .gap(6.0)
        .child(text("New session").font(BODY_MED).color(p.text))
        .child(text(short_dir(&s.directory)).font(BODY).color(p.muted))
}

const ROW_GAP: f32 = 1.0;

fn sidebar_tags(s: &App) -> Vec<String> {
    let Some(id) = s.active.as_deref() else {
        return Vec::new();
    };
    let mut labels: Vec<String> = s.tags.of(id).iter().map(|tag| format!("#{tag}")).collect();
    labels.sort();
    labels
}

fn sidebar_tag_area(s: &App, p: &Pal) -> Option<El> {
    let labels = sidebar_tags(s);
    if labels.is_empty() {
        return None;
    }
    let items: Vec<El> = labels
        .into_iter()
        .enumerate()
        .map(|(i, label)| {
            text(label)
                .key(format!("sidebar-tag-{i}"))
                .font(LABEL)
                .color(p.muted)
                .max_lines(1)
                .shrink()
                .min_w(0.0)
        })
        .collect();
    Some(
        row()
            .key("sidebar-tags")
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .flex_wrap()
            .items_start()
            .gap(6.0)
            .px(8.0)
            .pt(8.0)
            .pb(8.0)
            .fill(p.bg_deep)
            .hit()
            .wheel_passes_below()
            .children(items),
    )
}

fn sidebar(s: &App, p: &Pal, rm: bool) -> El {
    let sessions = s.sidebar_sessions();
    let mut rows: Vec<El> = sessions.iter().map(|info| session_row(s, p, info, rm)).collect();
    if rows.is_empty() {
        let msg = if s.sessions_loaded || s.link().is_none() { "No sessions yet" } else { "Loading sessions…" };
        rows.push(text(msg).key("sidebar-empty").font(LABEL).color(p.faint).px(10.0).h(ROW_H));
    }
    let list = col()
        .key("session-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .gap(ROW_GAP)
        .motion(glide(rm))
        .children(rows);
    let width = s.sidebar_width();
    let inner = col()
        .key("sidebar")
        .h_full()
        .px(8.0)
        .pt(44.0)
        .pb(8.0)
        .gap(8.0)
        .fill(p.bg_deep);
    let inner = if s.sidebar_dragging { inner.live_width(&s.sidebar_live) } else { inner.w(width) };
    let inner = inner
        .child(crate::voice_call::sidebar_button(p))
        .child(
            row()
                .key("sidebar-heading")
                .w_full()
                .pl(10.0)
                .center_y()
                .child(text("Sessions").font(LABEL).color(p.faint))
                .child(el().grow(1.0))
                .child(crate::archive::toggle(s, p)),
        )
        .children(crate::filter::panel(s, p))
        .child(list)
        .children(sidebar_tag_area(s, p));
    let slot = row().key("sidebar-slot").h_full();
    let slot = if s.sidebar_open && s.sidebar_dragging {
        slot.live_width(&s.sidebar_live)
    } else {
        slot.animated_width(if s.sidebar_open { width } else { 0.0 }, side_spring(rm))
    };
    let slot = slot.clip_x().child(inner);
    inert_when(slot, !s.sidebar_open)
}

fn state_dot(p: &Pal, key: String, state: Option<crate::app::AgentState>, rm: bool) -> El {
    use crate::app::AgentState;
    let (color, label) = match state {
        Some(AgentState::Working) => (p.success, "Working"),
        Some(AgentState::Done) => (p.syntax.constant, "Finished"),
        Some(AgentState::Attention) => (p.syntax.constant, "Needs input"),
        None => return el().key(key).size(8.0, 8.0),
    };
    let dot = el().key(key).size(8.0, 8.0).radius(4.0).fill(color).role("img").label(label).transition(fade(rm));
    if state == Some(AgentState::Attention) {
        dot.border(1.5, p.text)
    } else {
        dot
    }
}

fn nav_ring(s: &App, p: &Pal, id: &str, r: El) -> El {
    if s.nav.as_deref() == Some(id) { r.border(1.0, p.accent) } else { r }
}

fn session_row(s: &App, p: &Pal, info: &SessionInfo, rm: bool) -> El {
    let id = info.id.to_string();
    let active = s.active.as_deref() == Some(id.as_str());
    let archived = s.is_archived(&id);
    let title = crate::workspace::title_of(info);
    let open_id = id.clone();
    let hover_id = id.clone();
    let mut r = row()
        .key(format!("session-{id}"))
        .role("button")
        .label(title.clone())
        .focusable(true)
        .w_full()
        .h(ROW_H)
        .pl(6.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(if active { p.row_active } else { p.bg_deep })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .motion(glide(rm))
        .transition(fade(rm).hold_layout())
        .on_hover_change(move |s: &mut App, inside, tx: &mut Tx| s.hover_prefetch_session(&hover_id, inside, tx))
        .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&open_id, tx));
    let busy = s.busy.contains(id.as_str());
    r = r.child(state_dot(p, format!("state-{id}"), s.agent_state(&id), rm));
    if info.parent.is_some() {
        r = r.child(icon(&BRAIN, 12.0).color(p.icon_faint));
    } else if info.fork_source().is_some() {
        r = r.child(icon(&FORK, 12.0).color(p.icon_faint));
    }
    let tone = if archived { p.faint } else if active { p.text } else { p.muted };
    let label = if busy && !active { session_view::working::shimmer(s, p, &title, LABEL) } else { text(title).font(LABEL).color(tone) };
    r = r.child(row().key("title").grow(1.0).shrink().min_w(0.0).clip_x().motion(glide(rm)).child(label.max_lines(1).shrink().min_w(0.0)));
    let running = s.running_subagents(&id);
    r = r.children((running > 0).then(|| {
        let label = if running == 1 { "1 running subagent".to_owned() } else { format!("{running} running subagents") };
        let color = if archived { p.faint } else { p.accent };
        text(format!("· {running}"))
            .key(format!("subagents-{id}"))
            .font(LABEL)
            .color(color)
            .max_lines(1)
            .shrink()
            .role("img")
            .label(label)
    }));
    let r = r.children(crate::archive::confirm_chip(s, p, &id).map(|chip| chip.transition(fade(rm))));
    nav_ring(s, p, &id, r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{app, app_with};
    use opencode_kit::model::parse_session;

    fn push(s: &mut App, value: serde_json::Value) -> SessionInfo {
        let info = parse_session(&value);
        s.sessions.push(info.clone());
        info
    }

    #[test]
    fn lineage_bar_hidden_for_solo_session() {
        let mut s = app();
        s.active = Some("ses_a".into());
        let pal = session_view::palette::pal(true);
        assert!(lineage_bar(&s, &pal, false).is_none());
    }

    #[test]
    fn lineage_bar_shows_parent_chain_without_child_chips() {
        let mut s = app();
        push(&mut s, serde_json::json!({
            "id": "ses_root", "title": "Root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        let child = push(&mut s, serde_json::json!({
            "id": "ses_child", "title": "Child", "parentID": "ses_root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        s.children.insert("ses_root".into(), vec![child.clone()]);
        let pal = session_view::palette::pal(true);
        s.active = Some("ses_child".into());
        assert!(lineage_bar(&s, &pal, false).is_some());
        s.active = Some("ses_root".into());
        assert!(lineage_bar(&s, &pal, false).is_none());
    }

    fn has_key(el: &El, key: &str) -> bool {
        el.key_ref() == Some(key) || el.children.iter().any(|child| has_key(child, key))
    }

    fn find_key<'a>(el: &'a El, key: &str) -> Option<&'a El> {
        if el.key_ref() == Some(key) {
            return Some(el);
        }
        el.children.iter().find_map(|child| find_key(child, key))
    }

    #[test]
    fn sidebar_tags_show_sorted_active_session_tags_at_bottom() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        s.tags.put("ses_a", "spike".into());
        s.tags.put("ses_b", "zebra".into());
        s.tags.put("ses_b", "prio=high".into());
        s.tags.put("ses_b", "docs".into());
        s.active = Some("ses_b".into());
        assert_eq!(sidebar_tags(&s), vec!["#docs".to_owned(), "#prio=high".to_owned(), "#zebra".to_owned()]);
        let pal = session_view::palette::pal(true);
        let tree = sidebar(&s, &pal, false);
        let inner = find_key(&tree, "sidebar").expect("sidebar");
        let tags = inner.children.last().expect("tags footer");
        assert_eq!(tags.key_ref(), Some("sidebar-tags"));
        assert!(has_key(tags, "sidebar-tag-0"));
        assert!(has_key(tags, "sidebar-tag-2"));
        assert!(!has_key(tags, "sidebar-tag-3"));
        s.active = Some("ses_a".into());
        assert_eq!(sidebar_tags(&s), vec!["#spike".to_owned()]);
        s.active = None;
        assert!(sidebar_tags(&s).is_empty());
        let empty = sidebar(&s, &pal, false);
        let inner = find_key(&empty, "sidebar").expect("sidebar");
        assert!(!has_key(inner, "sidebar-tags"));
    }

    #[test]
    fn sidebar_settings_button_sits_above_sessions_heading() {
        let s = app_with(&["ses_a"]);
        let pal = session_view::palette::pal(true);
        let tree = sidebar(&s, &pal, false);
        let inner = find_key(&tree, "sidebar").expect("sidebar");
        let keys: Vec<&str> = inner.children.iter().filter_map(|child| child.key_ref()).collect();
        let settings = keys.iter().position(|key| *key == "voice-settings-button").expect("settings button");
        let heading = keys.iter().position(|key| *key == "sidebar-heading").expect("sessions heading");
        assert!(settings < heading);
        assert!(find_key(inner, "voice-settings-button").is_some());
    }

    #[test]
    fn session_row_shows_running_subagent_count() {
        let mut s = app();
        let root = push(&mut s, serde_json::json!({
            "id": "ses_root", "title": "Root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        let child = push(&mut s, serde_json::json!({
            "id": "ses_child", "title": "Child", "parentID": "ses_root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        s.children.insert("ses_root".into(), vec![child]);
        let pal = session_view::palette::pal(true);
        assert!(!has_key(&session_row(&s, &pal, &root, false), "subagents-ses_root"));
        s.busy.insert("ses_child".into());
        assert!(has_key(&session_row(&s, &pal, &root, false), "subagents-ses_root"));
    }

    #[test]
    fn voice_tab_is_available_and_renders_in_panel_body() {
        let mut s = app();
        let tabs = crate::bridge::panel_tabs(&s);
        assert!(tabs.iter().any(|(panel, title)| *panel == Panel::Voice && title == "Voice"));
        s.panel = Some(Panel::Voice);
        assert_eq!(s.panel_key(), Some("voice".into()));
        let pal = session_view::palette::pal(true);
        let body = panel_body(&s, &pal, false, Panel::Voice);
        assert!(has_key(&body, "voice-panel"));
    }

    #[test]
    fn lineage_bar_shows_fork_provenance() {
        let mut s = app();
        push(&mut s, serde_json::json!({
            "id": "ses_root", "title": "Root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        push(&mut s, serde_json::json!({
            "id": "ses_fork", "title": "Fork", "fork": { "sessionID": "ses_root" },
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        s.active = Some("ses_fork".into());
        let pal = session_view::palette::pal(true);
        let chain = s.lineage("ses_fork");
        assert_eq!(chain.len(), 2);
        assert!(chain[1].fork);
        assert!(lineage_bar(&s, &pal, false).is_some());
    }
}
