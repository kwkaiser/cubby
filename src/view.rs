use opencode_kit::model::SessionInfo;
use opencode_ui::widgets::{BODY, BODY_MED, LABEL};
use rune::{Cursor, Cx, El, Spring, SpringPair, Transition, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons::{CHEVRON_DOWN, CHEVRON_RIGHT, FOLDER, NEW_SESSION, PLUS, SPEECH_BUBBLE, TERMINAL};
use session_view::TimelineHost;
use session_view::composer::dock;
use session_view::palette::Pal;

use crate::app::{App, Conn, Panel, short_dir};
use crate::ui;
use crate::workspace::Item;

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
    let main = col()
        .key("main")
        .motion(glide(rm))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(p.bg_base)
        .child(header(s, p))
        .child(body(s, p, cx, rm));
    let side = drawer(s, p, rm);
    let mut layers = vec![row().key("shell").w_full().h_full().fill(p.bg_deep).child(sidebar(s, p, rm)).child(main).children(side)];
    layers.extend(session_view::overlays(s, p, cx));
    layers.extend(crate::suggest::overlays(s, p, cx));
    layers.extend(picker_layer(s, p));
    layers.extend(crate::dock::menu(s, p));
    layers.extend(crate::bridge::dialog(s, p));
    layers.extend(workspace_prompt(s, p));
    layers.extend(crate::remote::overlays(s, p));
    layers.extend(crate::connect::overlays(s, p, cx));
    el().key("root").w_full().h_full().children(layers)
}

fn drawer(s: &App, p: &Pal, rm: bool) -> Option<El> {
    match (s.panel, s.drawer.get()) {
        (Some(panel), _) => s.drawer.set(Some((panel, None))),
        (None, Some((panel, None))) => s.drawer.set(Some((panel, Some(s.clock)))),
        _ => {}
    }
    let shown = s.panel.or_else(|| s.drawer.get().map(|(panel, _)| panel));
    let width = s.cfg.panel_width;
    let inner = shown.map(|shown| {
        let body = match shown {
            Panel::Review => crate::review::panel(s, p),
            Panel::Steps => crate::steps::panel(s, p),
            Panel::Plugin(pi, _) => crate::bridge::plugin_panel(s, pi),
        };
        col()
            .key("side-panel")
            .w(width)
            .h_full()
            .fill(p.bg_base)
            .border_sides([1.0, 0.0, 0.0, 0.0], p.border)
            .child(panel_tabs(s, p))
            .child(body)
    });
    let slot = row()
        .key("side-drawer")
        .h_full()
        .animated_width(if s.panel.is_some() { width } else { 0.0 }, side_spring(rm))
        .clip_x()
        .children(inner);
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
    let right = s.panel.map(|_| gutter("picker-gutter-right", s.cfg.panel_width));
    vec![
        row()
            .key("picker-frame")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .children(s.sidebar_open.then(|| gutter("picker-gutter-left", s.cfg.sidebar_width)))
            .child(el().key("picker-center").grow(1.0).shrink().min_w(0.0).h_full().children(layer))
            .children(right),
    ]
}

fn header(s: &App, p: &Pal) -> El {
    let title = match &s.active {
        Some(id) => s.session(id).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "New session".into()),
        None => "New session".into(),
    };
    let dir = match &s.active {
        Some(id) => s.session(id).map(|i| short_dir(i.directory.as_str())).unwrap_or_default(),
        None => short_dir(&s.directory),
    };
    let status: Option<El> = match &s.conn {
        Conn::Connecting(_) => Some(text("Connecting to opencode…").font(LABEL).color(p.muted)),
        Conn::Failed(e) => Some(text(e.clone()).font(LABEL).color(p.danger).max_lines(1)),
        Conn::Live(_) => s.status.clone().map(|e| text(e).font(LABEL).color(p.warning).max_lines(1)),
    };
    let remote = s.remote.selected().map(|r| {
        row().key("remote-server").px(8.0).h(22.0).gap(5.0).center_y().radius(5.0).fill(p.row_active)
            .role("button").label("Servers").cursor(Cursor::Pointer)
            .on_press(|s: &mut App, tx: &mut Tx| s.open_servers(tx))
            .child(icon(&rune_theme_opencode::icons::GLOBE, 12.0).color(p.icon))
            .child(text(r.name.clone()).font(LABEL).color(p.text).max_lines(1))
    });
    let leader = s.leader.is_some().then(|| {
        row().key("leader").px(8.0).h(22.0).center_y().radius(5.0).fill(p.accent)
            .child(text("C-a").font(LABEL).color(p.bg_base))
    });
    let nav = s.nav.is_some().then(|| {
        row().key("nav-mode").px(8.0).h(22.0).center_y().radius(5.0).fill(p.row_active)
            .child(text(crate::archive::nav_hint(s)).font(LABEL).color(p.text).max_lines(1))
    });
    row()
        .key("header")
        .w_full()
        .h(44.0)
        .px(16.0)
        .gap(10.0)
        .center_y()
        .child(text(title).font(BODY_MED).color(p.text).max_lines(1).shrink())
        .child(text(dir).font(LABEL).color(p.faint).max_lines(1).shrink())
        .children(tab_strip(s, p))
        .child(el().grow(1.0))
        .children(nav)
        .children(remote)
        .children(leader)
        .children(status)
        .child(panel_toggle(s, p, Panel::Review, "Review"))
}

