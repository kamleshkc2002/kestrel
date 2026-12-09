//! Quick panel: its favorites and the entries the floating panel shows.

use std::{path::Path, rc::Rc};

use kestrel::QuickPanelCommand;
use kestrel::command_line::CommandLineAction;

use super::{ApplicationController, ControllerOperation, ControllerState};
use crate::window::QuickPanelEntry;

/// Runs one quick panel setting from the Settings page.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: QuickPanelCommand) {
    controller.request_operation(
        ControllerOperation::QuickPanel(command),
        "kestrel-quick-panel-settings",
    );
}

impl ApplicationController {
    /// Favorites in saved order, each with its current gate.
    pub(crate) fn quick_panel_entries(&self) -> Vec<QuickPanelEntry> {
        let favorites = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .configuration
            .quick_panel
            .favorites
            .clone();
        favorites
            .into_iter()
            .filter_map(|id| {
                let action = CommandLineAction::parse(&id).ok()?;
                Some(QuickPanelEntry {
                    gate: self.command_gate(action).map(|gate| gate.to_string()),
                    description: action.description(),
                    command: action.to_command(),
                    id,
                })
            })
            .collect()
    }
}

impl ControllerState {
    pub(crate) fn run_quick_panel_operation(
        &mut self,
        command: QuickPanelCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match command {
            QuickPanelCommand::SetFavorites(favorites) => {
                let mut candidate = self.configuration.clone();
                candidate.quick_panel.favorites = favorites;
                self.commit_configuration(
                    candidate,
                    config_path,
                    "Quick panel favorites updated".to_owned(),
                )
            }
        }
    }
}
