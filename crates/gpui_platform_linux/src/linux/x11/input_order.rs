use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use x11rb::protocol::{Event, xproto};

pub(crate) const ANSWER_LIMIT: Duration = Duration::from_millis(200);

pub(crate) const HANG_LIMIT: Duration = Duration::from_secs(5);

pub(crate) const WAITING_HANG_LIMIT: Duration = Duration::from_secs(1);

#[cfg(test)]
thread_local! {
    static TEST_ANSWER_LIMIT: std::cell::Cell<Duration> =
        const { std::cell::Cell::new(ANSWER_LIMIT) };
}

/// Lets a test tell input that waited too long from input that something else set free.
#[cfg(test)]
pub(crate) fn answer_limit_for_tests(limit: Duration) {
    TEST_ANSWER_LIMIT.set(limit);
}

fn answer_limit() -> Duration {
    #[cfg(test)]
    return TEST_ANSWER_LIMIT.get();
    #[cfg(not(test))]
    ANSWER_LIMIT
}

/// What an event does while keys are with the input method.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Turn {
    /// Acts where the typed text goes, so it waits for the text.
    Waits,
    /// Doesn't pass an event that waits.
    Follows,
    Passes,
}

struct SentKey {
    event: xproto::KeyPressEvent,
    is_letter: bool,
    skip_replay: bool,
}

