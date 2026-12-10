//! How the Pull requests page is drawn: the table, its rows and marks, and the times beside them.

use super::*;

impl Render for PullsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .px(px(24.))
            .py(px(20.))
            .text_size(px(13.))
            .child(self.header(cx))
            .child(self.body(cx))
            .children(self.menu(cx))
    }
}

pub(crate) fn panel() -> Div {
    div()
        .rounded(px(12.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::card())
}

pub(crate) fn notice(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(12.))
        .text_color(theme::text_muted())
        .child(text.into())
}

pub(crate) fn button(id: &'static str, icon: Option<Icon>, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(theme::on_glass())
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .when_some(icon, |button, icon| {
            button.child(icon.render(13., theme::text_muted()))
        })
        .child(label)
}

/// The one-time code to type on GitHub, with buttons to copy it, open the page, and cancel.
pub(super) fn code_card(code: SharedString, url: String, cx: &mut Context<PullsPage>) -> Div {
    let copied = code.clone();
    panel()
        .w(px(320.))
        .p(px(16.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .text_color(theme::text_muted())
                .child("Type this code on GitHub"),
        )
        .child(
            div()
                .font_family(theme::MONO_FONT)
                .text_size(px(22.))
                .child(code),
        )
        .child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    button("copy-code", Some(Icon::COPY), "Copy").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.to_string()));
                    }),
                )
                .child(
                    button("open-github", None, "Open GitHub")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
                .child(
                    button("cancel-sign-in", None, "Cancel")
                        .on_click(cx.listener(|page, _, _, cx| page.stop_signing_in(cx))),
                ),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::text_faint())
                .child("Waiting for GitHub…"),
        )
}

/// A table line: the state column, the title, then the checks, size and update columns.
fn columns(state: impl IntoElement, title: impl IntoElement, rest: [AnyElement; 3]) -> Div {
    let [checks, size, updated] = rest;
    div()
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(div().w(px(16.)).flex_none().child(state))
        .child(div().flex_1().min_w_0().child(title))
        .child(div().w(px(CHECKS_WIDTH)).flex_none().child(checks))
        .child(div().w(px(SIZE_WIDTH)).flex_none().child(size))
        .child(
            div()
                .w(px(UPDATED_WIDTH))
                .flex_none()
                .flex()
                .justify_end()
                .child(updated),
        )
}

pub(super) fn table_heading() -> Div {
    let label = |text: &'static str| div().child(text).into_any_element();
    columns(
        div(),
        "Title",
        [label("Checks"), label("Size"), label("Updated")],
    )
    .h(px(28.))
    .text_size(px(11.5))
    .text_color(theme::text_faint())
}

pub(super) fn group_heading(group: Group) -> Div {
    div()
        .px(px(12.))
        .pt(px(10.))
        .pb(px(2.))
        .text_size(px(11.5))
        .text_color(theme::text_faint())
        .child(match group {
            Group::NeedsYou => "Needs you",
            Group::Yours => "Yours",
            Group::Others => "Others",
            Group::Drafts => "Drafts",
        })
}

/// A pull request's mark: GitHub's symbol for its state.
pub(crate) fn state_mark(pull: &PullRequest) -> (Icon, Rgba) {
    match pull.state {
        State::Merged => (Icon::PR_MERGED, merged_color()),
        State::Closed => (Icon::PR_CLOSED, theme::coral()),
        State::Open if pull.draft => (Icon::PR_DRAFT, theme::text_muted()),
        State::Open => (Icon::PR_OPEN, theme::green()),
    }
}

/// How its checks stand overall, as GitHub marks it, if it has any.
pub(crate) fn checks_mark(pull: &PullRequest) -> Option<(Icon, Rgba)> {
    if pull.count(Outcome::Failed) > 0 {
        Some((Icon::CHECK_FAILED, theme::coral()))
    } else if pull.count(Outcome::Running) > 0 {
        Some((Icon::CHECK_RUNNING, running_color()))
    } else if pull.checks.is_empty() {
        None
    } else {
        Some((Icon::CHECK_PASSED, theme::green()))
    }
}

/// A pull request's row. One a tab shows already is dimmed. A click opens it here, Ctrl+click or a middle click opens
/// it in a tab behind this one, a right click offers both, and it can be dragged onto the tab bar.
pub(super) fn row(
    each: &Listed,
    now: i64,
    in_tab: bool,
    cx: &mut Context<PullsPage>,
) -> Stateful<Div> {
    let pull = &each.pull;
    let (icon, color) = state_mark(pull);
    let (clicked, other_click) = (pull.clone(), pull.clone());
    let title = div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .gap(px(6.))
                .child(div().min_w_0().truncate().child(pull.title.clone()))
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(theme::text_muted())
                        .child(format!("#{}", pull.number)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(11.5))
                .text_color(theme::text_muted())
                .children(
                    note(each).map(|(note, color)| div().flex_none().text_color(color).child(note)),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .child(pull.branch.clone()),
                )
                .child(div().flex_none().child(format!("into {} by", pull.base)))
                .child(github::avatar(&pull.author, 18.))
                .child(div().min_w_0().truncate().child(pull.author.clone())),
        );
    columns(
        icon.render(15., color),
        title,
        [
            checks(pull).into_any_element(),
            size(pull).into_any_element(),
            div()
                .text_color(theme::text_muted())
                .child(ago(&pull.updated, now))
                .into_any_element(),
        ],
    )
    .id(("pull", pull.number as usize))
    .py(px(7.))
    .border_t_1()
    .border_color(theme::divider())
    .cursor_pointer()
    .hover(|style| style.bg(theme::on_glass()))
    .when(in_tab, |row| row.opacity(0.45))
    .on_click(cx.listener(move |page, event: &ClickEvent, _, cx| {
        let opening = if event.modifiers().secondary() {
            Opening::Behind
        } else {
            Opening::Here
        };
        page.open(clicked.clone(), opening, cx);
    }))
    .on_aux_click(cx.listener(move |page, event: &ClickEvent, _, cx| {
        if event.is_middle_click() {
            page.open(other_click.clone(), Opening::Behind, cx);
        } else if event.is_right_click() {
            page.menu = Some((other_click.clone(), event.position()));
            cx.notify();
        }
    }))
    .on_drag(DraggedPull(pull.clone()), |dragged, _, _, cx| {
        cx.new(|_| dragged.clone())
    })
}

