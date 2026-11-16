use thiserror::Error;

use crate::WindowAction;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendMode {
    GnomeShell,
    ProcessRestart,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowState {
    Starting,
    ResidentMinimized,
    Showing,
    Visible,
    Hiding,
    Exiting,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowStateMachine {
    state: WindowState,
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("cannot apply {action:?} while window is {state:?}")]
pub struct StateTransitionError {
    pub state: WindowState,
    pub action: WindowAction,
}

impl WindowStateMachine {
    #[must_use]
    pub fn new(mode: BackendMode) -> Self {
        Self {
            state: match mode {
                BackendMode::GnomeShell => WindowState::ResidentMinimized,
                BackendMode::ProcessRestart => WindowState::Starting,
            },
        }
    }

    #[must_use]
    pub fn state(self) -> WindowState {
        self.state
    }

    /// Begins a serialized window transition for the selected backend.
    ///
    /// # Errors
    ///
    /// Returns an error when the action is invalid for the current state.
    pub fn begin(
        &mut self,
        action: WindowAction,
        mode: BackendMode,
    ) -> Result<WindowState, StateTransitionError> {
        self.state = match (self.state, action, mode) {
            (
                WindowState::Starting | WindowState::ResidentMinimized,
                WindowAction::Show | WindowAction::Invoke,
                _,
            ) => WindowState::Showing,
            (WindowState::Starting | WindowState::ResidentMinimized, WindowAction::Toggle, _) => {
                WindowState::Showing
            }
            (
                WindowState::Visible,
                WindowAction::Hide | WindowAction::Toggle,
                BackendMode::GnomeShell,
            ) => WindowState::Hiding,
            (
                WindowState::Visible,
                WindowAction::Hide | WindowAction::Toggle,
                BackendMode::ProcessRestart,
            ) => WindowState::Exiting,
            (WindowState::Visible, WindowAction::Show | WindowAction::Invoke, _) => {
                WindowState::Visible
            }
            (state, action, _) => return Err(StateTransitionError { state, action }),
        };
        Ok(self.state)
    }

    pub fn complete(&mut self, mode: BackendMode) {
        self.state = match self.state {
            WindowState::Showing => WindowState::Visible,
            WindowState::Hiding => WindowState::ResidentMinimized,
            WindowState::Exiting => WindowState::Exiting,
            state => state,
        };
        if mode == BackendMode::ProcessRestart && self.state == WindowState::ResidentMinimized {
            self.state = WindowState::Exiting;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_backend_keeps_a_resident_window() {
        let mut state = WindowStateMachine::new(BackendMode::GnomeShell);
        assert_eq!(
            state.begin(WindowAction::Show, BackendMode::GnomeShell),
            Ok(WindowState::Showing)
        );
        state.complete(BackendMode::GnomeShell);
        assert_eq!(state.state(), WindowState::Visible);
        assert_eq!(
            state.begin(WindowAction::Hide, BackendMode::GnomeShell),
            Ok(WindowState::Hiding)
        );
        state.complete(BackendMode::GnomeShell);
        assert_eq!(state.state(), WindowState::ResidentMinimized);
    }

    #[test]
    fn fallback_exits_when_hidden() {
        let mut state = WindowStateMachine::new(BackendMode::ProcessRestart);
        state
            .begin(WindowAction::Show, BackendMode::ProcessRestart)
            .unwrap();
        state.complete(BackendMode::ProcessRestart);
        assert_eq!(
            state.begin(WindowAction::Hide, BackendMode::ProcessRestart),
            Ok(WindowState::Exiting)
        );
    }
}
