//! Window switcher: the floating switcher surface, selection, and commit.
//!
//! Opening reuses an open switcher surface and refreshes its entries; turning
//! the feature off, Escape, or losing focus closes it without switching.

use std::rc::Rc;

use adw::{glib, prelude::*};
use kestrel::command_line::CommandLineAction;
use kestrel::{
    ApplicationViewModel, FocusTarget, SwitcherMode, TraySwitcher, WindowSwitcherCommand,
    WindowSwitcherCommitOutcome,
};

use super::{ApplicationController, present_with};
use crate::window::FloatingSurface;

impl ApplicationController {
    /// Opens the floating switcher without raising the main window in `mode`,
    /// or the configured default when `None`, and refreshes it when it is
    /// already open.
    pub(crate) fn open_window_switcher(
        self: &Rc<Self>,
        application: &adw::Application,
        mode: Option<SwitcherMode>,
    ) {
        let startup_id = self.activation_token.take();
        let action = if mode == Some(SwitcherMode::AllWindows) {
            CommandLineAction::OpenWindowSwitcherAll
        } else {
            CommandLineAction::OpenWindowSwitcher
        };
        let mut gate = self.command_gate(action).map(|gate| gate.to_string());
        let model = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if gate.is_none() {
                if let Err(reason) = state.runtime.open_window_switcher_in(mode) {
                    gate = Some(reason);
                }
            } else {
                state.runtime.cancel_window_switcher();
            }
            state.runtime.window_switcher_view_model()
        };

        let existing = self
            .floating
            .borrow()
            .as_ref()
            .filter(|surface| {
                surface.kind == FocusTarget::WindowSwitcher && surface.is_gated() == gate.is_some()
            })
            .map(|surface| surface.window.clone());
        if let Some(window) = existing {
            if let Some(surface) = self.floating.borrow().as_ref() {
                surface.set_window_switcher(&model, gate.as_deref());
            }
            present_with(&window, startup_id.as_deref());
            return;
        }
        if self.floating.borrow().is_some() {
            self.close_floating();
        }

        let parent = self
            .window
            .borrow()
            .as_ref()
            .map(|view| view.window.clone().upcast::<gtk::Window>());
        let surface = FloatingSurface::window_switcher(
            application,
            parent.as_ref(),
            startup_id.as_deref(),
            &self.commands,
            &model,
            gate.as_deref(),
        );
        let weak_controller = Rc::downgrade(self);
        surface.window.connect_close_request(move |closing| {
            let Some(controller) = weak_controller.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let owned = controller
                .floating
                .borrow()
                .as_ref()
                .is_some_and(|surface| &surface.window == closing);
            if owned {
                controller.floating.borrow_mut().take();
                controller
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .runtime
                    .cancel_window_switcher();
            }
            glib::Propagation::Proceed
        });
        self.floating.replace(Some(surface));
    }

    fn close_window_switcher_surface(&self) {
        let window = self
            .floating
            .borrow()
            .as_ref()
            .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
            .map(|surface| surface.window.clone());
        let Some(window) = window else {
            return;
        };
        self.floating.borrow_mut().take();
        window.close();
    }

    /// Pushes the window switcher tray items' availability, if the tray is open.
    pub(crate) fn publish_tray_switcher(&self, view_model: &ApplicationViewModel) {
        let Some(sink) = self.tray_switcher.borrow().clone() else {
            return;
        };
        sink.publish(TraySwitcher::from_view_model(view_model));
    }
}

/// Handles one selection, commit, or cancel request from the surface.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: WindowSwitcherCommand) {
    match command {
        WindowSwitcherCommand::Move(direction) => {
            let model = {
                let mut state = controller
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let _ = state.runtime.move_window_switcher_selection(direction);
                state.runtime.window_switcher_view_model()
            };
            if let Some(surface) = controller
                .floating
                .borrow()
                .as_ref()
                .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
            {
                surface.set_window_switcher(&model, None);
            }
        }
        WindowSwitcherCommand::Commit { handle } => {
            let outcome = {
                let mut state = controller
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                state.runtime.commit_window_switcher(handle)
            };
            match outcome {
                Ok(WindowSwitcherCommitOutcome::Activated) => {
                    controller.close_window_switcher_surface();
                }
                Ok(_) => {
                    let model = {
                        let state = controller
                            .state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state.runtime.window_switcher_view_model()
                    };
                    if let Some(surface) = controller
                        .floating
                        .borrow()
                        .as_ref()
                        .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
                    {
                        surface.set_window_switcher(&model, None);
                    }
                }
                Err(message) => {
                    let model = {
                        let state = controller
                            .state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state.runtime.window_switcher_view_model()
                    };
                    if let Some(surface) = controller
                        .floating
                        .borrow()
                        .as_ref()
                        .filter(|surface| surface.kind == FocusTarget::WindowSwitcher)
                    {
                        surface.set_window_switcher(&model, Some(&message));
                    }
                }
            }
        }
        WindowSwitcherCommand::Cancel => {
            controller
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .runtime
                .cancel_window_switcher();
            controller.close_window_switcher_surface();
        }
    }
}
