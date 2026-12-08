//! Keyboard focus for the menu and the dialogs, so the app works without a mouse (a kiosk
//! session with the touchpad off, 2026-12-08). While the menu or a dialog is built, every
//! control registers itself with a [`Focus`] in reading order, saying what Enter or Space,
//! Left and Right do; the key handler builds the same overlay again to get that list, so the
//! order the user tabs through is always the order on screen.

use iced::widget::container;
use iced::{Border, Color, Element, Padding, Theme};

use crate::Message;
use crate::palette;

/// One control as the keyboard sees it.
#[derive(Debug, Clone, Default)]
pub struct Control {
    /// Enter or Space.
    pub activate: Option<Message>,
    /// Left arrow: the previous choice, off, or a smaller value.
    pub left: Option<Message>,
    /// Right arrow: the next choice, on, or a larger value.
    pub right: Option<Message>,
    /// Focused when the dialog opens, so Enter does the expected thing at once.
    pub default: bool,
}

impl Control {
    pub fn button(message: Message) -> Self {
        Self { activate: Some(message), ..Self::default() }
    }

    pub fn default_button(message: Message) -> Self {
        Self { default: true, ..Self::button(message) }
    }

    /// A switch or checkbox: Enter flips it, Left turns it off, Right on.
    pub fn switch(on: bool, set: impl Fn(bool) -> Message) -> Self {
        Self { activate: Some(set(!on)), left: Some(set(false)), right: Some(set(true)), default: false }
    }

    /// A drop-down: Left and Right step through the options, wrapping; Enter takes the next.
    pub fn choice<T: PartialEq + Clone>(options: &[T], selected: &T, select: impl Fn(T) -> Message) -> Self {
        let n = options.len();
        let i = options.iter().position(|o| o == selected).unwrap_or(0);
        let at = |j: usize| (n > 0).then(|| select(options[j % n].clone()));
        let next = at(i + 1);
        Self { activate: next.clone(), left: at(i + n.saturating_sub(1)), right: next, default: false }
    }

    /// A slider: Left and Right move it one step within its range.
    pub fn slider(value: f32, min: f32, max: f32, step: f32, set: impl Fn(f32) -> Message) -> Self {
        let snap = |v: f32| ((v / step).round() * step).clamp(min, max);
        Self { left: Some(set(snap(value - step))), right: Some(set(snap(value + step))), ..Self::default() }
    }
}

/// The controls of the overlay being built, and which one shows the focus ring.
pub struct Focus {
    focused: Option<usize>,
    /// Nothing chosen yet with the keyboard: the default control (if any) has the focus.
    use_default: bool,
    pub controls: Vec<Control>,
}

impl Focus {
    /// `focused` is the control picked with the keyboard; with none, the overlay's default
    /// control has the focus when `top` (this overlay is the one receiving keys).
    pub fn new(focused: Option<usize>, top: bool) -> Self {
        Self { focused, use_default: top && focused.is_none(), controls: Vec::new() }
    }

    /// Register the next control; true if it has the focus.
    pub fn add(&mut self, control: Control) -> bool {
        let index = self.controls.len();
        let on = self.focused == Some(index) || (self.use_default && control.default);
        self.controls.push(control);
        on
    }

    /// The control that has the focus once the whole overlay is registered.
    pub fn current(&self) -> Option<usize> {
        match self.focused {
            Some(i) if i < self.controls.len() => Some(i),
            Some(_) => None,
            None if self.use_default => self.controls.iter().position(|c| c.default),
            None => None,
        }
    }
}

/// `content` with a focus ring around it when `focused`. The ring's space is kept when it is
/// hidden, so moving the focus does not shift anything.
pub fn ring<'a>(content: impl Into<Element<'a, Message>>, focused: bool) -> container::Container<'a, Message> {
    container(content).padding(Padding::new(2.0)).style(move |theme: &Theme| {
        let color = if focused { palette::link(&theme.palette()) } else { Color::TRANSPARENT };
        container::Style { border: Border::default().rounded(7.0).width(2.0).color(color), ..container::Style::default() }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_control_has_the_focus_until_the_keyboard_moves_it() {
        let mut f = Focus::new(None, true);
        assert!(!f.add(Control::button(Message::Save)));
        assert!(f.add(Control::default_button(Message::CloseMenu)));
        assert_eq!(f.current(), Some(1));

        let mut f = Focus::new(Some(0), true);
        assert!(f.add(Control::button(Message::Save)));
        assert!(!f.add(Control::default_button(Message::CloseMenu)));
        assert_eq!(f.current(), Some(0));

        let mut f = Focus::new(None, false);
        assert!(!f.add(Control::default_button(Message::CloseMenu)), "an overlay underneath shows no ring");
        assert_eq!(f.current(), None);
    }

    #[test]
    fn choices_wrap_and_sliders_stay_in_range() {
        let c = Control::choice(&[1, 2, 3], &3, |v| Message::SetSize(v as f32));
        assert!(matches!(c.right, Some(Message::SetSize(v)) if v == 1.0));
        assert!(matches!(c.left, Some(Message::SetSize(v)) if v == 2.0));
        let s = Control::slider(1.0, 0.0, 1.0, 0.05, Message::SetSoundVolume);
        assert!(matches!(s.right, Some(Message::SetSoundVolume(v)) if v == 1.0));
        assert!(matches!(s.left, Some(Message::SetSoundVolume(v)) if (v - 0.95).abs() < 1e-6));
    }
}
