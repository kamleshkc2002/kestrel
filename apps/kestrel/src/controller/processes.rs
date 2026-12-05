//! Process inspector: search, refresh, confirmed actions, and the inspector
//! limits.

use std::{path::Path, rc::Rc, sync::Arc, thread};

use adw::prelude::*;
use kestrel::{ApplicationCommand, ProcessActionKind, ProcessLimit, ProcessesCommand};
use kestrel_platform::processes::ProcessIdentity;

use crate::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

pub(crate) enum ProcessesOperation {
    Refresh,
    SetLimit(ProcessLimit),
}

/// Runs one process inspector command from the window or Settings.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: ProcessesCommand) {
    match command {
        ProcessesCommand::Search(query) => controller.search_processes(query),
        ProcessesCommand::Refresh => controller.request_targeted_operation(
            ControllerOperation::Processes(ProcessesOperation::Refresh),
            "kestrel-processes",
            TargetedPanel::Processes,
        ),
        ProcessesCommand::Confirm { identity, action } => {
            controller.confirm_process(identity, action);
        }
        ProcessesCommand::Run { identity, action } => {
            controller.request_process_action(identity, action);
        }
        ProcessesCommand::SetLimit(limit) => controller.request_operation(
            ControllerOperation::Processes(ProcessesOperation::SetLimit(limit)),
            "kestrel-process-limit",
        ),
    }
}

impl ApplicationController {
    fn confirm_process(&self, identity: ProcessIdentity, action: ProcessActionKind) {
        let result = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .process_confirmation(identity, action);
        let window = self.window.borrow();
        let Some(view) = window.as_ref() else {
            return;
        };
        let confirmation = match result {
            Ok(confirmation) => confirmation,
            Err(error) => {
                view.show_message(&error);
                return;
            }
        };
        let (heading, confirm) = match action {
            ProcessActionKind::Terminate => ("End process?", "End"),
            ProcessActionKind::Kill => ("Kill process?", "Kill"),
            ProcessActionKind::Restart { .. } => ("Restart?", "Restart"),
        };
        let dialog = adw::MessageDialog::builder()
            .transient_for(&view.window)
            .heading(heading)
            .body(confirmation.scope)
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("confirm", confirm)]);
        if confirmation.can_escalate {
            // Escalation sends SIGKILL to members still running after the deadline.
            dialog.add_response("force", "Force restart");
            dialog.set_response_appearance("force", adw::ResponseAppearance::Destructive);
        }
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("cancel"));
        dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
        let commands = self.commands.clone();
        dialog.connect_response(None, move |dialog, response| {
            let action = match (response, action) {
                ("confirm", action) => Some(action),
                ("force", ProcessActionKind::Restart { .. }) => {
                    Some(ProcessActionKind::Restart { escalate: true })
                }
                _ => None,
            };
            if let Some(action) = action {
                let _ = commands.try_send(ApplicationCommand::Processes(ProcessesCommand::Run {
                    identity,
                    action,
                }));
            }
            dialog.close();
        });
        dialog.present();
    }

    /// Filters the process list on the GTK thread; rows are already bounded.
    fn search_processes(&self, query: String) {
        let processes = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.process_query = query;
            guard.runtime.processes_view_model(&guard.process_query)
        };
        if let Some(view) = self.window.borrow().as_ref() {
            view.set_processes(&processes);
        }
    }

    /// Runs a confirmed action on a worker without holding the controller
    /// lock, since a termination waits for its grace period.
    fn request_process_action(&self, identity: ProcessIdentity, action: ProcessActionKind) {
        if self.refreshing.replace(true) {
            if let Some(view) = self.window.borrow().as_ref() {
                view.show_message("Another operation is still running");
            }
            return;
        }
        if let Some(view) = self.window.borrow().as_ref() {
            view.set_refreshing(true);
        }
        self.targeted.set(TargetedPanel::Processes);
        let state = Arc::clone(&self.state);
        let results = self.refresh_results.clone();
        let worker = thread::Builder::new()
            .name("kestrel-process-action".to_owned())
            .spawn(move || {
                let running = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .runtime
                    .processes_is_running();
                let message = if running {
                    kestrel::run_process_action(identity, action)
                } else {
                    "Processes are not running; enable system.processes in the Feature Hub."
                        .to_owned()
                };
                let guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let _ = guard.runtime.refresh_processes();
                let _ = results.send_blocking(Ok((guard.view_model(), message)));
            });
        if let Err(error) = worker {
            log::warn!("kestrel-process-action could not start");
            self.finish_refresh(Err(format!(
                "Could not start the process action worker: {error}"
            )));
        }
    }
}

impl ControllerState {
    pub(crate) fn run_processes_operation(
        &mut self,
        operation: ProcessesOperation,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match operation {
            ProcessesOperation::Refresh => Ok(self
                .runtime
                .refresh_processes()
                .map(|()| "Process list refresh requested".to_owned())
                .unwrap_or_else(|error| error)),
            ProcessesOperation::SetLimit(limit) => {
                let mut candidate = self.configuration.clone();
                let message = match limit {
                    ProcessLimit::RefreshMillis(millis) => {
                        candidate.processes.refresh_millis = millis;
                        format!("Processes refresh every {millis} ms")
                    }
                    ProcessLimit::MaxRows(rows) => {
                        candidate.processes.max_rows = rows;
                        format!("Processes show at most {rows} rows")
                    }
                };
                self.commit_configuration(candidate, config_path, message)
            }
        }
    }
}
