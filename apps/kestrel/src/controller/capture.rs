//! Screenshots: capturing, recent captures, the editor, the follow-up after a
//! screenshot, and the capture settings.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use adw::{glib, prelude::*};
use kestrel::{ApplicationCommand, CaptureCommand, CaptureId, FocusTarget};
use kestrel_platform::notifications::CaptureNotificationAction;

use super::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};
use crate::capture_editor;

pub(crate) enum CaptureOperation {
    Begin(Option<kestrel::CaptureMode>),
    Cancel,
    CopyText(CaptureId),
    Save {
        id: CaptureId,
        destination: PathBuf,
    },
    SaveEdit {
        id: CaptureId,
        plan: kestrel::EditPlan,
    },
    Delete(CaptureId),
    Clear,
    SetLimit(kestrel::CaptureLimit),
    SetAfterScreenshot(kestrel::CaptureAfterScreenshot),
}

/// Runs one capture command from the window, editor, notification, or command
/// line. Copying and opening the editor stay on the GTK thread.
pub(crate) fn dispatch(
    controller: &Rc<ApplicationController>,
    application: &adw::Application,
    command: CaptureCommand,
) {
    let operation = match command {
        CaptureCommand::FollowUp { id, action } => {
            let action = match action {
                kestrel::CaptureFollowUpAction::Open => CaptureNotificationAction::Open,
                kestrel::CaptureFollowUpAction::Edit => CaptureNotificationAction::Edit,
                kestrel::CaptureFollowUpAction::Copy => CaptureNotificationAction::Copy,
            };
            controller.handle_capture_follow_up(application, id, action);
            return;
        }
        CaptureCommand::Copy(id) => {
            controller.copy_capture(id);
            return;
        }
        CaptureCommand::EditLatest => {
            controller.focus(application, FocusTarget::Capture);
            let id = controller
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .runtime
                .capture_snapshot()
                .entries
                .first()
                .map(|entry| entry.id);
            if let Some(id) = id {
                controller.open_capture_editor(id);
            } else {
                controller.show_message("No captured screenshots are available");
            }
            return;
        }
        CaptureCommand::Edit(id) => {
            controller.focus(application, FocusTarget::Capture);
            controller.open_capture_editor(id);
            return;
        }
        CaptureCommand::SetLimit(limit) => {
            controller.request_operation(
                ControllerOperation::Capture(CaptureOperation::SetLimit(limit)),
                "kestrel-capture-limit",
            );
            return;
        }
        CaptureCommand::SetAfterScreenshot(after) => {
            controller.request_operation(
                ControllerOperation::Capture(CaptureOperation::SetAfterScreenshot(after)),
                "kestrel-capture-after-screenshot",
            );
            return;
        }
        CaptureCommand::Begin(mode) => CaptureOperation::Begin(mode),
        CaptureCommand::Cancel => CaptureOperation::Cancel,
        CaptureCommand::CopyText(id) => CaptureOperation::CopyText(id),
        CaptureCommand::Save { id, destination } => CaptureOperation::Save { id, destination },
        CaptureCommand::SaveEdit { id, plan } => CaptureOperation::SaveEdit { id, plan },
        CaptureCommand::Delete(id) => CaptureOperation::Delete(id),
        CaptureCommand::Clear => CaptureOperation::Clear,
    };
    controller.request_targeted_operation(
        ControllerOperation::Capture(operation),
        "kestrel-capture",
        TargetedPanel::Capture,
    );
}

/// The capture to follow up on, unless it was already handled.
pub(crate) fn capture_follow_up_decision<T: Copy + PartialEq>(
    captured: Option<T>,
    last_handled: Option<T>,
    after: kestrel::CaptureAfterScreenshot,
) -> Option<(T, kestrel::CaptureAfterScreenshot)> {
    captured
        .filter(|id| last_handled != Some(*id))
        .map(|id| (id, after))
}

