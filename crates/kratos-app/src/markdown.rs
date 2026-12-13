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
    code::{self, CodeStyle},
    theme,
};

pub(crate) const TEXT_SIZE: f32 = 14.5;
const LINE_HEIGHT: f32 = 23.;
const TABLE_COLUMN: f32 = 120.;

pub(crate) struct Scope<'a> {
    pub(crate) style: &'a CodeStyle,
    pub(crate) act: &'a OnAct,
    pub(crate) copied: Option<&'a SharedString>,
    pub(crate) agent_color: Rgba,
    pub(crate) code: InlineCode,
    pub(crate) text_size: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineCode {
    Tinted,
    Plain,
}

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
    Table(Vec<Vec<Inline>>),
    Rule,
}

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

fn plain<'a>(event: &'a Event) -> &'a str {
    match event {
        Event::Text(text) | Event::InlineHtml(text) | Event::InlineMath(text) => text,
        Event::SoftBreak => " ",
        Event::HardBreak => "\n",
        _ => "",
    }
}

fn parse(text: &str) -> Vec<Block> {
    let mut events =
        Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES).peekable();
    blocks(&mut events, None)
}

type Events<'a> = std::iter::Peekable<Parser<'a>>;

fn blocks(events: &mut Events, until: Option<TagEnd>) -> Vec<Block> {
    let mut found = Vec::new();
    loop {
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

fn block(events: &mut Events, tag: Tag) -> Option<Block> {
    Some(match tag {
        Tag::Paragraph => Block::Paragraph(inline(events, Some(TagEnd::Paragraph))),
        Tag::Heading { level, .. } => {
            Block::Heading(level, inline(events, Some(TagEnd::Heading(level))))
        }
        Tag::CodeBlock(kind) => code_block(events, kind),
        Tag::List(start) => list(events, start),
        Tag::BlockQuote(kind) => Block::Quote(blocks(events, Some(TagEnd::BlockQuote(kind)))),
        Tag::Table(_) => table(events),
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

fn table(events: &mut Events) -> Block {
    let mut rows: Vec<Vec<Inline>> = Vec::new();
    while let Some(event) = events.next() {
        match event {
            Event::Start(Tag::TableHead | Tag::TableRow) => rows.push(Vec::new()),
            Event::Start(Tag::TableCell) => {
                let cell = inline(events, Some(TagEnd::TableCell));
                if let Some(row) = rows.last_mut() {
                    row.push(cell);
                }
                continue;
            }
            Event::End(TagEnd::Table) => break,
            _ => {}
        }
    }
    Block::Table(rows)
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

fn inline(events: &mut Events, until: Option<TagEnd>) -> Inline {
    let mut inline = Inline::default();
    let mut open: Vec<(usize, Mark)> = Vec::new();
    while let Some(event) = events.next_if(|event| until.map_or_else(|| is_inline(event), |_| true))
    {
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
    let end = inline.text.len();
    inline
        .marks
        .extend(open.into_iter().map(|(from, mark)| (from..end, mark)));
    inline
}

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
            let bump = [(HeadingLevel::H1, 3.5), (HeadingLevel::H2, 2.)]
                .into_iter()
                .find_map(|(kind, bump)| (kind == *level).then_some(bump))
                .unwrap_or(0.5);
            div()
                .pt(px(4.))
                .child(paragraph(
                    inline,
                    id,
                    scope.text_size + bump,
                    FontWeight::SEMIBOLD,
                    scope.code,
                ))
                .into_any_element()
        }
        Block::Code { language, text } => code(language, text, id.into(), scope).into_any_element(),
        Block::List { start, items } => list_element(*start, items, at, counter, scope),
        Block::Quote(inner) => div()
            .pl(px(12.))
            .border_l_2()
            .border_color(theme::ink(0.15))
            .text_color(theme::text_soft())
            .child(column(inner, at, counter, scope))
            .into_any_element(),
        Block::Table(rows) => table_element(rows, &id, scope),
        Block::Rule => div()
            .h(px(1.))
            .my(px(4.))
            .bg(theme::divider())
            .into_any_element(),
    }
}

fn list_element(
    start: Option<u64>,
    items: &[Vec<Block>],
    at: (usize, usize),
    counter: &mut usize,
    scope: &Scope,
) -> AnyElement {
    div()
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
        .into_any_element()
}

fn table_element(rows: &[Vec<Inline>], id: &str, scope: &Scope) -> AnyElement {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    div()
        .id(SharedString::from(format!("{id}-table")))
        .overflow_x_scroll()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.08))
        .child(
            div()
                .min_w(px(columns as f32 * TABLE_COLUMN))
                .flex()
                .flex_col()
                .children(rows.iter().enumerate().map(|(at, row)| {
                    let head = at == 0;
                    div()
                        .flex()
                        .when(at + 1 < rows.len(), |row| {
                            row.border_b_1().border_color(theme::ink(0.06))
                        })
                        .when(head, |row| row.bg(theme::ink(0.03)))
                        .children(row.iter().enumerate().map(|(column, cell)| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(12.))
                                .py(px(7.))
                                .child(paragraph(
                                    cell,
                                    format!("{id}-{at}-{column}"),
                                    scope.text_size - 1.,
                                    if head {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    },
                                    scope.code,
                                ))
                        }))
                })),
        )
        .into_any_element()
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

fn runs(inline: &Inline, base: &gpui::Font, weight: FontWeight, code: InlineCode) -> Vec<TextRun> {
    code::interval_cuts(0..inline.text.len(), &inline.marks)
        .into_iter()
        .map(|piece| {
            let mut run = TextRun {
                len: piece.len(),
                font: base.clone(),
                color: theme::text().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            run.font.weight = weight;
            for mark in code::covering(&inline.marks, &piece) {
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
                run.color = theme::blend(theme::text(), theme::accent(), 0.25).into();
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

fn is_rust(language: &str) -> bool {
    matches!(language.to_ascii_lowercase().as_str(), "rust" | "rs")
}

fn code(language: &str, text: &str, id: SharedString, scope: &Scope) -> impl IntoElement {
    let style = scope.style;
    let colored = is_rust(language);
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
                .flex()
                .flex_col()
                .items_start()
                .children(lines),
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
    fn a_table_keeps_its_header_and_rows_as_cells() {
        let blocks =
            parse("| Field | Worst case |\n| --- | --- |\n| email | bartholomew@example.com |");
        assert_eq!(
            blocks,
            vec![Block::Table(vec![
                vec![text("Field"), text("Worst case")],
                vec![text("email"), text("bartholomew@example.com")],
            ])]
        );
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

    #[test]
    fn only_rust_fences_use_the_rust_highlighter() {
        assert!(is_rust("rust"));
        assert!(is_rust("rs"));
        assert!(is_rust("Rust"));
        assert!(!is_rust("ts"));
        assert!(!is_rust("tsx"));
        assert!(!is_rust("js"));
        assert!(!is_rust("python"));
        assert!(!is_rust("go"));
        assert!(!is_rust(""));
    }
}
