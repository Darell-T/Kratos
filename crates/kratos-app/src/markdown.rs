//! Markdown in an agent's replies: paragraphs, headings, lists, quotes, links, inline code, and code blocks with a
//! copy button. A reply is parsed again each time more of it arrives, so an unfinished block draws as far as it got.

use std::ops::Range;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Div, FontStyle, FontWeight, Hsla, InteractiveElement, InteractiveText, IntoElement,
    ParentElement, Rgba, SharedString, StatefulInteractiveElement, StrikethroughStyle, Styled,
    StyledText, TextRun, UnderlineStyle, div, font, px,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::{
    agent::{Act, OnAct},
    assets::Icon,
    code::CodeStyle,
    theme,
};

/// The size of an agent reply's text.
pub(crate) const TEXT_SIZE: f32 = 14.5;
const LINE_HEIGHT: f32 = 23.;

/// What a reply is drawn with, and what its buttons do.
pub(crate) struct Scope<'a> {
    pub(crate) style: &'a CodeStyle,
    pub(crate) act: &'a OnAct,
    /// The copy button that was just pressed, which shows a check for a moment.
    pub(crate) copied: Option<&'a SharedString>,
    /// The agent's color, for its working ring: that of the company that made the thread's model.
    pub(crate) agent_color: Rgba,
    pub(crate) code: InlineCode,
    /// The size of plain text. Headings are a step or two bigger.
    pub(crate) text_size: f32,
}

/// How code inside a line of text looks. Both use the code font on a faint chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineCode {
    /// Tinted toward the accent, so a name stands out in a chat reply.
    Tinted,
    /// In the text's own color, as GitHub shows it, for text that holds code on almost every line.
    Plain,
}

/// A block of a reply.
#[derive(Debug, PartialEq)]
enum Block {
    Paragraph(Inline),
    Heading(HeadingLevel, Inline),
    Code {
        language: String,
        text: String,
    },
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Rule,
}

/// Running text, with the stretches that are marked up.
#[derive(Debug, Default, PartialEq)]
struct Inline {
    text: String,
    marks: Vec<(Range<usize>, Mark)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Mark {
    Strong,
    Emphasis,
    Strike,
    Code,
    Link(String),
}

impl Mark {
    /// The mark `tag` opens, if it marks up running text.
    fn opened(tag: Tag) -> Option<Self> {
        match tag {
            Tag::Strong => Some(Self::Strong),
            Tag::Emphasis => Some(Self::Emphasis),
            Tag::Strikethrough => Some(Self::Strike),
            Tag::Link { dest_url, .. } => Some(Self::Link(dest_url.to_string())),
            _ => None,
        }
    }
}

/// The text an event adds to a run of text.
fn plain<'a>(event: &'a Event) -> &'a str {
    match event {
        Event::Text(text) | Event::InlineHtml(text) | Event::InlineMath(text) => text,
        Event::SoftBreak => " ",
        Event::HardBreak => "\n",
        _ => "",
    }
}

fn parse(text: &str) -> Vec<Block> {
    let mut events = Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH).peekable();
    blocks(&mut events, None)
}

type Events<'a> = std::iter::Peekable<Parser<'a>>;

/// The blocks up to `until`, which is consumed, or to the end.
fn blocks(events: &mut Events, until: Option<TagEnd>) -> Vec<Block> {
    let mut found = Vec::new();
    loop {
        // A tight list's items hold their text without a paragraph around it.
        if events.peek().is_some_and(is_inline) {
            found.push(Block::Paragraph(inline(events, None)));
            continue;
        }
        match events.next() {
            None => break,
            Some(Event::End(end)) if Some(end) == until => break,
            Some(Event::Start(tag)) => found.extend(block(events, tag)),
            Some(Event::Rule) => found.push(Block::Rule),
            Some(_) => {}
        }
    }
    found
}

