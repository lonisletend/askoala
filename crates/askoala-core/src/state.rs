//! Window lifecycle decisions for the resident daemon.
//!
//! The daemon owns at most one launcher window. Hiding destroys it, so the
//! compositor forgets it (no Dock or Alt+Tab entry), and showing opens a new
//! one, which GNOME focuses without an activation token. See
//! `docs/design.md` section 4.3.

use crate::WindowAction;

/// What the daemon does for a request, given whether a window exists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowStep {
    /// Open a new window with the request applied and focus its input.
    Open,
    /// Apply the request to the existing window and focus it again.
    Refocus,
    /// Destroy the existing window.
    Close,
    /// Nothing to do.
    Nothing,
}

impl WindowStep {
    /// Whether a window exists after the step.
    #[must_use]
    pub const fn leaves_window(self, had_window: bool) -> bool {
        match self {
            Self::Open | Self::Refocus => true,
            Self::Close => false,
            Self::Nothing => had_window,
        }
    }
}

#[must_use]
pub fn plan(action: WindowAction, has_window: bool) -> WindowStep {
    match (action, has_window) {
        (WindowAction::Show | WindowAction::Invoke | WindowAction::Toggle, false) => {
            WindowStep::Open
        }
        (WindowAction::Show | WindowAction::Invoke, true) => WindowStep::Refocus,
        (WindowAction::Hide | WindowAction::Toggle, true) => WindowStep::Close,
        (WindowAction::Hide, false) => WindowStep::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::{WindowStep, plan};
    use crate::WindowAction;

    #[test]
    fn decision_table() {
        use WindowAction::{Hide, Invoke, Show, Toggle};
        let cases = [
            (Show, false, WindowStep::Open),
            (Show, true, WindowStep::Refocus),
            (Invoke, false, WindowStep::Open),
            (Invoke, true, WindowStep::Refocus),
            (Toggle, false, WindowStep::Open),
            (Toggle, true, WindowStep::Close),
            (Hide, false, WindowStep::Nothing),
            (Hide, true, WindowStep::Close),
        ];
        for (action, has_window, expected) in cases {
            assert_eq!(
                plan(action, has_window),
                expected,
                "{action:?} {has_window}"
            );
        }
    }

    #[test]
    fn repeated_toggles_alternate() {
        let mut has_window = false;
        let mut open = Vec::new();
        for _ in 0..6 {
            has_window = plan(WindowAction::Toggle, has_window).leaves_window(has_window);
            open.push(has_window);
        }
        assert_eq!(open, [true, false, true, false, true, false]);
    }
}