fn is_press(key: &xproto::KeyPressEvent) -> bool {
    key.response_type & 0x7f == xproto::KEY_PRESS_EVENT
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Question {
    #[default]
    Unasked,
    Asked {
        at: Instant,
        covers_all_keys: bool,
    },
    Answered,
}

#[derive(Debug, PartialEq)]
pub(super) enum Overdue {
    Question,
    InputMethod,
}

/// The input method answers a key with a new message, behind the events that are queued already.
/// It sends nothing back for some keys that it consumes, so every wait ends.
#[derive(Default)]
pub(super) struct InputOrder {
    unanswered: VecDeque<SentKey>,
    held: VecDeque<(Turn, Event)>,
    heard: Option<Instant>,
    question: Question,
    composes_letters: Option<xproto::Window>,
    preedit_window: Option<xproto::Window>,
}

impl InputOrder {
    pub(super) fn sent(&mut self, key: &xproto::KeyPressEvent, is_letter: bool, now: Instant) {
        if self.unanswered.is_empty() {
            self.heard = Some(now);
        }
        match &mut self.question {
            Question::Unasked => {}
            Question::Asked {
                covers_all_keys, ..
            } => *covers_all_keys = false,
            Question::Answered => self.question = Question::Unasked,
        }
        self.unanswered.push_back(SentKey {
            event: *key,
            is_letter: is_letter && is_press(key),
            skip_replay: self.preedit_window == Some(key.event),
        });
    }

    /// A key that comes back also answers the ones before it, because answers come in order. So
    /// the release of a consumed key settles its press.
    pub(super) fn answered(&mut self, key: &xproto::KeyPressEvent, now: Instant) {
        let id = |key: &xproto::KeyPressEvent| (is_press(key), key.detail, key.time);
        let mut unanswered = self.unanswered.iter();
        let Some(position) = unanswered.position(|sent| id(&sent.event) == id(key)) else {
            return;
        };
        let mut answered = self.unanswered.iter().take(position + 1);
        if let Some(last_letter) = answered.rposition(|sent| sent.is_letter) {
            let window = self.unanswered[last_letter].event.event;
            if last_letter != position {
                self.composes_letters = Some(window);
            } else if self.composes_letters == Some(window) {
                self.composes_letters = None;
            }
        }
        self.unanswered.drain(..=position);
        self.heard = Some(now);
    }

    pub(super) fn heard(&mut self, now: Instant) {
        self.heard = Some(now);
    }

    pub(super) fn preedit(&mut self, window: xproto::Window, text: &str) {
        if text.is_empty() {
            self.end_preedit(window);
        } else if self.preedit_window != Some(window) {
            self.preedit_window = Some(window);
            for sent in &mut self.unanswered {
                if sent.event.event == window {
                    sent.skip_replay = true;
                }
            }
        }
    }

    pub(super) fn end_preedit(&mut self, window: xproto::Window) {
        if self.preedit_window == Some(window) {
            self.preedit_window = None;
        }
    }

    pub(super) fn committed(&mut self, window: xproto::Window) {
        self.end_preedit(window);
        if let Some(sent) = self
            .unanswered
            .iter_mut()
            .find(|sent| sent.event.event == window && is_press(&sent.event) && !sent.skip_replay)
        {
            sent.skip_replay = true;
        }
    }

    pub(super) fn question_answered(&mut self) {
        if let Question::Asked {
            covers_all_keys, ..
        } = self.question
        {
            self.question = if covers_all_keys {
                Question::Answered
            } else {
                Question::Unasked
            };
        }
    }

    pub(super) fn forget(&mut self, window: xproto::Window) {
        self.end_preedit(window);
        if self.composes_letters == Some(window) {
            self.composes_letters = None;
        }
        self.unanswered.retain(|sent| sent.event.event != window);
    }

    pub(super) fn take_unanswered(&mut self, mut is_composing: bool) -> Vec<Event> {
        self.question = Question::Unasked;
        self.preedit_window = None;
        let composes_letters = self.composes_letters;
        let keys = self.unanswered.drain(..).filter_map(|sent| {
            if !is_press(&sent.event) {
                return Some(Event::KeyRelease(sent.event));
            }
            is_composing |= sent.is_letter && composes_letters == Some(sent.event.event);
            (!is_composing && !sent.skip_replay).then_some(Event::KeyPress(sent.event))
        });
        keys.collect()
    }

    pub(super) fn overdue(&mut self, now: Instant) -> Option<Overdue> {
        let (since, limit) = self.wait()?;
        if now.duration_since(since) < limit {
            return None;
        }
        match self.question {
            Question::Unasked => {
                self.question = Question::Asked {
                    at: now,
                    covers_all_keys: true,
                };
                Some(Overdue::Question)
            }
            Question::Asked { .. } => Some(Overdue::InputMethod),
            Question::Answered => {
                if let Some(letter) = self.unanswered.iter().rfind(|sent| sent.is_letter) {
                    self.composes_letters = Some(letter.event.event);
                }
                self.unanswered.clear();
                None
            }
        }
    }

    fn wait(&self) -> Option<(Instant, Duration)> {
        let heard = self.heard.filter(|_| !self.unanswered.is_empty())?;
        Some(match self.question {
            Question::Unasked => (heard, answer_limit() / 2),
            Question::Asked { at, .. } if self.is_holding() => (heard.max(at), WAITING_HANG_LIMIT),
            Question::Asked { at, .. } => (heard.max(at), HANG_LIMIT),
            Question::Answered => (heard, answer_limit()),
        })
    }

    pub(super) fn time_left(&self, now: Instant) -> Option<Duration> {
        let (since, limit) = self.wait()?;
        let time_left = limit.saturating_sub(now.duration_since(since));
        Some(time_left.min(answer_limit() / 2))
    }

    /// Returns the event if its turn has come.
    pub(super) fn take_in(&mut self, turn: Turn, event: Event) -> Option<Event> {
        let must_wait = match turn {
            Turn::Passes => false,
            _ if !self.held.is_empty() => !self.releases_sent_key(&event),
            Turn::Waits => !self.unanswered.is_empty(),
            Turn::Follows => false,
        };
        if must_wait {
            self.held.push_back((turn, event));
            None
        } else {
            Some(event)
        }
    }

    /// The input method may answer only the release of a key, so that can't wait.
    fn releases_sent_key(&self, event: &Event) -> bool {
        let Event::KeyRelease(release) = event else {
            return false;
        };
        !self.held.iter().any(
            |(_, held)| matches!(held, Event::KeyPress(press) if press.detail == release.detail),
        )
    }

    pub(super) fn next(&mut self) -> Option<Event> {
        let (turn, _) = self.held.front()?;
        if *turn == Turn::Waits && !self.unanswered.is_empty() {
            return None;
        }
        self.held.pop_front().map(|(_, event)| event)
    }

    pub(super) fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(response_type: u8, detail: u8) -> xproto::KeyPressEvent {
        xproto::KeyPressEvent {
            response_type,
            detail,
            event: 7,
            ..Default::default()
        }
    }

    fn press(detail: u8) -> xproto::KeyPressEvent {
        key(xproto::KEY_PRESS_EVENT, detail)
    }

    fn release(detail: u8) -> xproto::KeyReleaseEvent {
        key(xproto::KEY_RELEASE_EVENT, detail)
    }

    fn click() -> Event {
        Event::XinputButtonPress(Default::default())
    }

    fn name(event: Option<Event>) -> &'static str {
        match event {
            None => "nothing",
            Some(Event::KeyPress(_)) => "key press",
            Some(Event::KeyRelease(_)) => "key release",
            Some(Event::XinputButtonPress(_)) => "button press",
            Some(Event::XinputMotion(_)) => "motion",
            Some(Event::XinputButtonRelease(_)) => "button release",
            Some(Event::FocusOut(_)) => "focus out",
            Some(_) => "other",
        }
    }

    #[test]
    fn nothing_waits_without_sent_keys() {
        let mut order = InputOrder::default();
        assert!(order.take_in(Turn::Waits, click()).is_some());
        assert!(!order.is_holding());
    }

    #[test]
    fn a_drag_stays_together_behind_the_keys() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        order.sent(&press(38), true, now);
        assert!(order.take_in(Turn::Waits, click()).is_none());
        let motion = Event::XinputMotion(Default::default());
        assert!(order.take_in(Turn::Follows, motion).is_none());
        let released = Event::XinputButtonRelease(Default::default());
        assert!(order.take_in(Turn::Waits, released).is_none());
        let focus = Event::FocusOut(Default::default());
        assert!(order.take_in(Turn::Waits, focus).is_none());
        assert_eq!(name(order.next()), "nothing");

        order.answered(&press(38), now);
        assert_eq!(name(order.next()), "button press");
        assert_eq!(name(order.next()), "motion");
        assert_eq!(name(order.next()), "button release");
        assert_eq!(name(order.next()), "focus out");
        assert!(!order.is_holding());
    }

    #[test]
    fn a_release_passes_only_if_its_press_does_not_wait() {
        let mut order = InputOrder::default();
        order.sent(&press(38), true, Instant::now());
        assert!(order.take_in(Turn::Waits, click()).is_none());
        let later = Event::KeyPress(press(56));
        assert!(order.take_in(Turn::Follows, later).is_none());
        let released = Event::KeyRelease(release(38));
        assert!(order.take_in(Turn::Follows, released).is_some());
        let released = Event::KeyRelease(release(56));
        assert!(order.take_in(Turn::Follows, released).is_none());
    }

    #[test]
    fn a_release_settles_the_presses_of_a_consumed_key() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        // A held key repeats its press.
        order.sent(&press(38), true, now);
        order.sent(&press(38), true, now);
        order.sent(&release(38), true, now);
        order.answered(&release(38), now);
        assert_eq!(order.time_left(now), None);
    }

    #[test]
    fn an_answer_does_not_settle_a_later_key_of_the_same_code() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        let later = xproto::KeyPressEvent {
            time: 5,
            ..press(38)
        };
        order.sent(&press(38), true, now);
        order.sent(&later, true, now);
        order.answered(&press(38), now);
        assert!(order.time_left(now).is_some());
        order.answered(&later, now);
        assert_eq!(order.time_left(now), None);
    }

    fn asked(now: Instant) -> (InputOrder, Instant) {
        let mut order = InputOrder::default();
        order.sent(&press(38), true, now);
        let at = now + ANSWER_LIMIT / 2;
        assert_eq!(order.overdue(at), Some(Overdue::Question));
        (order, at)
    }

    #[test]
    fn typing_does_not_put_the_question_off() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        order.sent(&press(38), true, now);
        let almost = now + ANSWER_LIMIT / 2 - Duration::from_millis(1);
        order.sent(&release(38), true, almost);
        assert_eq!(order.overdue(almost), None);
        order.sent(&press(56), true, almost);
        assert_eq!(
            order.overdue(now + ANSWER_LIMIT / 2),
            Some(Overdue::Question)
        );
    }

    #[test]
    fn an_input_method_that_still_answers_is_waited_for() {
        let now = Instant::now();
        let (mut order, at) = asked(now);
        assert!(order.take_in(Turn::Waits, click()).is_none());

        order.question_answered();
        order.heard(at);
        assert_eq!(order.overdue(at + ANSWER_LIMIT / 2), None);
        assert_eq!(name(order.next()), "nothing");
        assert_eq!(order.overdue(at + ANSWER_LIMIT), None);
        assert_eq!(name(order.next()), "button press");
        assert!(order.take_in(Turn::Waits, click()).is_some());
    }

    #[test]
    fn a_silent_input_method_hangs() {
        let now = Instant::now();
        let (mut order, at) = asked(now);
        order.sent(&press(56), true, at);
        let heard = at + HANG_LIMIT / 2;
        order.answered(&press(38), heard);
        assert_eq!(order.overdue(at + HANG_LIMIT), None);
        let hangs = Some(Overdue::InputMethod);
        assert_eq!(order.overdue(heard + HANG_LIMIT), hangs);

        assert_eq!(order.overdue(heard + WAITING_HANG_LIMIT), None);
        assert!(order.take_in(Turn::Waits, click()).is_none());
        assert_eq!(order.overdue(heard + WAITING_HANG_LIMIT), hangs);
    }

    #[test]
    fn an_answer_says_nothing_about_later_keys() {
        let now = Instant::now();
        let (mut order, at) = asked(now);
        order.sent(&press(56), true, at);
        order.question_answered();
        order.heard(at);
        let later = at + ANSWER_LIMIT;
        assert_eq!(order.overdue(later), Some(Overdue::Question));
        order.question_answered();
        order.heard(later);
        order.sent(&release(56), true, later);
        assert_eq!(order.overdue(later + ANSWER_LIMIT), Some(Overdue::Question));
    }

    fn unanswered(order: &mut InputOrder, is_composing: bool) -> Vec<(&'static str, u8)> {
        let keys = order.take_unanswered(is_composing).into_iter();
        let keys = keys.map(|event| {
            let (Event::KeyPress(key) | Event::KeyRelease(key)) = &event else {
                panic!("expected a key");
            };
            let code = key.detail;
            (name(Some(event)), code)
        });
        keys.collect()
    }

    const RETURN: u8 = 36;

    #[test]
    fn unanswered_keys_keep_their_order() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        order.sent(&press(38), true, now);
        order.sent(&release(38), true, now);
        order.sent(&press(RETURN), false, now);
        order.answered(&press(38), now);
        let keys = [("key release", 38), ("key press", RETURN)];
        assert_eq!(unanswered(&mut order, false), keys);
        assert_eq!(unanswered(&mut order, false), []);
        assert_eq!(order.time_left(now), None);
    }

    #[test]
    fn a_key_with_text_is_not_typed_again() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        order.sent(&press(38), true, now);
        order.sent(&press(56), true, now);
        order.committed(7);
        assert_eq!(unanswered(&mut order, false), [("key press", 56)]);
    }

    #[test]
    fn composition_keeps_its_keys_through_commit() {
        for (timeout, clear_first) in [(false, true), (true, false), (false, false), (true, true)] {
            let mut order = InputOrder::default();
            let now = Instant::now();
            order.sent(&press(38), true, now);
            order.preedit(7, "a");
            order.sent(&press(116), false, now);
            order.sent(&press(RETURN), false, now);
            if clear_first {
                order.preedit(7, "");
            }
            order.committed(7);
            assert!(order.take_in(Turn::Waits, click()).is_none());
            if timeout {
                let at = now + ANSWER_LIMIT / 2;
                assert_eq!(order.overdue(at), Some(Overdue::Question));
                assert_eq!(
                    order.overdue(at + WAITING_HANG_LIMIT),
                    Some(Overdue::InputMethod)
                );
            }
            assert_eq!(unanswered(&mut order, false), []);
            assert_eq!(name(order.next()), "button press");
        }
    }

    #[test]
    fn text_in_another_window_leaves_pending_keys_alone() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        order.sent(&press(38), true, now);
        order.preedit(8, "a");
        order.committed(8);
        assert_eq!(unanswered(&mut order, false), [("key press", 38)]);
    }

    #[test]
    fn keys_of_a_composition_are_not_typed() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        let send_word = |order: &mut InputOrder| {
            order.sent(&press(RETURN), false, now);
            order.sent(&press(38), true, now);
            order.sent(&release(38), true, now);
            order.sent(&press(RETURN), false, now);
        };
        send_word(&mut order);
        assert_eq!(unanswered(&mut order, true), [("key release", 38)]);

        order.sent(&press(38), true, now);
        order.sent(&release(38), true, now);
        order.answered(&release(38), now);
        send_word(&mut order);
        let keys = [("key press", RETURN), ("key release", 38)];
        assert_eq!(unanswered(&mut order, false), keys);

        order.sent(&press(38), true, now);
        order.answered(&press(38), now);
        send_word(&mut order);
        assert_eq!(unanswered(&mut order, false).len(), 4);
    }

    #[test]
    fn keys_of_a_closed_window_are_not_waited_for() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        order.sent(&press(38), true, now);
        order.forget(7);
        assert_eq!(order.time_left(now), None);
    }

    #[test]
    fn forgetting_the_last_key_lets_a_new_key_start_a_fresh_wait() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        order.sent(&press(38), true, now);
        assert!(order.take_in(Turn::Waits, click()).is_none());
        order.forget(7);

        let later = now + ANSWER_LIMIT;
        order.sent(&press(56), true, later);
        assert_fresh_wait(&mut order, later);
    }

    #[test]
    fn forgetting_all_keys_lets_a_new_key_start_a_fresh_wait() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        order.sent(&press(38), true, now);
        assert!(order.take_in(Turn::Waits, click()).is_none());
        order.take_unanswered(false);

        let later = now + ANSWER_LIMIT;
        order.sent(&press(56), true, later);
        assert_fresh_wait(&mut order, later);
    }

    fn assert_fresh_wait(order: &mut InputOrder, now: Instant) {
        assert_eq!(order.time_left(now), Some(ANSWER_LIMIT / 2));
        assert_eq!(order.overdue(now), None);
        assert_eq!(name(order.next()), "nothing");
        assert_eq!(order.time_left(now), Some(ANSWER_LIMIT / 2));

        let millisecond = Duration::from_millis(1);
        assert_eq!(order.overdue(now + ANSWER_LIMIT / 2 - millisecond), None);
        let asked = now + ANSWER_LIMIT / 2;
        assert_eq!(order.overdue(asked), Some(Overdue::Question));
        order.question_answered();
        assert_eq!(order.overdue(now + ANSWER_LIMIT - millisecond), None);
        assert_eq!(name(order.next()), "nothing");

        assert_eq!(order.overdue(now + ANSWER_LIMIT), None);
        assert_eq!(name(order.next()), "button press");
        assert_eq!(order.time_left(now + ANSWER_LIMIT), None);
    }

    #[test]
    fn forgetting_one_window_keeps_waiting_deadline_for_another_window() {
        let mut order = InputOrder::default();
        let now = Instant::now();
        let other = xproto::KeyPressEvent {
            event: 8,
            ..press(56)
        };
        order.sent(&press(38), true, now);
        order.sent(&other, true, now);
        assert!(order.take_in(Turn::Waits, click()).is_none());
        order.forget(7);

        let millisecond = Duration::from_millis(1);
        let almost = now + ANSWER_LIMIT / 2 - millisecond;
        order.sent(&release(56), true, almost);
        assert_eq!(order.time_left(almost), Some(millisecond));
        assert_eq!(order.overdue(almost), None);
        assert_eq!(name(order.next()), "nothing");

        let asked = now + ANSWER_LIMIT / 2;
        assert_eq!(order.overdue(asked), Some(Overdue::Question));
        order.question_answered();
        assert_eq!(order.overdue(now + ANSWER_LIMIT - millisecond), None);
        assert_eq!(name(order.next()), "nothing");

        assert_eq!(order.overdue(now + ANSWER_LIMIT), None);
        assert_eq!(name(order.next()), "button press");
    }
}