fn tab_strip(s: &App, p: &Pal) -> Option<El> {
    let sid = s.active.as_deref()?;
    let tabs = crate::term::tabs(s, sid);
    if tabs.is_empty() {
        return None;
    }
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
    Some(row().key("tab-strip").gap(2.0).center_y().shrink().min_w(0.0).clip_x().children(chips))
}

fn workspace_prompt(s: &App, p: &Pal) -> Vec<El> {
    let Some(prompt) = s.ws_prompt.as_ref() else { return Vec::new() };
    let matches = prompt.matches();
    let field = opencode_ui::popover::search_field(p, "workspace-path", &prompt.edit, "Directory for the new workspace")
        .on_edit(|s: &mut App| &mut s.ws_prompt.as_mut().expect("prompt").edit)
        .on_input_key(|s: &mut App, ev, tx| s.workspace_prompt_key(ev, tx));
    let rows: Vec<El> = matches
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let on = i == prompt.active;
            let dir = m.clone();
            row()
                .key(format!("ws-match-{i}"))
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
                    if let Some(pr) = &mut s.ws_prompt {
                        let shown = format!("{}/", short_dir(&dir));
                        pr.edit = rune::TextEdit::new(&shown);
                        pr.edit.focused = true;
                        pr.edit.set_caret(shown.len());
                        pr.active = 0;
                    }
                    tx.focus("workspace-path", tx.focus_visible());
                    tx.instant();
                })
                .child(icon(&FOLDER, 14.0).color(p.icon_faint))
                .child(text(short_dir(m)).font(LABEL).color(if on { p.text } else { p.muted }).max_lines(1))
        })
        .collect();
    let card = col()
        .key("workspace-body")
        .w(560.0)
        .px(8.0)
        .py(8.0)
        .gap(6.0)
        .child(text("New workspace").font(BODY_MED).color(p.text).px(6.0).pt(4.0))
        .child(row().key("workspace-field").w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(field))
        .child(col().key("workspace-matches").w_full().gap(1.0).children(rows))
        .child(text("tab completes · ⏎ creates · esc cancels").font(LABEL).color(p.faint).px(6.0).pb(2.0));
    ui::dialog("workspace", p, card, Some(120.0), App::close_workspace_prompt)
}

