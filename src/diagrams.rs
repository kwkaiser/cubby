use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{Color, El, Tx};
use session_view::palette::Pal;

use crate::app::App;

thread_local! {
    static WIDTH: Cell<Option<f32>> = const { Cell::new(None) };
}

pub fn width_scope<T>(width: f32, f: impl FnOnce() -> T) -> T {
    let prev = WIDTH.with(|w| w.replace(Some(width)));
    let out = f();
    WIDTH.with(|w| w.set(prev));
    out
}

fn diagram_width() -> f32 {
    WIDTH.with(Cell::get).unwrap_or_else(session_view::style::content_w).max(120.0)
}

pub fn code_block(p: &Pal, language: &str, key: &str, code: &str, streaming: bool) -> Option<El> {
    if !language.eq_ignore_ascii_case("mermaid") {
        return None;
    }
    let light = session_view::palette::pal(false);
    let base = session_view::style::markdown_style(&light, light.text, diagram_width());
    let paint = *base.diagram_paint();
    let style = Rc::new(base.diagram_surface(Color::WHITE, paint.surface_border, paint.cluster_fill));
    let card = rune_kit::mermaid::diagram(code, &style, rune_kit::mermaid::FenceState::new(streaming, streaming), None)?;
    let id = diagram_id(key, code);
    let source: Rc<str> = Rc::from(code);
    let open_source = Rc::clone(&source);
    let open_style = Rc::clone(&style);
    let wrap = opencode_ui::widgets::diagram_frame(card)
        .radius(6.0)
        .label_static("Open full size");
    let el = opencode_ui::widgets::zoomable(p, wrap, move |s: &mut App, tx: &mut Tx| {
        session_view::diagram::open_file(s, id, Rc::clone(&open_source), Rc::clone(&open_style), tx);
    });
    Some(el.key(opencode_ui::widgets::file_diagram_key(id)))
}

fn diagram_id(key: &str, source: &str) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    source.hash(&mut h);
    h.finish()
}
