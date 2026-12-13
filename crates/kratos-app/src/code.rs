use std::ops::Range;

use gpui::{
    Div, FontStyle, HighlightStyle, Hsla, InteractiveElement, ParentElement, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledText, div, px, rgb,
};

use crate::theme::{self, Appearance};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    Keyword,
    Type,
    Function,
    String,
    Number,
    Comment,
    Operator,
    Punctuation,
    Property,
    SelfValue,
    Constant,
    Boolean,
}

impl Token {
    pub(crate) const ALL: [(Self, &'static str); 12] = [
        (Self::Keyword, "keyword"),
        (Self::Type, "type"),
        (Self::Function, "function"),
        (Self::String, "string"),
        (Self::Number, "number"),
        (Self::Comment, "comment"),
        (Self::Operator, "operator"),
        (Self::Punctuation, "punctuation"),
        (Self::Property, "property"),
        (Self::SelfValue, "variable.special"),
        (Self::Constant, "constant"),
        (Self::Boolean, "boolean"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Paint {
    pub(crate) color: Hsla,
    pub(crate) italic: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CodeStyle {
    pub(crate) font: SharedString,
    pub(crate) size: f32,
    pub(crate) spacing: f32,
    pub(crate) plain: Hsla,
    pub(crate) line_number: Hsla,
    pub(crate) surface: Option<Hsla>,
    pub(crate) tokens: [Paint; 12],
    pub(crate) terminal_font: SharedString,
    pub(crate) ansi: [Hsla; 16],
}

struct Colors {
    plain: u32,
    tokens: [(u32, bool); 12],
    ansi: [u32; 16],
}

const DARK: Colors = Colors {
    plain: 0xCFC9BC,
    tokens: [
        (0xD7A26E, false),
        (0x8DBDAE, false),
        (0xE8DCC2, false),
        (0xAFC98D, false),
        (0xC9A0DC, false),
        (0x7D786E, true),
        (0xC2A27E, false),
        (0x8F897E, false),
        (0xCFC9BC, false),
        (0xD7A26E, true),
        (0xC9A0DC, false),
        (0xC9A0DC, false),
    ],
    ansi: [
        0x3A3731, 0xF07A68, 0x8FCB8A, 0xE3C07A, 0x82A8E6, 0xC79BD8, 0x74C2BC, 0xCFC9BA, 0x6B665C,
        0xFF9A86, 0xAADFA4, 0xF5D597, 0xA3C0F2, 0xDDB6EA, 0x96DAD4, 0xF2EEE3,
    ],
};

const LIGHT: Colors = Colors {
    plain: 0x3E3A32,
    tokens: [
        (0x9C5A1A, false),
        (0x2B7064, false),
        (0x2A2620, false),
        (0x4E7A2A, false),
        (0x8346A0, false),
        (0x8C867A, true),
        (0x87643C, false),
        (0x7A7468, false),
        (0x3E3A32, false),
        (0x9C5A1A, true),
        (0x8346A0, false),
        (0x8346A0, false),
    ],
    ansi: [
        0x22201B, 0xB8432F, 0x3E7D35, 0x8A6A00, 0x2F5DA8, 0x8346A0, 0x23766F, 0x7A7468, 0x5C584F,
        0xCC5540, 0x4B9442, 0xA37E00, 0x3F70C2, 0x9A5BB8, 0x2E8D85, 0xA39D90,
    ],
};

impl CodeStyle {
    pub(crate) fn kratos(appearance: Appearance) -> Self {
        let colors = match appearance {
            Appearance::Dark => &DARK,
            Appearance::Light => &LIGHT,
        };
        let color = |hex: u32| -> Hsla { rgb(hex).into() };
        Self {
            font: theme::MONO_FONT.into(),
            size: 12.5,
            spacing: 1.6,
            plain: color(colors.plain),
            line_number: theme::text_faint().into(),
            surface: None,
            tokens: colors.tokens.map(|(hex, italic)| Paint {
                color: color(hex),
                italic,
            }),
            terminal_font: theme::MONO_FONT.into(),
            ansi: colors.ansi.map(color),
        }
    }

    pub(crate) fn paint(&self, token: Token) -> Paint {
        let index = Token::ALL
            .iter()
            .position(|&(each, _)| each == token)
            .expect("ALL lists every token");
        self.tokens[index]
    }

    pub(crate) fn line_height(&self) -> f32 {
        (self.size * self.spacing).round()
    }

    pub(crate) fn line(&self, text: &str, mark: Option<(Range<usize>, Hsla)>) -> StyledText {
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> = highlight(text)
            .into_iter()
            .map(|(range, token)| {
                let paint = self.paint(token);
                let style = HighlightStyle {
                    color: Some(paint.color),
                    font_style: paint.italic.then_some(FontStyle::Italic),
                    ..HighlightStyle::default()
                };
                (range, style)
            })
            .collect();
        if let Some((range, background)) = mark.filter(|(range, _)| !range.is_empty()) {
            highlights = with_background(highlights, range, background);
        }
        StyledText::new(SharedString::from(text.to_owned())).with_highlights(highlights)
    }
}

pub(crate) struct Columns {
    pub(crate) gutter: Div,
    pub(crate) code: Div,
}

impl Columns {
    pub(crate) fn new(style: &CodeStyle) -> Self {
        let column = || {
            div()
                .flex()
                .flex_col()
                .font_family(style.font.clone())
                .text_size(px(style.size))
        };
        Self {
            gutter: column(),
            code: column(),
        }
    }

    pub(crate) fn row(self, gutter: Div, code: Div) -> Self {
        Self {
            gutter: self.gutter.child(gutter),
            code: self.code.child(code),
        }
    }

    pub(crate) fn scrolling(self, scroll: &ScrollHandle) -> Stateful<Div> {
        let mut code = div()
            .id("code-columns")
            .flex_1()
            .min_w_0()
            .flex()
            .overflow_x_scroll()
            .child(self.code.flex_none().min_w_full());
        code.style().restrict_scroll_to_axis = Some(true);
        let mut page = div()
            .id("code-page")
            .track_scroll(scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .py(px(8.))
                    .child(self.gutter.flex_none())
                    .child(code),
            );
        page.style().restrict_scroll_to_axis = Some(true);
        page
    }
}

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "fn",
    "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "static", "struct", "super", "trait", "type", "unsafe", "use", "where", "while",
];
const OPERATORS: &str = "=+-*/<>!&|%^?";
const PUNCTUATION: &str = "()[]{},;.:";

pub(crate) fn highlight(line: &str) -> Vec<(Range<usize>, Token)> {
    let mut tokens = Vec::new();
    let mut cursor = 0;
    while let Some(ch) = line[cursor..].chars().next() {
        if line[cursor..].starts_with("//") {
            tokens.push((cursor..line.len(), Token::Comment));
            break;
        }
        let (end, token) = next_token(line, cursor, ch);
        tokens.extend(token.map(|token| (cursor..end, token)));
        cursor = end;
    }
    tokens
}

fn next_token(line: &str, start: usize, ch: char) -> (usize, Option<Token>) {
    if ch == '"' {
        let end = line[start + 1..]
            .find('"')
            .map_or(line.len(), |offset| start + 2 + offset);
        return (end, Some(Token::String));
    }
    if ch.is_alphanumeric() || ch == '_' {
        let end = word_end(line, start, ch.is_ascii_digit());
        let token = if ch.is_ascii_digit() {
            Some(Token::Number)
        } else if ch.is_alphabetic() || ch == '_' {
            word_token(line, start..end)
        } else {
            None
        };
        return (end, token);
    }
    if OPERATORS.contains(ch) {
        let end = line[start..]
            .find(|c: char| !OPERATORS.contains(c))
            .map_or(line.len(), |offset| start + offset);
        return (end, Some(Token::Operator));
    }
    (
        start + ch.len_utf8(),
        PUNCTUATION.contains(ch).then_some(Token::Punctuation),
    )
}

fn word_token(line: &str, range: Range<usize>) -> Option<Token> {
    let word = &line[range.clone()];
    if let Some((_, token)) = [
        ("self", Token::SelfValue),
        ("true", Token::Boolean),
        ("false", Token::Boolean),
    ]
    .into_iter()
    .find(|&(special, _)| special == word)
    {
        return Some(token);
    }
    if KEYWORDS.contains(&word) {
        return Some(Token::Keyword);
    }
    if word.len() > 1
        && word
            .bytes()
            .all(|byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_'))
    {
        return Some(Token::Constant);
    }
    if word.starts_with(char::is_uppercase) {
        return Some(Token::Type);
    }
    if ["(", "::<", "!"]
        .iter()
        .any(|prefix| line[range.end..].starts_with(prefix))
    {
        return Some(Token::Function);
    }
    line[..range.start]
        .ends_with('.')
        .then_some(Token::Property)
}

fn word_end(line: &str, start: usize, dots: bool) -> usize {
    line[start..]
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || (dots && c == '.')))
        .map_or(line.len(), |end| start + end)
}

pub(crate) fn interval_cuts<T>(
    bounds: Range<usize>,
    spans: &[(Range<usize>, T)],
) -> Vec<Range<usize>> {
    let mut cuts = Vec::with_capacity(2 + spans.len() * 2);
    cuts.extend([bounds.start, bounds.end]);
    for (range, _) in spans {
        cuts.extend([range.start, range.end]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter(|pair| pair[0] < pair[1])
        .map(|pair| pair[0]..pair[1])
        .collect()
}

pub(crate) fn covering<'a, T>(
    spans: &'a [(Range<usize>, T)],
    piece: &Range<usize>,
) -> impl Iterator<Item = &'a T> {
    spans
        .iter()
        .filter(move |(range, _)| range.start <= piece.start && piece.end <= range.end)
        .map(|(_, value)| value)
}

fn with_background(
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    range: Range<usize>,
    background: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    interval_cuts(range.clone(), &highlights)
        .into_iter()
        .filter_map(|piece| {
            let style = covering(&highlights, &piece).next().copied();
            let marked = range.start <= piece.start && piece.end <= range.end;
            if style.is_none() && !marked {
                return None;
            }
            let mut style = style.unwrap_or_default();
            if marked {
                style.background_color = Some(background);
            }
            Some((piece, style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_is_colored_by_kind() {
        let line = r#"    pub fn card(&self) -> Div { self.go(WIDTH, 1.5, "a", true).x } // done"#;
        let kinds: Vec<(&str, Token)> = highlight(line)
            .into_iter()
            .map(|(range, token)| (&line[range], token))
            .collect();
        assert_eq!(
            kinds,
            [
                ("pub", Token::Keyword),
                ("fn", Token::Keyword),
                ("card", Token::Function),
                ("(", Token::Punctuation),
                ("&", Token::Operator),
                ("self", Token::SelfValue),
                (")", Token::Punctuation),
                ("->", Token::Operator),
                ("Div", Token::Type),
                ("{", Token::Punctuation),
                ("self", Token::SelfValue),
                (".", Token::Punctuation),
                ("go", Token::Function),
                ("(", Token::Punctuation),
                ("WIDTH", Token::Constant),
                (",", Token::Punctuation),
                ("1.5", Token::Number),
                (",", Token::Punctuation),
                ("\"a\"", Token::String),
                (",", Token::Punctuation),
                ("true", Token::Boolean),
                (")", Token::Punctuation),
                (".", Token::Punctuation),
                ("x", Token::Property),
                ("}", Token::Punctuation),
                ("// done", Token::Comment),
            ]
        );
    }

    #[test]
    fn a_background_splits_the_colors_it_crosses() {
        let style = HighlightStyle {
            color: Some(Hsla::white()),
            ..HighlightStyle::default()
        };
        let pieces = with_background(vec![(0..6, style)], 3..9, Hsla::black());
        let ranges: Vec<_> = pieces.iter().map(|(range, _)| range.clone()).collect();
        assert_eq!(ranges, [0..3, 3..6, 6..9]);
        assert_eq!(pieces[0].1.background_color, None);
        assert_eq!(pieces[1].1.color, Some(Hsla::white()));
        assert!(pieces[1].1.background_color.is_some() && pieces[2].1.background_color.is_some());
    }
}
