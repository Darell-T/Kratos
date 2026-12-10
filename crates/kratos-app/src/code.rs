//! Code as text: a small Rust highlighter, and the colors and font code is drawn in. The colors come from the user's
//! Zed theme when it is for the window's appearance (see `zed`), and from Kratos's own palette for that appearance
//! otherwise.

use std::ops::Range;

use gpui::{
    Div, FontStyle, HighlightStyle, Hsla, InteractiveElement, ParentElement, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledText, div, px, rgb,
};

use crate::theme::{self, Appearance};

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

/// Kratos's own colors for code on one appearance: the plain text, each token's color and whether it is italic in the
/// order of `Token::ALL`, and the terminal's sixteen.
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
    /// Kratos's own look for code on `appearance`: warm and quiet, to sit on the glass.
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

    /// The columns in a scrolling area: the gutter stays put while the code scrolls sideways under long lines, and
    /// both scroll up and down together.
    pub(crate) fn scrolling(self, scroll: &ScrollHandle) -> Stateful<Div> {
        // Each scroll area moves only along its own axis, so a sideways flick never scrolls the page and the reverse.
        let mut code = div()
            .id("code-columns")
            .flex_1()
            .min_w_0()
            // A row, so the code column takes the width of its longest line.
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