fn panel_tabs(s: &App, p: &Pal) -> El {
    let tabs: Vec<El> = crate::bridge::panel_tabs(s, p)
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
        .px(10.0)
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
    if let Some((sid, id)) = crate::term::shown(s) {
        return col()
            .key("body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .on_layout(|s: &mut App, r: [f32; 4]| s.terms.area = (r[2], r[3]))
            .child(crate::term::surface(s, p, cx, sid, id));
    }
    let timeline = match s.active.as_deref() {
        Some(id) => s
            .with_transcript(id, |t| session_view::timeline_area(s, p, id, Some(t), Vec::new(), None))
            .unwrap_or_else(|| session_view::timeline_area(s, p, id, None, Vec::new(), None)),
        None => empty(s, p),
    };
    col()
        .key("body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .on_layout(|s: &mut App, r: [f32; 4]| s.terms.area = (r[2], r[3]))
        .center()
        .child(
            col()
                .key("column")
                .w_full()
                .max_w(860.0)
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

fn sidebar(s: &App, p: &Pal, rm: bool) -> El {
    let new = row()
        .key("new-workspace")
        .role("button")
        .label("New workspace")
        .focusable(true)
        .w_full()
        .h(ROW_H)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut App, tx: &mut Tx| s.open_workspace_prompt(tx))
        .child(icon(&PLUS, 16.0).color(p.icon))
        .child(text("New workspace").font(LABEL).color(p.text))
        .child(el().grow(1.0))
        .child(text("C-a c").font(LABEL).color(p.faint));
    let mut rows: Vec<El> = Vec::new();
    for w in s.workspaces.iter().filter(|_| !s.archive.shown) {
        rows.push(workspace_row(s, p, w, rm));
        let mut sessions: Vec<El> = s.workspace_sessions(&w.dir).map(|i| session_row(s, p, i, rm)).collect();
        if sessions.is_empty() {
            sessions.push(text("No sessions yet").key(format!("empty-{}", w.dir)).font(LABEL).color(p.faint).pl(22.0).h(ROW_H));
        }
        let group = col()
            .key(format!("ws-sessions-{}", w.dir))
            .w_full()
            .gap(1.0)
            .animated_height_auto(w.open, side_spring(rm))
            .children(sessions);
        rows.push(inert_when(group, !w.open));
    }
    if s.archive.shown {
        rows = crate::archive::rows(s, p);
    }
    let list = col().key(if s.archive.shown { "archive-list" } else { "workspace-list" }).w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).gap(1.0).motion(glide(rm)).children(rows);
    let inner = col()
        .key("sidebar")
        .w(s.cfg.sidebar_width)
        .h_full()
        .px(8.0)
        .pt(44.0)
        .pb(8.0)
        .gap(8.0)
        .fill(p.bg_deep)
        .child(new)
        .child(
            row()
                .key("sidebar-heading")
                .w_full()
                .pl(10.0)
                .center_y()
                .child(text(if s.archive.shown { "Archived" } else { "Workspaces" }).font(LABEL).color(p.faint))
                .child(el().grow(1.0))
                .child(crate::archive::toggle(s, p)),
        )
        .child(list);
    let slot = row()
        .key("sidebar-slot")
        .h_full()
        .animated_width(if s.sidebar_open { s.cfg.sidebar_width } else { 0.0 }, side_spring(rm))
        .clip_x()
        .child(inner);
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

fn nav_ring(s: &App, p: &Pal, item: &Item, r: El) -> El {
    if s.nav.as_ref() == Some(item) { r.border(1.0, p.accent) } else { r }
}

fn workspace_row(s: &App, p: &Pal, w: &crate::workspace::Workspace, rm: bool) -> El {
    let dir = w.dir.clone();
    let current = s.directory == w.dir;
    let name = std::path::Path::new(&w.dir).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| w.dir.clone());
    let count = s.workspace_sessions(&w.dir).count();
    let (toggle_dir, new_dir, open) = (dir.clone(), dir.clone(), w.open);
    let r = row()
        .key(format!("ws-{dir}"))
        .role("button")
        .label(name.clone())
        .expanded(open)
        .focusable(true)
        .w_full()
        .h(ROW_H)
        .pl(6.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(if current && s.active.is_none() { p.row_active } else { p.bg_deep })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .motion(glide(rm))
        .on_press(move |s: &mut App, tx: &mut Tx| {
            s.set_workspace_open(&toggle_dir, !open);
            tx.instant();
        })
        .child(icon(if open { &CHEVRON_DOWN } else { &CHEVRON_RIGHT }, 14.0).color(p.icon_faint))
        .child(icon(&FOLDER, 15.0).color(if current { p.icon } else { p.icon_muted }))
        .children(s.workspace_state(&w.dir).map(|st| state_dot(p, format!("ws-state-{dir}"), Some(st), rm)))
        .child(text(name).font(LABEL).color(if current { p.text } else { p.muted }).max_lines(1).shrink().min_w(0.0))
        .child(text(if count > 0 { count.to_string() } else { String::new() }).font(LABEL).color(p.faint))
        .child(el().grow(1.0))
        .child(
            el().key(format!("ws-new-{dir}"))
                .role("button")
                .label("New session")
                .size(22.0, 22.0)
                .center()
                .radius(5.0)
                .hover_fill(p.pressed)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    s.enter_workspace(&new_dir, tx);
                    tx.focus("prompt", tx.focus_visible());
                })
                .child(icon(&NEW_SESSION, 14.0).color(p.icon_faint)),
        )
        .child(crate::archive::archive_workspace_button(p, &dir));
    nav_ring(s, p, &Item::Workspace(dir), r)
}

fn session_row(s: &App, p: &Pal, info: &SessionInfo, rm: bool) -> El {
    let id = info.id.to_string();
    let active = s.active.as_deref() == Some(id.as_str());
    let title = if info.title.is_empty() { "Untitled".to_owned() } else { info.title.to_string() };
    let confirming = s.confirm_delete.as_deref() == Some(id.as_str());
    let open_id = id.clone();
    let mut r = row()
        .key(format!("session-{id}"))
        .role("button")
        .label(title.clone())
        .focusable(true)
        .w_full()
        .h(ROW_H)
        .pl(22.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(if active { p.row_active } else { p.bg_deep })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .motion(glide(rm))
        .transition(fade(rm).hold_layout())
        .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&open_id, tx));
    let busy = s.busy.contains(id.as_str());
    r = r.child(state_dot(p, format!("state-{id}"), s.agent_state(&id), rm));
    let label = if busy && !active {
        session_view::working::shimmer(s, p, &title, LABEL)
    } else {
        text(title).font(LABEL).color(if active { p.text } else { p.muted })
    };
    r = r.child(row().key("title").grow(1.0).shrink().min_w(0.0).clip_x().motion(glide(rm)).child(label.max_lines(1).grow(1.0).shrink().min_w(0.0)));
    let remove = if confirming { crate::archive::delete_button(s, p, &id) } else { crate::archive::remove_button(s, p, &id) };
    let r = r.child(remove.transition(fade(rm)));
    nav_ring(s, p, &Item::Session(id), r)
}