/// The block `tag` starts, read to its end. A tag that starts no block Kratos draws leaves its contents to the
/// blocks around it.
fn block(events: &mut Events, tag: Tag) -> Option<Block> {
    Some(match tag {
        Tag::Paragraph => Block::Paragraph(inline(events, Some(TagEnd::Paragraph))),
        Tag::Heading { level, .. } => {
            Block::Heading(level, inline(events, Some(TagEnd::Heading(level))))
        }
        Tag::CodeBlock(kind) => code_block(events, kind),
        Tag::List(start) => list(events, start),
        Tag::BlockQuote(kind) => Block::Quote(blocks(events, Some(TagEnd::BlockQuote(kind)))),
        _ => return None,
    })
}

fn code_block(events: &mut Events, kind: CodeBlockKind) -> Block {
    let language = match kind {
        CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("").to_owned(),
        CodeBlockKind::Indented => String::new(),
    };
    let mut text = String::new();
    for event in events.by_ref() {
        match event {
            Event::Text(part) => text.push_str(&part),
            Event::End(TagEnd::CodeBlock) => break,
            _ => {}
        }
    }
    Block::Code {
        language,
        text: text.trim_end_matches('\n').to_owned(),
    }
}

fn list(events: &mut Events, start: Option<u64>) -> Block {
    let mut items = Vec::new();
    while let Some(event) = events.next() {
        match event {
            Event::Start(Tag::Item) => items.push(blocks(events, Some(TagEnd::Item))),
            Event::End(TagEnd::List(_)) => break,
            _ => {}
        }
    }
    Block::List { start, items }
}

fn is_inline(event: &Event) -> bool {
    match event {
        Event::Text(_)
        | Event::Code(_)
        | Event::SoftBreak
        | Event::HardBreak
        | Event::InlineHtml(_)
        | Event::InlineMath(_) => true,
        Event::Start(tag) => matches!(
            tag,
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. }
        ),
        Event::End(end) => matches!(
            end,
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link
        ),
        _ => false,
    }
}

/// Running text up to `until`, which is consumed; with no `until`, up to the next block.
fn inline(events: &mut Events, until: Option<TagEnd>) -> Inline {
    let mut inline = Inline::default();
    let mut open: Vec<(usize, Mark)> = Vec::new();
    // With no `until`, the text runs to the first event that starts a block.
    while let Some(event) = events.next_if(|event| until.is_some() || is_inline(event)) {
        let start = inline.text.len();
        match event {
            Event::End(end) if Some(end) == until => break,
            Event::Start(tag) => open.extend(Mark::opened(tag).map(|mark| (start, mark))),
            Event::End(
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link,
            ) => {
                inline
                    .marks
                    .extend(open.pop().map(|(from, mark)| (from..start, mark)));
            }
            Event::Code(code) => {
                inline.text.push_str(&code);
                inline.marks.push((start..inline.text.len(), Mark::Code));
            }
            event => inline.text.push_str(plain(&event)),
        }
    }
    // Marks a reply has opened but not yet closed run to the end of what has arrived.
    let end = inline.text.len();
    inline
        .marks
        .extend(open.into_iter().map(|(from, mark)| (from..end, mark)));
    inline
}

/// A reply's text, drawn. `at` (the entry and the step) keeps its buttons apart from other replies'.
pub(crate) fn render(text: &str, at: (usize, usize), scope: &Scope) -> Div {
    let mut counter = 0;
    column(&parse(text), at, &mut counter, scope)
}

fn column(blocks: &[Block], at: (usize, usize), counter: &mut usize, scope: &Scope) -> Div {
    div().flex().flex_col().gap(px(10.)).children(
        blocks
            .iter()
            .map(|block| block_element(block, at, counter, scope)),
    )
}

