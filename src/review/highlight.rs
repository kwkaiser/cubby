use std::ops::Range;

use rune::Color;
use rune_kit::syntax::{Paint, Syntax, SyntaxSession, lang_for_path};
use session_view::palette::Pal;

pub type Spans = Vec<(Range<usize>, Syntax)>;

pub fn color(p: &Pal, kind: Syntax) -> Color {
    let code = &p.syntax;
    match kind {
        Syntax::Keyword | Syntax::Heading => code.keyword,
        Syntax::String => code.string,
        Syntax::Number => code.constant,
        Syntax::Comment => code.comment,
        Syntax::Type => code.ty,
        Syntax::Function => code.primitive,
        Syntax::Property | Syntax::Variable => code.variable,
        Syntax::Punctuation => code.punctuation,
        Syntax::Inserted => p.success,
        Syntax::Deleted => p.danger,
        Syntax::Parameter => code.parameter,
        Syntax::Link => code.info,
        Syntax::Operator => code.operator,
        Syntax::Regex => code.regexp,
        Syntax::Attribute => code.property,
        _ => p.text,
    }
}

fn lines(lang: &str, source: &str) -> Vec<Spans> {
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
            runs.iter()
                .filter_map(|(range, paint)| match paint {
                    Paint::Kind(kind) if line.get(range.clone()).is_some() => Some((range.clone(), *kind)),
                    _ => None,
                })
                .collect()
        })
        .collect()
}

pub fn blocks(path: &str, sources: &[String]) -> Vec<Vec<Spans>> {
    let Some(lang) = lang_for_path(path) else { return Vec::new() };
    sources.iter().map(|source| lines(lang, source)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(path: &str, source: &str) -> Vec<(String, Syntax)> {
        blocks(path, &[source.to_owned()])[0][0].iter().map(|(range, kind)| (source[range.clone()].trim().to_owned(), *kind)).collect()
    }

    #[test]
    fn languages_follow_the_file_name() {
        assert!(kinds("a.rs", "fn main() {}").contains(&("fn".into(), Syntax::Keyword)));
        assert!(kinds("a.py", "def main(): pass").contains(&("def".into(), Syntax::Keyword)));
        assert!(!kinds("a.py", "fn main() {}").contains(&("fn".into(), Syntax::Keyword)));
        assert!(blocks("LICENSE", &["fn main() {}".into()]).is_empty());
    }

    #[test]
    fn state_carries_between_lines_but_not_blocks() {
        let out = blocks("a.rs", &["/* a\nlet b */".into(), "let c = 1;".into()]);
        assert_eq!(out[0][1], vec![(0..8, Syntax::Comment)]);
        assert_eq!(out[1][0][0].1, Syntax::Keyword);
    }
}
