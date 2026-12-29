use rune::Color;
use rune_kit::syntax::{Paint, Syntax, SyntaxSession, lang_for_path};

type Span = (usize, usize, &'static str);

fn token(kind: Syntax) -> &'static str {
    match kind {
        Syntax::Keyword | Syntax::Heading => "syntax-keyword",
        Syntax::String => "syntax-string",
        Syntax::Number => "syntax-constant",
        Syntax::Comment => "syntax-comment",
        Syntax::Type => "syntax-type",
        Syntax::Function => "syntax-primitive",
        Syntax::Property | Syntax::Variable => "syntax-variable",
        Syntax::Punctuation => "syntax-punctuation",
        Syntax::Inserted => "status-success",
        Syntax::Deleted => "status-danger",
        Syntax::Parameter => "syntax-parameter",
        Syntax::Link => "syntax-info",
        Syntax::Operator => "syntax-operator",
        Syntax::Regex => "syntax-regexp",
        Syntax::Attribute => "syntax-property",
        _ => "text-chrome",
    }
}

pub fn color(name: &str, dark: bool) -> Option<Color> {
    let kind = name.strip_prefix("syntax-")?;
    let syntax = &session_view::palette::pal(dark).syntax;
    Some(match kind {
        "keyword" => syntax.keyword,
        "string" => syntax.string,
        "constant" => syntax.constant,
        "comment" => syntax.comment,
        "type" => syntax.ty,
        "primitive" => syntax.primitive,
        "variable" => syntax.variable,
        "punctuation" => syntax.punctuation,
        "parameter" => syntax.parameter,
        "info" => syntax.info,
        "operator" => syntax.operator,
        "regexp" => syntax.regexp,
        "property" => syntax.property,
        _ => return None,
    })
}

fn lines(lang: &str, source: &str) -> Vec<Vec<Span>> {
    let mut session = SyntaxSession::new(Some(lang), source);
    session.flush();
    let mut runs = Vec::new();
    source
        .split('\n')
        .enumerate()
        .map(|(i, line)| {
            if session.line_highlights_into(i, &mut runs).is_none() {
                return Vec::new();
            }
            let utf16 = |byte: usize| line.get(..byte).map(|s| s.encode_utf16().count());
            runs.iter()
                .filter_map(|(range, paint)| match paint {
                    Paint::Kind(kind) => Some((utf16(range.start)?, utf16(range.end)?, token(*kind))),
                    Paint::Color(_) => None,
                })
                .collect()
        })
        .collect()
}

pub fn blocks(path: &str, sources: &[String]) -> Vec<Vec<Vec<Span>>> {
    let Some(lang) = lang_for_path(path) else { return Vec::new() };
    sources.iter().map(|source| lines(lang, source)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(path: &str, source: &str) -> Vec<(String, &'static str)> {
        let units: Vec<u16> = source.encode_utf16().collect();
        blocks(path, &[source.to_owned()])[0][0]
            .iter()
            .map(|(a, b, kind)| (String::from_utf16(&units[*a..*b]).unwrap().trim().to_owned(), *kind))
            .collect()
    }

    #[test]
    fn languages_follow_the_file_name() {
        assert!(kinds("a.rs", "fn main() {}").contains(&("fn".into(), "syntax-keyword")));
        assert!(kinds("a.py", "def main(): pass").contains(&("def".into(), "syntax-keyword")));
        assert!(!kinds("a.py", "fn main() {}").contains(&("fn".into(), "syntax-keyword")));
        assert!(blocks("LICENSE", &["fn main() {}".into()]).is_empty());
    }

    #[test]
    fn offsets_are_utf16() {
        assert!(kinds("a.rs", "/* 🎉 */ let x = 1;").contains(&("let".into(), "syntax-keyword")));
    }

    #[test]
    fn state_carries_between_lines_but_not_blocks() {
        let out = blocks("a.rs", &["/* a\nlet b */".into(), "let c = 1;".into()]);
        assert_eq!(out[0][1], vec![(0, 8, "syntax-comment")]);
        assert_eq!(out[1][0][0].2, "syntax-keyword");
    }

    #[test]
    fn every_token_has_a_color() {
        for name in ["keyword", "string", "constant", "comment", "type", "primitive", "variable", "punctuation", "parameter", "info", "operator", "regexp", "property"] {
            assert!(color(&format!("syntax-{name}"), true).is_some(), "{name}");
        }
    }
}