fn block_element(
    block: &Block,
    at: (usize, usize),
    counter: &mut usize,
    scope: &Scope,
) -> AnyElement {
    *counter += 1;
    let id = format!("md-{}-{}-{}", at.0, at.1, counter);
    match block {
        Block::Paragraph(inline) => {
            paragraph(inline, id, scope.text_size, FontWeight::NORMAL, scope.code)
        }
        Block::Heading(level, inline) => {
            let size = match level {
                HeadingLevel::H1 => scope.text_size + 3.5,
                HeadingLevel::H2 => scope.text_size + 2.,
                _ => scope.text_size + 0.5,
            };
            div()
                .pt(px(4.))
                .child(paragraph(
                    inline,
                    id,
                    size,
                    FontWeight::SEMIBOLD,
                    scope.code,
                ))
                .into_any_element()
        }
        Block::Code { language, text } => code(language, text, id.into(), scope).into_any_element(),
        Block::List { start, items } => div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(items.iter().enumerate().map(|(index, item)| {
                let marker = match start {
                    Some(first) => format!("{}.", first + index as u64),
                    None => "•".to_owned(),
                };
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .w(px(20.))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .pr(px(4.))
                            .text_size(px(scope.text_size))
                            .line_height(px(scope.text_size * LINE_HEIGHT / TEXT_SIZE))
                            .text_color(theme::text_muted())
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(column(item, at, counter, scope)),
                    )
            }))
            .into_any_element(),
        Block::Quote(inner) => div()
            .pl(px(12.))
            .border_l_2()
            .border_color(theme::ink(0.15))
            .text_color(theme::text_soft())
            .child(column(inner, at, counter, scope))
            .into_any_element(),
        Block::Rule => div()
            .h(px(1.))
            .my(px(4.))
            .bg(theme::divider())
            .into_any_element(),
    }
}

fn paragraph(
    inline: &Inline,
    id: String,
    size: f32,
    weight: FontWeight,
    code: InlineCode,
) -> AnyElement {
    let base = font(theme::UI_FONT);
    let runs = runs(inline, &base, weight, code);
    let links: Vec<(Range<usize>, String)> = inline
        .marks
        .iter()
        .filter_map(|(range, mark)| match mark {
            Mark::Link(url) => Some((range.clone(), url.clone())),
            _ => None,
        })
        .collect();
    let styled = StyledText::new(inline.text.clone()).with_runs(runs);
    let text = div()
        .text_size(px(size))
        .line_height(px(size * LINE_HEIGHT / TEXT_SIZE))
        .text_color(theme::text());
    if links.is_empty() {
        return text.child(styled).into_any_element();
    }
    let (ranges, urls): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    text.child(
        InteractiveText::new(SharedString::from(id), styled)
            .on_click(ranges, move |index, _, cx| cx.open_url(&urls[index])),
    )
    .into_any_element()
}

/// The text runs of `inline`: the base font, with each stretch changed by the marks over it.
fn runs(inline: &Inline, base: &gpui::Font, weight: FontWeight, code: InlineCode) -> Vec<TextRun> {
    let mut cuts: Vec<usize> = vec![0, inline.text.len()];
    for (range, _) in &inline.marks {
        cuts.extend([range.start, range.end]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter(|pair| pair[0] < pair[1])
        .map(|pair| {
            let marks = inline
                .marks
                .iter()
                .filter(|(range, _)| range.start <= pair[0] && pair[1] <= range.end)
                .map(|(_, mark)| mark);
            let mut run = TextRun {
                len: pair[1] - pair[0],
                font: base.clone(),
                color: theme::text().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            run.font.weight = weight;
            for mark in marks {
                apply(&mut run, mark, code);
            }
            run
        })
        .collect()
}

fn apply(run: &mut TextRun, mark: &Mark, code: InlineCode) {
    match mark {
        Mark::Strong => run.font.weight = FontWeight::SEMIBOLD,
        Mark::Emphasis => run.font.style = FontStyle::Italic,
        Mark::Strike => {
            run.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: Some(theme::text_muted().into()),
            });
        }
        Mark::Code => {
            run.font = font(theme::MONO_FONT);
            run.background_color = Some(theme::ink(0.07).into());
            if code == InlineCode::Tinted {
                run.color = theme::mix(theme::text(), theme::accent(), 0.25).into();
            }
        }
        Mark::Link(_) => {
            run.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(Hsla::from(theme::text_muted())),
                wavy: false,
            });
        }
    }
}

