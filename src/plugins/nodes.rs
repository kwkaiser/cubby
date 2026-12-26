use std::rc::Rc;

use rune::{El, TextStyle, Tx, col};
use rune_psychoscript::{Data, NodeArgs};
use session_view::palette::Pal;

use crate::app::App;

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
