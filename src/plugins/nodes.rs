use std::cell::RefCell;
use std::rc::Rc;

use rune::{El, Key, KeyEvent, TextEdit, TextStyle, Tx, col};
use rune_psychoscript::{Data, NodeArgs};
use session_view::palette::Pal;

use crate::app::App;

thread_local! {
    static FIELD_SNAPSHOT: RefCell<Option<TextEdit>> = const { RefCell::new(None) };
}

pub fn with_field_snapshot<R>(edit: TextEdit, f: impl FnOnce() -> R) -> R {
    FIELD_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(edit));
    let out = f();
    FIELD_SNAPSHOT.with(|slot| *slot.borrow_mut() = None);
    out
}

fn pal(a: &NodeArgs) -> Pal {
    *session_view::palette::pal(a.dark())
}

fn body_font(a: &NodeArgs) -> Option<TextStyle> {
    let base = session_view::style::MD;
    let sized = match a.data("size") {
        Some(Data::String(s)) => match s.as_str() {
            "small" => Some((12.0, 18.0)),
            "normal" => Some((13.0, 20.0)),
            "large" => Some((14.0, 22.0)),
            _ => None,
        },
        Some(Data::Number(n)) if n.is_finite() && n > 0.0 => Some((n as f32, n as f32 * 1.5)),
        Some(Data::Integer(n)) if n > 0 => Some((n as f32, n as f32 * 1.5)),
        _ => None,
    };
    let lh = a.number("lineHeight").filter(|n| n.is_finite() && *n > 0.0).map(|n| n as f32);
    match (sized, lh) {
        (Some((size, line)), over) => Some(TextStyle::new(size, base.weight).lh(over.unwrap_or(line))),
        (None, Some(line)) => Some(base.lh(line)),
        (None, None) => None,
    }
}

fn render(p: &Pal, source: &str, ink: rune::Color, width: f32, font: Option<TextStyle>, selectable: bool, streaming: bool) -> El {
    let mut style = session_view::style::markdown_style(p, ink, width);
    if let Some(font) = font {
        style = style.body_font(font);
    }
    session_view::style::markdown_plugin::<App>(p, source, streaming, style, &[], selectable, false, None)
}

pub fn markdown(a: &mut NodeArgs) -> Result<El, String> {
    let p = pal(a);
    let source = a.string("source").unwrap_or_default().to_owned();
    let width = a.number("w").map_or_else(session_view::style::content_w, |w| w as f32);
    let ink = a.color("color").unwrap_or(p.text);
    let font = body_font(a);
    let selectable = !matches!(a.data("selectable"), Some(Data::Bool(false)));
    let streaming = a.flag("streaming");
    if let Some(press) = a.press_later("onLink") {
        let on_link = Rc::new(move |app: &mut App, url: &str, tx: &mut Tx| {
            press.run(app, tx, vec![("href", Data::String(url.to_owned()))]);
        }) as Rc<dyn Fn(&mut App, &str, &mut Tx)>;
        let mut style = session_view::style::markdown_style(&p, ink, width);
        if let Some(font) = font {
            style = style.body_font(font);
        }
        return Ok(session_view::style::markdown_plugin::<App>(&p, &source, streaming, style, &[], selectable, true, Some(on_link)));
    }
    Ok(render(&p, &source, ink, width, font, selectable, streaming))
}

fn handed_key(name: &str, ev: &KeyEvent) -> bool {
    let text_match = |want: &str| match &ev.key {
        Key::Text(t) => t.eq_ignore_ascii_case(want),
        Key::Command(c) => c.to_string().eq_ignore_ascii_case(want),
        _ => false,
    };
    match name {
        "Escape" | "Esc" => ev.key == Key::Escape && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd,
        "Enter" | "Return" => ev.key == Key::Enter && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd && !ev.mods.shift,
        "Mod+Enter" => ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt,
        "Ctrl+Enter" => ev.key == Key::Enter && ev.mods.ctrl && !ev.mods.shift && !ev.mods.alt,
        "Alt+Enter" => ev.key == Key::Enter && ev.mods.alt && !ev.mods.shift && !ev.mods.ctrl,
        "Tab" => ev.key == Key::Tab && !ev.mods.shift && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd,
        "Shift+Tab" => ev.key == Key::Tab && ev.mods.shift && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd,
        "Mod+S" => (ev.mods.cmd || ev.key == Key::Command('s')) && text_match("s"),
        _ => false,
    }
}

pub fn field(a: &mut NodeArgs) -> Result<El, String> {
    let p = pal(a);
    let edit = FIELD_SNAPSHOT.with(|slot| slot.borrow().clone()).unwrap_or_default();
    let font = if a.flag("mono") {
        TextStyle::new(13.0, 440.0).mono().lh(20.0)
    } else {
        TextStyle::new(13.0, 440.0).lh(18.0)
    };
    let multiline = a.flag("multiline");
    let read_only = a.flag("readOnly");
    let mut input = session_view::style::field(&edit, font)
        .key("plugin-field")
        .label("Comment editor")
        .placeholder(a.string("placeholder").unwrap_or_default().to_owned(), p.faint)
        .selection_style(p.field_selection)
        .color(p.text)
        .read_only(read_only)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    if multiline {
        input = input.return_inserts_newline(true).line_home_end(true);
    }
    let keys: Vec<String> = match a.data("keys") {
        Some(Data::List(list)) => list.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    };
    let on_submit = a.press_later("onSubmit");
    let on_key = a.press_later("onKey");
    if !read_only {
        input = input.on_edit(|app: &mut App| &mut app.plugin_field);
        if let Some(press) = on_submit.clone() {
            input = input.on_submit(move |app: &mut App, tx: &mut Tx| {
                let text = app.plugin_field.text.clone();
                press.run(app, tx, vec![("text", Data::String(text))]);
            });
        }
        if !keys.is_empty() && let Some(press) = on_key {
            input = input.on_input_key(move |app: &mut App, ev: &KeyEvent, tx: &mut Tx| {
                let Some(name) = keys.iter().find(|name| handed_key(name, ev)) else { return false };
                let text = app.plugin_field.text.clone();
                press.run(app, tx, vec![("keyName", Data::String(name.clone())), ("text", Data::String(text))]);
                true
            });
        }
    }
    Ok(input)
}

pub fn code(a: &mut NodeArgs) -> Result<El, String> {
    let p = pal(a);
    let content = a.string("content").or_else(|| a.content()).unwrap_or_default().to_owned();
    let lang = a.string("language").unwrap_or_default().trim().to_owned();
    let longest = content.lines().map(|l| l.matches('`').count()).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let source = format!("{fence}{lang}\n{}\n{fence}", content.trim_end_matches('\n'));
    let el = col().w_full().child(render(&p, &source, p.text, session_view::style::content_w(), None, true, false));
    Ok(match a.string("key") {
        Some(k) => el.key(k.to_owned()),
        None => el,
    })
}
