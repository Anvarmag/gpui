//! The text that an input method composes in a window.
use crate::linux::ImeInput;
use x11rb::protocol::xproto;

#[derive(Default)]
pub(crate) struct ComposedText {
    shown: String,
    /// The text of a composition that has ended without the input method. IBus and fcitx 4 still
    /// send that text when they are reset.
    kept: Option<String>,
    kept_at: Option<xproto::Timestamp>,
}

impl ComposedText {
    /// Call this for everything that the window gets from the input method. Returns whether the
    /// window already has the text.
    pub(crate) fn is_copy(&mut self, input: &ImeInput) -> bool {
        match input {
            ImeInput::SetMarkedText(text, _) => {
                self.shown.clone_from(text);
                // A key can start the next composition before IBus sends the kept text. A
                // composition that gets to the same text commits it itself.
                if (!text.is_empty() && self.kept_at.is_some()) || self.kept.as_ref() == Some(text)
                {
                    self.kept = None;
                    self.kept_at = None;
                }
            }
            ImeInput::UnmarkText => self.keep(),
            ImeInput::InsertText(text) => {
                self.shown.clear();
                self.kept_at = None;
                return self.kept.take().as_ref() == Some(text);
            }
            _ => self.shown.clear(),
        }
        false
    }

    /// Call this when a composition ends without the input method, because its text stays in the
    /// window or the app has replaced it.
    pub(super) fn keep(&mut self) {
        if let Some(shown) = self.take_shown() {
            self.kept = Some(shown);
            self.kept_at = None;
        }
    }

    /// Ends the composition in the pressed window, which keeps its text.
    pub(crate) fn keep_on_press(&mut self, pressed_at: xproto::Timestamp) {
        if let Some(shown) = self.take_shown() {
            self.kept = Some(shown);
            self.kept_at = Some(pressed_at);
        }
    }

    /// The input method answers in order. Once it returns a key from after the
    /// press, it has nothing left to say about the reset.
    pub(crate) fn key_returned(&mut self, key_time: xproto::Timestamp) {
        if let Some(pressed_at) = self.kept_at
            // IBus sends keys that an engine makes up without a time.
            && key_time != x11rb::CURRENT_TIME
            // Server time wraps around every 49 days.
            && key_time.wrapping_sub(pressed_at).cast_signed() > 0
        {
            self.kept = None;
            self.kept_at = None;
        }
    }

    /// Ends the composition and returns the text to put in its place.
    pub(super) fn commit(&mut self) -> Option<String> {
        let shown = self.take_shown()?;
        self.kept = Some(shown.clone());
        self.kept_at = None;
        Some(shown)
    }

    fn take_shown(&mut self) -> Option<String> {
        Some(std::mem::take(&mut self.shown)).filter(|text| !text.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(composed: &mut ComposedText, texts: &[&str]) {
        for text in texts {
            assert!(!composed.is_copy(&ImeInput::SetMarkedText(text.to_string(), None)));
        }
    }

    fn is_copy(composed: &mut ComposedText, text: &str) -> bool {
        composed.is_copy(&ImeInput::InsertText(text.to_owned()))
    }

    #[test]
    fn a_late_copy_is_ignored_when_the_next_composition_has_started() {
        let mut composed = ComposedText::default();
        show(&mut composed, &["ㄱ", "그", "글"]);
        composed.keep();
        show(&mut composed, &["", "ㅎ", ""]);
        assert!(is_copy(&mut composed, "글"));
        show(&mut composed, &["하", "한", ""]);
        assert!(!is_copy(&mut composed, "한"));
    }

    #[test]
    fn the_same_text_can_be_composed_again() {
        let mut composed = ComposedText::default();
        show(&mut composed, &["ㄱ", "그", "글"]);
        assert_eq!(composed.commit().as_deref(), Some("글"));
        show(&mut composed, &["ㄱ", "그", "글", ""]);
        assert!(!is_copy(&mut composed, "글"));
        assert_eq!(composed.commit(), None);
    }

    #[test]
    fn repeated_keep_preserves_kept_text_for_late_copy() {
        let mut composed = ComposedText::default();
        show(&mut composed, &["ㄱ", "그", "글"]);
        composed.keep();
        composed.keep();
        assert_eq!(composed.commit(), None);
        assert!(is_copy(&mut composed, "글"));
    }

    #[test]
    fn unmark_after_keep_preserves_kept_text_for_late_copy() {
        let mut composed = ComposedText::default();
        show(&mut composed, &["ㄱ", "그", "글"]);
        composed.keep();
        assert!(!composed.is_copy(&ImeInput::UnmarkText));
        assert!(is_copy(&mut composed, "글"));
    }

    #[test]
    fn commit_after_keep_returns_none_and_preserves_kept_text() {
        let mut composed = ComposedText::default();
        show(&mut composed, &["ㄱ", "그", "글"]);
        composed.keep();
        assert_eq!(composed.commit(), None);
        assert!(is_copy(&mut composed, "글"));
    }

    #[test]
    fn repeated_commit_returns_none_and_preserves_kept_text() {
        let mut composed = ComposedText::default();
        show(&mut composed, &["ㄱ", "그", "글"]);
        assert_eq!(composed.commit().as_deref(), Some("글"));
        assert_eq!(composed.commit(), None);
        assert!(is_copy(&mut composed, "글"));
    }
}
