use std::time::{Duration, Instant};

use gpui::{Div, IntoElement, ParentElement, Styled, div, ease_out_quint, px};

use crate::effort::Effort;

const ENTER: f32 = 0.2;
const LEAVE: f32 = 0.12;
const STAGGER: f32 = 0.016;
const RISE: f32 = 7.;
const LINE: f32 = 15.;

#[derive(Clone, Copy, Debug)]
pub(super) struct NameRoll {
    shown: Effort,
    previous: Effort,
    since: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Letter {
    rise: f32,
    opacity: f32,
}

impl NameRoll {
    pub(super) fn new(effort: Effort) -> Self {
        let now = Instant::now();
        Self {
            shown: effort,
            previous: effort,
            since: now.checked_sub(Duration::from_secs(1)).unwrap_or(now),
        }
    }

    pub(super) fn show(&mut self, effort: Effort) {
        if effort != self.shown {
            *self = Self {
                shown: effort,
                previous: self.shown,
                since: Instant::now(),
            };
        }
    }

    pub(super) fn render(self) -> impl IntoElement {
        let elapsed = self.since.elapsed().as_secs_f32();
        let leaving = (elapsed < LEAVE).then(|| {
            div()
                .absolute()
                .top_0()
                .right_0()
                .child(letters(self.previous.name(), |_| self.leaving(elapsed)))
        });
        div()
            .relative()
            .h(px(LINE))
            .overflow_hidden()
            .flex()
            .justify_end()
            .child(letters(self.shown.name(), |index| {
                self.entering(index, elapsed)
            }))
            .children(leaving)
    }

    fn direction(self) -> f32 {
        if self.shown as usize >= self.previous as usize {
            1.
        } else {
            -1.
        }
    }

    fn entering(self, index: usize, elapsed: f32) -> Letter {
        let done = ((elapsed - index as f32 * STAGGER) / ENTER).clamp(0., 1.);
        let eased = ease_out_quint()(done);
        Letter {
            rise: self.direction() * RISE * (1. - eased),
            opacity: eased,
        }
    }

    fn leaving(self, elapsed: f32) -> Letter {
        let eased = ease_out_quint()((elapsed / LEAVE).min(1.));
        Letter {
            rise: -self.direction() * RISE * eased,
            opacity: 1. - eased,
        }
    }
}

fn letters(name: &str, place: impl Fn(usize) -> Letter) -> Div {
    div()
        .flex()
        .children(name.chars().enumerate().map(|(index, letter)| {
            let Letter { rise, opacity } = place(index);
            let letter = if letter == ' ' { '\u{a0}' } else { letter };
            div()
                .relative()
                .top(px(rise))
                .opacity(opacity)
                .child(letter.to_string())
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rising_effort_rolls_letters_up_one_after_another() {
        let mut roll = NameRoll::new(Effort::High);
        roll.show(Effort::Max);
        let first = roll.entering(0, 0.05);
        let second = roll.entering(1, 0.05);
        assert!(first.rise > 0. && first.rise < RISE, "comes up from below");
        assert!(second.rise > first.rise, "the next letter trails behind");
        assert_eq!(
            roll.entering(2, 1.),
            Letter {
                rise: 0.,
                opacity: 1.
            }
        );
        assert!(roll.leaving(0.05).rise < 0., "the old name leaves upward");
    }

    #[test]
    fn falling_effort_rolls_the_other_way_and_a_repeat_changes_nothing() {
        let mut roll = NameRoll::new(Effort::Max);
        roll.show(Effort::Low);
        assert!(roll.entering(0, 0.05).rise < 0., "comes down from above");
        assert!(roll.leaving(0.05).rise > 0.);
        let since = roll.since;
        roll.show(Effort::Low);
        assert_eq!(roll.since, since);
    }
}
