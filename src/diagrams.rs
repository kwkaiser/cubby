use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use opencode_ui::widgets::LABEL;
use rune::{Color, Cursor, El, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons as ic;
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
    let diagram = opencode_ui::widgets::zoomable(p, wrap, move |s: &mut App, tx: &mut Tx| {
        session_view::diagram::open_file(s, id, Rc::clone(&open_source), Rc::clone(&open_style), tx);
    })
    .key(opencode_ui::widgets::file_diagram_key(id));
    let copy_source = Rc::clone(&source);
    let copy_style = Rc::clone(&style);
    let copy = row()
        .key(format!("diagram-copy-{id}"))
        .role("button")
        .label("Copy diagram")
        .px(8.0)
        .h(24.0)
        .center_y()
        .gap(4.0)
        .radius(6.0)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let Some(image) = diagram_image(&copy_source, &copy_style) else {
                opencode_ui::toast::fail(s, "Couldn't copy diagram", "The diagram could not be rendered");
                return;
            };
            tx.copy_image_then(&image, |s: &mut App, result, _tx| match result {
                Ok(()) => opencode_ui::toast::succeed(s, "Copied", "Diagram copied to clipboard"),
                Err(e) => opencode_ui::toast::fail(s, "Couldn't copy diagram", e.to_string()),
            });
        })
        .child(icon(&ic::COPY, 13.0).color(p.icon))
        .child(text("Copy").font(LABEL).color(p.muted));
    let footer = row().key(format!("diagram-footer-{id}")).w_full().center_y().child(el().grow(1.0)).child(copy);
    Some(col().key(format!("diagram-card-{id}")).w_full().gap(6.0).child(diagram).child(footer))
}

fn diagram_image(source: &str, style: &rune_kit::MarkdownStyle) -> Option<rune::Image> {
    let svg = rune_kit::mermaid::svg(source, style)?;
    let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
    let limits = rune::ImageLimits::new()
        .with_max_side(8192)
        .with_max_alloc(256 * 1024 * 1024)
        .with_first_frame_only(true)
        .with_mips(false);
    let image = cache.load_with_limits(svg.into_bytes(), limits);
    image.wait().ok()?;
    Some(image)
}

fn diagram_id(key: &str, source: &str) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    source.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_a_mermaid_diagram_to_an_image() {
        let light = session_view::palette::pal(false);
        let base = session_view::style::markdown_style(&light, light.text, 680.0);
        let paint = *base.diagram_paint();
        let style = base.diagram_surface(Color::WHITE, paint.surface_border, paint.cluster_fill);
        let image = diagram_image("sequenceDiagram\n  Alice->>Bob: Hi\n  Bob-->>Alice: Hello", &style).expect("diagram image");
        let [w, h] = image.wait().expect("decoded image");
        assert!(w > 0 && h > 0);
        let (_, _, rgba) = image.to_rgba().expect("rgba pixels");
        assert!(rgba.iter().any(|&b| b != 0));
    }
}