impl ApplicationController {
    fn capture_png(&self, id: CaptureId) -> Result<Vec<u8>, String> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .capture_png(id)
    }

    fn copy_capture(&self, id: CaptureId) {
        let window = self.window.borrow();
        let Some(view) = window.as_ref() else {
            return;
        };
        let message = self
            .capture_png(id)
            .and_then(|png| {
                adw::gdk::Texture::from_bytes(&glib::Bytes::from_owned(png))
                    .map_err(|_| "The capture could not be decoded".to_owned())
            })
            .map(|texture| {
                view.window.clipboard().set_texture(&texture);
                "Capture copied to the clipboard".to_owned()
            })
            .unwrap_or_else(|error| error);
        view.show_message(&message);
    }

    fn open_capture_editor(&self, id: CaptureId) {
        let window = self.window.borrow();
        let Some(view) = window.as_ref() else {
            return;
        };
        match self
            .capture_png(id)
            .and_then(|png| kestrel::decode_png(&png).map_err(|error| error.to_string()))
        {
            Ok(image) => {
                let (text, shelf) = {
                    let guard = self
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let shelf = guard
                        .runtime
                        .shelf_is_running()
                        .then(|| guard.configuration.shelf.limits());
                    (guard.runtime.editor_text_recognizer(), shelf)
                };
                capture_editor::open(
                    view.window.upcast_ref(),
                    Some(id),
                    image,
                    text,
                    self.commands.clone(),
                    None,
                    shelf,
                );
            }
            Err(error) => view.show_message(&error),
        }
    }

    fn handle_capture_follow_up(
        self: &Rc<Self>,
        application: &adw::Application,
        id: CaptureId,
        action: CaptureNotificationAction,
    ) {
        self.focus(application, FocusTarget::Capture);
        match action {
            CaptureNotificationAction::Open => {}
            CaptureNotificationAction::Edit => self.open_capture_editor(id),
            CaptureNotificationAction::Copy => self.copy_capture(id),
        }
    }
}

impl ControllerState {
    pub(crate) fn run_capture_operation(
        &mut self,
        operation: CaptureOperation,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let message = match operation {
            CaptureOperation::Begin(mode) => self
                .runtime
                .begin_capture(mode)
                .map(|()| "Screenshot started".to_owned())
                .unwrap_or_else(|error| error),
            CaptureOperation::Cancel => {
                self.runtime.cancel_capture();
                "Screenshot cancellation requested".to_owned()
            }
            CaptureOperation::CopyText(id) => match self.runtime.capture_text(id) {
                Ok(Some(text)) => {
                    let characters = text.chars().count();
                    // The text reaches the clipboard only; it is not kept.
                    match self.commands.try_send(ApplicationCommand::CopyText(text)) {
                        Ok(()) => {
                            format!("Copied {characters} characters of text from the capture")
                        }
                        Err(_) => "The text could not be copied".to_owned(),
                    }
                }
                Ok(None) => "No text found in this capture".to_owned(),
                Err(error) => error,
            },
            CaptureOperation::Save { id, destination } => self
                .runtime
                .export_capture(id, &destination)
                .map(|()| {
                    format!(
                        "Saved {}",
                        destination
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    )
                })
                .unwrap_or_else(|error| error),
            CaptureOperation::SaveEdit { id, plan } => self
                .runtime
                .save_capture_edit(id, &plan)
                .map(|()| "Edited copy added to recent captures".to_owned())
                .unwrap_or_else(|error| error),
            CaptureOperation::Delete(id) => self
                .runtime
                .delete_capture(id)
                .map(|()| "Capture deleted".to_owned())
                .unwrap_or_else(|error| error),
            CaptureOperation::Clear => self
                .runtime
                .clear_captures()
                .map(|()| "Recent captures cleared".to_owned())
                .unwrap_or_else(|error| error),
            CaptureOperation::SetLimit(limit) => {
                let mut candidate = self.configuration.clone();
                let message = match limit {
                    kestrel::CaptureLimit::MaxEntries(entries) => {
                        candidate.capture.max_entries = entries;
                        format!("Recent captures keep at most {entries} images")
                    }
                    kestrel::CaptureLimit::MaxTotalMegabytes(megabytes) => {
                        candidate.capture.max_total_megabytes = megabytes;
                        format!("Recent captures use at most {megabytes} MiB")
                    }
                    kestrel::CaptureLimit::MaxAgeHours(hours) => {
                        candidate.capture.max_age_hours = hours;
                        format!("Captures are removed after {hours} hours")
                    }
                };
                return self.commit_configuration(candidate, config_path, message);
            }
            CaptureOperation::SetAfterScreenshot(after) => {
                let mut candidate = self.configuration.clone();
                candidate.capture.after_screenshot = after;
                return self.commit_configuration(
                    candidate,
                    config_path,
                    format!("After a screenshot: {}", after.label()),
                );
            }
        };
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::capture_follow_up_decision;
    use kestrel::CaptureAfterScreenshot;

    #[test]
    fn capture_follow_up_runs_once_for_new_screenshot() {
        assert_eq!(
            capture_follow_up_decision(Some(41u64), None, CaptureAfterScreenshot::Notify),
            Some((41, CaptureAfterScreenshot::Notify))
        );
        assert_eq!(
            capture_follow_up_decision(Some(41u64), Some(41), CaptureAfterScreenshot::Notify),
            None
        );
    }

    #[test]
    fn edited_copy_does_not_retrigger_original_capture_follow_up() {
        assert_eq!(
            capture_follow_up_decision(Some(42u64), Some(42), CaptureAfterScreenshot::Edit),
            None
        );
    }
}
