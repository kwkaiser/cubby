use std::collections::HashMap;

use opencode_kit::model::SessionInfo;
use opencode_ui::widgets::{BODY, BODY_MED, LABEL};
use rune::{Cursor, Cx, El, Live, ScrollPos, Spring, SpringPair, Transition, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons::{BRAIN, CHEVRON_DOWN, CHEVRON_RIGHT, FOLDER, FORK, SPEECH_BUBBLE, TERMINAL, WORKSPACE};
use session_view::TimelineHost;
use session_view::composer::dock;
use session_view::palette::Pal;

use crate::app::{App, Conn, Panel, short_dir};
use crate::ui;
use crate::workspace::{Item, Node, workspace_label};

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
    layers.extend(crate::dictation::overlay(s, p));
    layers.extend(picker_layer(s, p));
    layers.extend(crate::dock::menu(s, p));
    layers.extend(crate::bridge::dialog(s, p));
    layers.extend(opencode_feature_terminal_surface::paste::dialog(s, p, cx));
    layers.extend(workspace_prompt(s, p));
    layers.extend(crate::remote::overlays(s, p));
    layers.extend(crate::connect::overlays(s, p, cx));
    layers.extend(crate::tags::overlays(s, p, cx));
    layers.extend(crate::keys::overlays(s, p));
    el().key("root")
        .w_full()
        .h_full()
        .on_key_up(|s: &mut App, ev, tx| crate::dictation::key_up(s, ev, tx))
        .on_window_focus(|s: &mut App, focused, tx| crate::dictation::window_focus(s, focused, tx))
        .children(layers)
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

pub fn cost_label(cost: f64) -> Option<String> {
    match cost {
        c if c.is_nan() || c <= 0.0 => None,
        c if c < 0.01 => Some("<$0.01".to_owned()),
        c => Some(format!("${c:.2}")),
    }
}

fn header(s: &App, p: &Pal) -> El {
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
        .px(16.0)
        .gap(10.0)
        .center_y()
        .child(tab_strip(s, p))
        .child(el().grow(1.0))
        .children(s.active.as_deref().and_then(|id| s.session(id)).and_then(|i| cost_label(i.cost)).map(|c| {
            text(c).key("session-cost").font(LABEL).color(p.muted).max_lines(1)
        }))
        .children(nav)
        .children(remote)
        .children(leader)
        .children(status)
        .child(panel_toggle(s, p, Panel::Review, "Review"))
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

fn workspace_prompt(s: &App, p: &Pal) -> Vec<El> {
    let Some(prompt) = s.ws_prompt.as_ref() else { return Vec::new() };
    let matches = prompt.matches();
    let field = opencode_ui::popover::search_field(p, "workspace-path", &prompt.edit, "Directory for the new session")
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
        .child(text("New session in directory").font(BODY_MED).color(p.text).px(6.0).pt(4.0))
        .child(row().key("workspace-field").w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(field))
        .child(col().key("workspace-matches").w_full().gap(1.0).children(rows));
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
        .children(s.draft_workspace.clone().map(|w| text(w).font(LABEL).color(p.faint)))
}

struct Branch {
    at: usize,
    own: usize,
    size: usize,
    kids: Vec<Branch>,
}

impl Branch {
    fn kids_size(&self) -> usize {
        self.size - self.own
    }
}

const MIN_WINDOW: usize = 3;
const ROW_GAP: f32 = 1.0;
const RAIL: f32 = 3.0;

fn branches(nodes: &[Node], i: &mut usize, depth: usize) -> Vec<Branch> {
    let mut out = Vec::new();
    while *i < nodes.len() && nodes[*i].depth == depth {
        let at = *i;
        *i += 1;
        let kids = branches(nodes, i, depth + 1);
        let n = &nodes[at];
        let own = 1 + usize::from(matches!(n.item, Item::Workspace(_)) && n.open && n.kids == 0);
        let size = own + kids.iter().map(|k| k.size).sum::<usize>();
        out.push(Branch { at, own, size, kids });
    }
    out
}

fn fill(group: &[Branch], budget: usize, caps: &mut HashMap<usize, (usize, usize)>) -> usize {
    let full = group.iter().map(|b| b.size).sum::<usize>();
    if full <= budget {
        return full;
    }
    let own: usize = group.iter().map(|b| b.own).sum();
    let mut demands: Vec<&Branch> = group.iter().filter(|b| !b.kids.is_empty()).collect();
    demands.sort_by_key(|b| b.kids_size());
    let mut left = budget.saturating_sub(own);
    let mut n = demands.len();
    let mut used = own;
    for b in demands {
        let want = b.kids_size();
        let got = want.min(left / n);
        left -= got;
        n -= 1;
        let window = got.max(MIN_WINDOW);
        if window >= want {
            used += want;
            continue;
        }
        let inner = fill(&b.kids, window, caps);
        if inner > window {
            caps.insert(b.at, (window, inner));
            used += window;
        } else {
            used += inner;
        }
    }
    used
}

fn item_key(item: &Item) -> String {
    match item {
        Item::Workspace(name) => format!("ws-{name}"),
        Item::Session(id) => format!("session-{id}"),
    }
}

pub fn window_key(item: &Item) -> String {
    format!("kids-{}", item_key(item))
}

fn render_branch(s: &App, p: &Pal, nodes: &[Node], b: &Branch, caps: &HashMap<usize, (usize, usize)>, rm: bool, out: &mut Vec<El>) {
    let n = &nodes[b.at];
    match &n.item {
        Item::Workspace(name) => {
            out.push(workspace_row(s, p, name, n, rm));
            if n.open && n.kids == 0 {
                out.push(text("No sessions yet").key(format!("empty-{name}")).font(LABEL).color(p.faint).pl(36.0).h(ROW_H));
            }
        }
        Item::Session(id) => {
            if let Some(info) = s.session(id) {
                out.push(session_row(s, p, info, n, rm));
            }
        }
    }
    let Some(&(rows, content)) = caps.get(&b.at) else {
        for k in &b.kids {
            render_branch(s, p, nodes, k, caps, rm, out);
        }
        return;
    };
    let mut inner = Vec::new();
    for k in &b.kids {
        render_branch(s, p, nodes, k, caps, rm, &mut inner);
    }
    let span = |r: usize| r as f32 * (ROW_H + ROW_GAP) - ROW_GAP;
    let height = span(rows);
    let thumb = (height * rows as f32 / content as f32).max(ROW_H * 0.5);
    let at = Live::new([0.0, 0.0]);
    let follow = at.clone();
    let key = window_key(&n.item);
    out.push(
        el().key(key.clone())
            .w_full()
            .h(height)
            .motion(glide(rm))
            .child(
                col()
                    .key(format!("{key}-scroll"))
                    .w_full()
                    .h_full()
                    .scroll(rune::ScrollSpec::default())
                    .scroll_edge_fade(ROW_H * 0.6)
                    .gap(ROW_GAP)
                    .on_scroll_offset(move |pos: ScrollPos| {
                        let k = if pos.max[1] > 0.0 { (pos.offset[1] / pos.max[1]).clamp(0.0, 1.0) } else { 0.0 };
                        follow.set([0.0, k * (height - thumb)]);
                    })
                    .children(inner),
            )
            .child(
                el().key(format!("{key}-rail"))
                    .absolute(11.5 + 14.0 * n.depth as f32, 0.0)
                    .w(RAIL)
                    .h(height)
                    .radius(RAIL / 2.0)
                    .fill(p.row_active)
                    .child(el().w(RAIL).h(thumb).radius(RAIL / 2.0).fill(p.muted).live_offset(&at)),
            ),
    );
}

fn sidebar(s: &App, p: &Pal, rm: bool) -> El {
    let nodes = s.tree();
    let top = branches(&nodes, &mut 0, 0);
    let budget = if s.sidebar_h > 0.0 { ((s.sidebar_h + ROW_GAP) / (ROW_H + ROW_GAP)).floor() as usize } else { usize::MAX };
    let mut caps = HashMap::new();
    let _ = fill(&top, budget, &mut caps);
    let mut rows: Vec<El> = Vec::new();
    for b in &top {
        render_branch(s, p, &nodes, b, &caps, rm, &mut rows);
    }
    if rows.is_empty() {
        let msg = if s.sessions_loaded || s.link().is_none() { "No sessions yet" } else { "Loading sessions…" };
        rows.push(text(msg).key("sidebar-empty").font(LABEL).color(p.faint).px(10.0).h(ROW_H));
    }
    let list = col()
        .key("workspace-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .gap(ROW_GAP)
        .motion(glide(rm))
        .on_layout(|s: &mut App, r: [f32; 4]| s.sidebar_h = r[3])
        .children(rows);
    let inner = col()
        .key("sidebar")
        .w(s.cfg.sidebar_width)
        .h_full()
        .px(8.0)
        .pt(44.0)
        .pb(8.0)
        .gap(8.0)
        .fill(p.bg_deep)
        .child(
            row()
                .key("sidebar-heading")
                .w_full()
                .pl(10.0)
                .center_y()
                .child(text("Workspaces").font(LABEL).color(p.faint))
                .child(el().grow(1.0))
                .child(crate::archive::toggle(s, p)),
        )
        .children(crate::filter::panel(s, p))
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


fn chevron(p: &Pal, key: String, item: Item, open: bool, shown: bool) -> El {
    let slot = el().key(key).size(14.0, 14.0).center();
    if !shown {
        return slot;
    }
    slot.role("button")
        .label(if open { "Fold" } else { "Unfold" })
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            s.set_open(&item, !open);
            tx.instant();
        })
        .child(icon(if open { &CHEVRON_DOWN } else { &CHEVRON_RIGHT }, 14.0).color(p.icon_faint))
}

fn workspace_row(s: &App, p: &Pal, name: &str, n: &Node, rm: bool) -> El {
    let current = s.current_workspace() == name;
    let label = workspace_label(name);
    let toggle = n.item.clone();
    let open = n.open;
    let r = row()
        .key(format!("ws-{name}"))
        .role("button")
        .label(label.clone())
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
            s.set_open(&toggle, !open);
            tx.instant();
        })
        .child(icon(if open { &CHEVRON_DOWN } else { &CHEVRON_RIGHT }, 14.0).color(p.icon_faint))
        .child(icon(if name.is_empty() { &FOLDER } else { &WORKSPACE }, 15.0).color(if current { p.icon } else { p.icon_muted }))
        .children(s.workspace_state(name).map(|st| state_dot(p, format!("ws-state-{name}"), Some(st), rm)))
        .child(text(label).font(LABEL).color(if current { p.text } else { p.muted }).max_lines(1).shrink().min_w(0.0))
        .child(text(if n.kids > 0 { n.kids.to_string() } else { String::new() }).font(LABEL).color(p.faint))
        .child(el().grow(1.0))
        .children(cost_label(s.workspace_cost(name)).map(|c| text(c).key(format!("ws-cost-{name}")).font(LABEL).color(p.faint).max_lines(1)));
    nav_ring(s, p, &n.item, r)
}

