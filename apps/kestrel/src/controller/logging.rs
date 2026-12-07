//! Logging: the settings, the log folder, the log files, and the problem
//! report.

use std::{path::Path, rc::Rc};

use adw::prelude::*;
use kestrel::LoggingCommand;

use super::{ApplicationController, ControllerOperation, ControllerState};

/// Logging commands that run as controller operations; opening the folder and
/// the problem report stay on the GTK thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoggingOperation {
    Set(kestrel::LoggingSetting),
    Clear,
}

/// Runs one logging command from Settings.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: LoggingCommand) {
    match command {
        LoggingCommand::Set(setting) => controller.request_operation(
            ControllerOperation::Logging(LoggingOperation::Set(setting)),
            "kestrel-logging-setting",
        ),
        LoggingCommand::ClearLogs => controller.request_operation(
            ControllerOperation::Logging(LoggingOperation::Clear),
            "kestrel-clear-logs",
        ),
        LoggingCommand::OpenLogFolder => {
            let Some(logger) = kestrel::logging::logger() else {
                controller.show_message("Logging is unavailable without a home folder");
                return;
            };
            if let Err(error) = logger.ensure_directory() {
                controller.show_message(&format!("The log folder was not created: {error}"));
                return;
            }
            let uri = gtk::gio::File::for_path(logger.directory()).uri();
            super::launch_uri(controller, &uri);
        }
        LoggingCommand::ReportProblem => {
            let environment = kestrel::bug_report::ReportEnvironment::from_system();
            let uri = kestrel::bug_report::bug_report_url(&environment);
            super::launch_uri(controller, &uri);
        }
    }
}

impl ControllerState {
    pub(crate) fn run_logging_operation(
        &mut self,
        operation: LoggingOperation,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match operation {
            LoggingOperation::Set(setting) => {
                let mut candidate = self.configuration.clone();
                let message = match setting {
                    kestrel::LoggingSetting::Debug(true) => {
                        candidate.logging.debug = true;
                        "Debug logging is on".to_owned()
                    }
                    kestrel::LoggingSetting::Debug(false) => {
                        candidate.logging.debug = false;
                        "Debug logging is off".to_owned()
                    }
                    kestrel::LoggingSetting::RetentionDays(days) => {
                        candidate.logging.retention_days = days;
                        format!("Logs are kept for {days} days")
                    }
                    kestrel::LoggingSetting::MaxTotalMegabytes(megabytes) => {
                        candidate.logging.max_total_megabytes = megabytes;
                        format!("Logs use at most {megabytes} MB")
                    }
                };
                self.commit_configuration(candidate, config_path, message)
            }
            LoggingOperation::Clear => match kestrel::logging::logger() {
                Some(logger) => match logger.clear() {
                    Ok(removed) => Ok(format!("Removed {removed} log file(s)")),
                    Err(error) => Err(format!("The logs were not cleared: {error}")),
                },
                None => Ok("Logging is unavailable without a home folder".to_owned()),
            },
        }
    }
}