/// Languages the code colors fit; others show plain.
const COLORED: [&str; 12] = [
    "rust", "rs", "ts", "tsx", "js", "jsx", "go", "c", "cpp", "java", "swift", "kotlin",
];

/// A code block: its language and a copy button over the code, which scrolls sideways when it runs long.
fn code(language: &str, text: &str, id: SharedString, scope: &Scope) -> impl IntoElement {
    let style = scope.style;
    let colored = COLORED.contains(&language.to_lowercase().as_str());
    let copied = scope.copied == Some(&id);
    let act = scope.act.clone();
    let copy = Act::CopyText {
        key: id.clone(),
        text: text.to_owned().into(),
    };
    let lines = text.lines().map(|line| {
        let line = if line.is_empty() { " " } else { line };
        div()
            .h(px(style.line_height()))
            .whitespace_nowrap()
            .map(|row| {
                if colored {
                    row.child(style.line(line, None))
                } else {
                    row.text_color(style.plain).child(line.to_owned())
                }
            })
    });
    div()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::well(0.65))
        .overflow_hidden()
        .child(
            div()
                .h(px(32.))
                .pl(px(12.))
                .pr(px(4.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(theme::ink(0.05))
                .text_size(px(11.5))
                .text_color(theme::text_muted())
                .child(div().flex_1().child(if language.is_empty() {
                    "code".to_owned()
                } else {
                    language.to_owned()
                }))
                .child(
                    div()
                        .id(id.clone())
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                        .on_click(move |_, window, cx| act(0, copy.clone(), window, cx))
                        .child(
                            if copied { Icon::CHECK } else { Icon::COPY }
                                .render(12., theme::text_muted()),
                        )
                        .child(if copied { "Copied" } else { "Copy" }),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id}-body")))
                .overflow_x_scroll()
                .px(px(14.))
                .py(px(10.))
                .font_family(style.font.clone())
                .text_size(px(style.size))
                .line_height(px(style.line_height()))
                .child(div().flex().flex_col().children(lines)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(inline: &str) -> Inline {
        Inline {
            text: inline.to_owned(),
            marks: Vec::new(),
        }
    }

    #[test]
    fn paragraphs_lists_and_code_blocks_are_told_apart() {
        let blocks = parse("Done.\n\n- one\n- two\n\n```rust\nlet x = 1;\n```");
        assert_eq!(
            blocks,
            [
                Block::Paragraph(text("Done.")),
                Block::List {
                    start: None,
                    items: vec![
                        vec![Block::Paragraph(text("one"))],
                        vec![Block::Paragraph(text("two"))]
                    ],
                },
                Block::Code {
                    language: "rust".to_owned(),
                    text: "let x = 1;".to_owned()
                },
            ]
        );
    }

    #[test]
    fn inline_marks_cover_their_text() {
        let blocks = parse("Run `cargo test` for **all** of it.");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!("a paragraph");
        };
        assert_eq!(inline.text, "Run cargo test for all of it.");
        assert_eq!(inline.marks, [(4..14, Mark::Code), (19..22, Mark::Strong)]);
    }

    #[test]
    fn plain_inline_code_keeps_the_text_color_and_tinted_code_does_not() {
        let blocks = parse("Run `cargo test` now.");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!("a paragraph");
        };
        let code_color = |code| {
            let runs = runs(inline, &font(theme::UI_FONT), FontWeight::NORMAL, code);
            runs[1].color
        };
        let text: Hsla = theme::text().into();
        assert_eq!(code_color(InlineCode::Plain), text);
        assert_ne!(code_color(InlineCode::Tinted), text);
    }

    #[test]
    fn a_half_arrived_reply_still_draws() {
        let blocks = parse("Here:\n\n```rust\nfn main() {");
        assert_eq!(
            blocks[1],
            Block::Code {
                language: "rust".to_owned(),
                text: "fn main() {".to_owned()
            }
        );
        let Block::Paragraph(inline) = &parse("This is **bold so far")[0] else {
            panic!("a paragraph");
        };
        assert_eq!(inline.text, "This is **bold so far");
    }
}