fn session_row(s: &App, p: &Pal, info: &SessionInfo, n: &Node, rm: bool) -> El {
    let id = info.id.to_string();
    let active = s.active.as_deref() == Some(id.as_str());
    let archived = s.is_archived(&id);
    let title = if info.title.is_empty() { "Untitled".to_owned() } else { info.title.to_string() };
    let confirming = s.confirm_delete.as_deref() == Some(id.as_str());
    let open_id = id.clone();
    let indent = 6.0 + 14.0 * n.depth as f32;
    let mut r = row()
        .key(format!("session-{id}"))
        .role("button")
        .label(title.clone())
        .expanded(n.open && n.kids > 0)
        .focusable(true)
        .w_full()
        .h(ROW_H)
        .pl(indent)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(if active { p.row_active } else { p.bg_deep })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .motion(glide(rm))
        .transition(fade(rm).hold_layout())
        .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&open_id, tx))
        .child(chevron(p, format!("fold-{id}"), n.item.clone(), n.open, n.kids > 0));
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
    let chips: Vec<String> = s.effective_tags(&id).into_iter().filter(|t| crate::tags::key(t) != crate::tags::WORKSPACE).collect();
    if !chips.is_empty() {
        r = r.child(text(chips.join(" ")).key("tags").font(LABEL).color(p.faint).max_lines(1).shrink().min_w(0.0));
    }
    let r = r.children(confirming.then(|| crate::archive::confirm_chip(p, &id).transition(fade(rm))));
    nav_ring(s, p, &n.item, r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(sessions: usize, subagents: usize) -> Vec<Node> {
        let mut out = vec![Node { item: Item::Workspace("w".into()), depth: 0, open: true, kids: sessions }];
        for i in 0..sessions {
            out.push(Node { item: Item::Session(format!("s{i}")), depth: 1, open: true, kids: subagents });
            for j in 0..subagents {
                out.push(Node { item: Item::Session(format!("s{i}-{j}")), depth: 2, open: false, kids: 0 });
            }
        }
        out
    }

    fn plan(n: &[Node], budget: usize) -> HashMap<usize, usize> {
        let top = branches(n, &mut 0, 0);
        let mut caps = HashMap::new();
        let _ = fill(&top, budget, &mut caps);
        caps.into_iter().map(|(k, (w, _))| (k, w)).collect()
    }

    #[test]
    fn everything_fits_renders_flat() {
        let n = nodes(3, 4);
        assert!(plan(&n, 40).is_empty());
    }

    #[test]
    fn deep_groups_get_windows() {
        let n = nodes(5, 100);
        let caps = plan(&n, 30);
        assert!(!caps.contains_key(&0));
        let windows: Vec<usize> = (0..5).map(|i| caps[&(1 + i * 101)]).collect();
        assert_eq!(windows.iter().sum::<usize>(), 30 - 1 - 5);
        assert!(windows.iter().all(|w| *w >= MIN_WINDOW));
    }

    #[test]
    fn small_groups_keep_everything() {
        let mut n = nodes(2, 2);
        n.extend(nodes(1, 100).into_iter().skip(1).map(|mut x| {
            if let Item::Session(id) = &mut x.item {
                *id = format!("big-{id}");
            }
            x
        }));
        n[0].kids = 3;
        let caps = plan(&n, 20);
        assert!(!caps.contains_key(&1) && !caps.contains_key(&4));
        assert_eq!(caps[&7], 20 - 1 - 3 - 4);
    }
}
