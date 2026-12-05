//! Code as text: a small Rust highlighter, and the colors and font code is drawn in. The colors come from the user's
//! Zed theme when there is one (see `zed`), and from Kratos's own palette otherwise.

use std::ops::Range;

use gpui::{
    Div, FontStyle, HighlightStyle, Hsla, ParentElement, SharedString, Styled, StyledText, div, px,
    rgb,
};

use crate::theme;

/// What a stretch of Rust is, for coloring. The kinds are the ones Zed themes color.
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
    /// `self`, which Zed themes draw apart from other variables.
    SelfValue,
    Constant,
    Boolean,
}

impl Token {
    /// Every token, with its name in a Zed theme's `syntax` table.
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

/// How one kind of token is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Paint {
    pub(crate) color: Hsla,
    pub(crate) italic: bool,
}

/// The font and colors code is drawn in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CodeStyle {
    pub(crate) font: SharedString,
    pub(crate) size: f32,
    /// Line height as a multiple of the font size.
    pub(crate) spacing: f32,
    pub(crate) plain: Hsla,
    pub(crate) line_number: Hsla,
    /// What code sits on, if the theme says; the panel's own glass otherwise.
    pub(crate) surface: Option<Hsla>,
    /// One paint per token, in the order of `Token::ALL`.
    pub(crate) tokens: [Paint; 12],
    /// The terminal's font, and its sixteen colors: black, red, green, yellow, blue, magenta, cyan and white, then
    /// the bright eight in the same order.
    pub(crate) terminal_font: SharedString,
    pub(crate) ansi: [Hsla; 16],
}

impl Default for CodeStyle {
    /// Kratos's own palette: warm and quiet, to sit on the glass.
    fn default() -> Self {
        let paint = |hex: u32, italic| Paint {
            color: rgb(hex).into(),
            italic,
        };
        Self {
            font: theme::MONO_FONT.into(),
            size: 12.5,
            spacing: 1.6,
            plain: rgb(0xCFC9BC).into(),
            line_number: theme::text_faint().into(),
            surface: None,
            tokens: [
                paint(0xD7A26E, false),
                paint(0x8DBDAE, false),
                paint(0xE8DCC2, false),
                paint(0xAFC98D, false),
                paint(0xC9A0DC, false),
                paint(0x7D786E, true),
                paint(0xC2A27E, false),
                paint(0x8F897E, false),
                paint(0xCFC9BC, false),
                paint(0xD7A26E, true),
                paint(0xC9A0DC, false),
                paint(0xC9A0DC, false),
            ],
            terminal_font: theme::MONO_FONT.into(),
            ansi: [
                0x3A3731, 0xF07A68, 0x8FCB8A, 0xE3C07A, 0x82A8E6, 0xC79BD8, 0x74C2BC, 0xCFC9BA,
                0x6B665C, 0xFF9A86, 0xAADFA4, 0xF5D597, 0xA3C0F2, 0xDDB6EA, 0x96DAD4, 0xF2EEE3,
            ]
            .map(|hex| rgb(hex).into()),
        }
    }
}

impl CodeStyle {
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

    /// One line of code, colored, with `mark` (a range and a background) laid over it if given.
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

/// Code in two columns that line up row for row: the gutter (line numbers and marks), which stays put, and the code,
/// which scrolls sideways under long lines.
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

    /// Adds one row: its gutter part and its code part, which must be the same height.
    pub(crate) fn row(self, gutter: Div, code: Div) -> Self {
        Self {
            gutter: self.gutter.child(gutter),
            code: self.code.child(code),
        }
    }
}

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "fn",
    "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "static", "struct", "super", "trait", "type", "unsafe", "use", "where", "while",
];
const OPERATORS: &str = "=+-*/<>!&|%^?";
const PUNCTUATION: &str = "()[]{},;.:";

/// The colored stretches of one line of Rust. Anything not listed keeps the plain code color.
pub(crate) fn highlight(line: &str) -> Vec<(Range<usize>, Token)> {
    let mut tokens = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some((start, char)) = chars.next() {
        if line[start..].starts_with("//") {
            tokens.push((start..line.len(), Token::Comment));
            break;
        }
        let end = if char == '"' {
            chars
                .find(|&(_, c)| c == '"')
                .map_or(line.len(), |(end, _)| end + 1)
        } else if char.is_alphanumeric() || char == '_' {
            word_end(line, start, char.is_ascii_digit())
        } else if OPERATORS.contains(char) {
            line[start..]
                .find(|c: char| !OPERATORS.contains(c))
                .map_or(line.len(), |end| start + end)
        } else {
            start + char.len_utf8()
        };
        while chars.next_if(|&(index, _)| index < end).is_some() {}
        let token = match char {
            '"' => Some(Token::String),
            _ if char.is_ascii_digit() => Some(Token::Number),
            _ if char.is_alphabetic() || char == '_' => word_token(line, start..end),
            _ if OPERATORS.contains(char) => Some(Token::Operator),
            _ if PUNCTUATION.contains(char) => Some(Token::Punctuation),
            _ => None,
        };
        tokens.extend(token.map(|token| (start..end, token)));
    }
    tokens
}

/// What the word at `range` of `line` is, from the word itself and what is around it.
fn word_token(line: &str, range: Range<usize>) -> Option<Token> {
    let word = &line[range.clone()];
    let before = &line[..range.start];
    let after = &line[range.end..];
    let shouting = word.len() > 1
        && word
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if word == "self" {
        Some(Token::SelfValue)
    } else if word == "true" || word == "false" {
        Some(Token::Boolean)
    } else if KEYWORDS.contains(&word) {
        Some(Token::Keyword)
    } else if shouting {
        Some(Token::Constant)
    } else if word.starts_with(char::is_uppercase) {
        Some(Token::Type)
    } else if after.starts_with('(') || after.starts_with("::<") || after.starts_with('!') {
        Some(Token::Function)
    } else if before.ends_with('.') {
        Some(Token::Property)
    } else {
        None
    }
}

/// Where the word (letters, digits, underscores, and dots if `dots`, as in a number) starting at `start` ends.
fn word_end(line: &str, start: usize, dots: bool) -> usize {
    line[start..]
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || (dots && c == '.')))
        .map_or(line.len(), |end| start + end)
}

/// Lays `background` over `range`, splitting the colored stretches it crosses so each keeps its own color.
fn with_background(
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    range: Range<usize>,
    background: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut cuts = vec![range.start, range.end];
    for (stretch, _) in &highlights {
        cuts.extend([stretch.start, stretch.end]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|pair| {
            let piece = pair[0]..pair[1];
            let style = highlights
                .iter()
                .find(|(stretch, _)| stretch.start <= piece.start && piece.end <= stretch.end)
                .map(|(_, style)| *style);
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