/// GitHub's mark for the checks overall, then a block per check in its outcome's color.
fn checks(pull: &PullRequest) -> Div {
    let Some((icon, color)) = checks_mark(pull) else {
        return div().text_color(theme::text_faint()).child("No checks");
    };
    let blocks = pull.checks.iter().take(MOST_BLOCKS).map(|check| {
        let color = match check.outcome {
            Outcome::Passed => theme::green(),
            Outcome::Failed => theme::coral(),
            Outcome::Running => theme::with_alpha(running_color(), 0.55),
        };
        div().w(px(5.)).h(px(10.)).rounded(px(1.5)).bg(color)
    });
    let more = pull.checks.len().saturating_sub(MOST_BLOCKS);
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(icon.render(14., color))
        .child(div().flex().gap(px(2.)).children(blocks))
        .when(more > 0, |bar| {
            bar.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::text_faint())
                    .child(format!("+{more}")),
            )
        })
}

pub(crate) fn size(pull: &PullRequest) -> Div {
    div()
        .flex()
        .gap(px(6.))
        .font_family(theme::MONO_FONT)
        .text_size(px(11.5))
        .child(
            div()
                .text_color(theme::green())
                .child(format!("+{}", pull.added)),
        )
        .child(
            div()
                .text_color(theme::coral())
                .child(format!("−{}", pull.removed)),
        )
}

/// The line under a pull request's title: what it is waiting on, in the color of how it stands.
/// What an open pull request waits on. A merged or closed one waits on nothing, and its mark already says which.
pub(super) fn note(each: &Listed) -> Option<(String, Rgba)> {
    let pull = &each.pull;
    match pull.state {
        State::Merged | State::Closed => None,
        State::Open if pull.draft => Some(("Draft".into(), theme::text_faint())),
        State::Open => Some(checks_note(pull).unwrap_or_else(|| review_note(each))),
    }
}

pub(crate) fn checks_note(pull: &PullRequest) -> Option<(String, Rgba)> {
    let failed: Vec<&str> = pull
        .checks
        .iter()
        .filter(|check| check.outcome == Outcome::Failed)
        .map(|check| check.name.as_str())
        .collect();
    let running = pull.count(Outcome::Running);
    if !failed.is_empty() {
        Some((format!("{} failed", listing(&failed)), theme::coral()))
    } else if running > 0 {
        let total = pull.checks.len();
        Some((
            format!("{running} of {total} checks running"),
            running_color(),
        ))
    } else {
        None
    }
}

fn review_note(each: &Listed) -> (String, Rgba) {
    let muted = theme::text_muted();
    match each.pull.review {
        Review::ChangesRequested => ("Changes requested".into(), theme::coral()),
        Review::Required if each.asked_me => ("Waiting for your review".into(), muted),
        Review::Required => ("Waiting for a review".into(), muted),
        Review::Approved => ("Approved, ready to merge".into(), theme::green()),
        Review::None if each.pull.checks.is_empty() => ("No checks".into(), muted),
        Review::None => ("Checks passed".into(), muted),
    }
}

/// Names joined the way a sentence lists them: `Lint`, `Lint and macOS`, `Lint, macOS and 2 more`.
pub(super) fn listing(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, two] => format!("{one} and {two}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
    }
}

/// How long ago `stamp`, a time as GitHub writes it such as `2026-11-28T16:17:30Z`, was before `now` in seconds since
/// 1970, the way a table column says it: `now`, `5m`, `3h`, `2d`, `4mo`.
pub(crate) fn ago(stamp: &str, now: i64) -> String {
    let Some(then) = seconds_since_1970(stamp) else {
        return String::new();
    };
    let seconds = (now - then).max(0);
    match seconds {
        0..60 => "now".into(),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        86_400..2_592_000 => format!("{}d", seconds / 86_400),
        _ => format!("{}mo", seconds / 2_592_000),
    }
}

/// Now, in seconds since 1970.
pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

pub(crate) fn seconds_since_1970(stamp: &str) -> Option<i64> {
    let (date, time) = stamp.strip_suffix('Z')?.split_once('T')?;
    let numbers = |text: &str, separator: char| -> Option<Vec<i64>> {
        text.split(separator)
            .map(|part| part.parse().ok())
            .collect()
    };
    let [year, month, day]: [i64; 3] = numbers(date, '-')?.try_into().ok()?;
    let [hour, minute, second]: [i64; 3] = numbers(time, ':')?.try_into().ok()?;
    Some(days_since_1970(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Days from 1970-01-01 to a date, by Howard Hinnant's `days_from_civil`.
fn days_since_1970(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}
