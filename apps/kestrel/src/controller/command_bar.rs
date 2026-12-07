//! Command bar: the query whose results the window shows, running a result,
//! pins, the learned ranking, the result limit, and the result providers.

use std::{path::Path, rc::Rc};

use kestrel::{CommandBarCommand, CommandProviderSwitch};

use super::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

/// Runs one command bar command from the window, the floating bar, or Settings.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: CommandBarCommand) {
    let (worker_name, targeted) = match &command {
        CommandBarCommand::Query(_) => ("kestrel-command-query", true),
        CommandBarCommand::Run(_) | CommandBarCommand::Pin { .. } => ("kestrel-command-run", true),
        CommandBarCommand::ResetRanking => ("kestrel-command-reset", true),
        CommandBarCommand::SetResultLimit(_) => ("kestrel-command-limit", false),
        CommandBarCommand::SetProvider(_) => ("kestrel-command-provider", false),
    };
    let operation = ControllerOperation::CommandBar(command);
    if targeted {
        controller.request_command_operation(operation, worker_name);
    } else {
        controller.request_operation(operation, worker_name);
    }
}

impl ApplicationController {
    /// Queues command-bar work; the newest query survives a busy worker.
    pub(crate) fn request_command_operation(
        &self,
        operation: ControllerOperation,
        worker_name: &'static str,
    ) {
        if let ControllerOperation::CommandBar(CommandBarCommand::Query(query)) = &operation {
            if self.refreshing.get() {
                *self.pending_command_query.borrow_mut() = Some(query.clone());
                return;
            }
        }
        // A run can switch features, apply presets, or change configuration,
        // so it renders every panel; queries and ranking edits stay targeted.
        if matches!(
            &operation,
            ControllerOperation::CommandBar(CommandBarCommand::Run(_))
        ) {
            self.request_operation(operation, worker_name);
            return;
        }
        self.request_targeted_operation(operation, worker_name, TargetedPanel::Commands);
    }
}

impl ControllerState {
    pub(crate) fn run_command_bar_operation(
        &mut self,
        command: CommandBarCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match command {
            CommandBarCommand::Query(query) => {
                self.command_query = query.clone();
                self.refresh_command_results();
                Ok(String::new())
            }
            CommandBarCommand::Run(id) => Ok(self.run_command_result(&id, config_path)),
            CommandBarCommand::Pin { id, pinned } => {
                Ok(match self.runtime.set_command_pinned(&id, pinned) {
                    Ok(()) => {
                        self.refresh_command_results();
                        format!("{} \"{id}\"", if pinned { "Pinned" } else { "Unpinned" })
                    }
                    Err(error) => format!("The pin was not saved: {error}"),
                })
            }
            CommandBarCommand::ResetRanking => Ok(match self.runtime.reset_command_ranking() {
                Ok(()) => {
                    self.refresh_command_results();
                    "Command ranking reset".to_owned()
                }
                Err(error) => format!("The ranking was not reset: {error}"),
            }),
            CommandBarCommand::SetResultLimit(results) => {
                let mut candidate = self.configuration.clone();
                candidate.command_bar.max_results = results;
                self.commit_configuration(
                    candidate,
                    config_path,
                    format!("The command bar shows at most {results} results"),
                )
            }
            CommandBarCommand::SetProvider(switch) => {
                let mut candidate = self.configuration.clone();
                let message = match switch {
                    CommandProviderSwitch::Applications(enabled) => {
                        candidate.command_bar.enable_applications = enabled;
                        format!("Application results {}", if enabled { "on" } else { "off" })
                    }
                    CommandProviderSwitch::Files(enabled) => {
                        candidate.command_bar.enable_files = enabled;
                        if enabled && candidate.command_bar.file_roots.is_empty() {
                            "File search stays off until a root is configured".to_owned()
                        } else {
                            format!("File results {}", if enabled { "on" } else { "off" })
                        }
                    }
                    CommandProviderSwitch::Scripts(enabled) => {
                        candidate.command_bar.enable_scripts = enabled;
                        format!("Script results {}", if enabled { "on" } else { "off" })
                    }
                    CommandProviderSwitch::Emoji(enabled) => {
                        candidate.command_bar.enable_emoji = enabled;
                        format!("Emoji results {}", if enabled { "on" } else { "off" })
                    }
                    CommandProviderSwitch::Windows(enabled) => {
                        candidate.command_bar.enable_windows = enabled;
                        format!("Window results {}", if enabled { "on" } else { "off" })
                    }
                    CommandProviderSwitch::Clipboard(enabled) => {
                        candidate.command_bar.enable_clipboard = enabled;
                        format!("Clipboard results {}", if enabled { "on" } else { "off" })
                    }
                };
                self.commit_configuration(candidate, config_path, message)
            }
        }
    }
}
