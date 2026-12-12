//! Snippets: the library search and editor, insertion, and the snippet
//! settings.

use std::{path::Path, rc::Rc};

use kestrel::{SnippetDraft, SnippetLimit, SnippetsCommand};

use super::handoff::HandoffKind;
use super::{ApplicationController, ControllerOperation, ControllerState, TargetedPanel};

/// Maximum snippets returned per search.
const SNIPPET_SEARCH_LIMIT: usize = 100;

pub(crate) enum SnippetsOperation {
    Command(SnippetsCommand),
    /// Types the pending insertion once the handoff has settled.
    InsertSend,
}

/// Runs one snippet command from the Notes page or Settings.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: SnippetsCommand) {
    let (worker, setting) = match &command {
        SnippetsCommand::Insert(_) | SnippetsCommand::Save { .. } | SnippetsCommand::Delete(_) => {
            ("kestrel-snippet", false)
        }
        SnippetsCommand::Search(_) => ("kestrel-snippet-search", false),
        SnippetsCommand::Edit(_) => ("kestrel-snippet-edit", false),
        SnippetsCommand::New => ("kestrel-snippet-new", false),
        SnippetsCommand::Cancel => ("kestrel-snippet-cancel", false),
        SnippetsCommand::SetLimit(_) => ("kestrel-snippet-limit", true),
        SnippetsCommand::SetProvider(_) => ("kestrel-snippet-provider", true),
    };
    let operation = ControllerOperation::Snippets(SnippetsOperation::Command(command));
    if setting {
        controller.request_operation(operation, worker);
    } else {
        controller.request_snippet_operation(operation, worker);
    }
}

impl ApplicationController {
    /// Starts the observer when a snippet insertion has begun.
    pub(crate) fn begin_pending_snippet_observation(&self) {
        if self.snippet_insert_observing.get() {
            return;
        }
        let active = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .snippet_insertion_active();
        if active {
            self.snippet_insert_observing.set(true);
            self.begin_handoff_observation(HandoffKind::SnippetInsert);
        }
    }

    pub(crate) fn request_snippet_operation(
        &self,
        operation: ControllerOperation,
        worker_name: &'static str,
    ) {
        if let ControllerOperation::Snippets(SnippetsOperation::Command(SnippetsCommand::Search(
            query,
        ))) = &operation
        {
            if self.refreshing.get() {
                *self.pending_snippet_query.borrow_mut() = Some(query.clone());
                return;
            }
        }
        self.request_targeted_operation(operation, worker_name, TargetedPanel::Snippets);
    }
}

impl ControllerState {
    pub(crate) fn run_snippets_operation(
        &mut self,
        operation: SnippetsOperation,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let command = match operation {
            SnippetsOperation::InsertSend => return Ok(self.send_snippet_insert()),
            SnippetsOperation::Command(command) => command,
        };
        let message = match command {
            SnippetsCommand::Insert(name) => self.start_snippet_insert(&name),
            SnippetsCommand::Save {
                name,
                folder,
                trigger,
                content,
            } => {
                let submitted = SnippetDraft {
                    name: name.clone(),
                    folder: folder.clone(),
                    trigger: trigger.clone(),
                    content: content.clone(),
                };
                let snippet = kestrel_core::Snippet::new(
                    name.trim().to_string(),
                    optional_field(folder),
                    optional_field(trigger),
                    content,
                );
                let label = snippet.name.clone();
                match self.runtime.save_snippet(snippet) {
                    Ok(()) => {
                        self.snippet_draft = None;
                        self.snippet_draft_error = None;
                        self.refresh_snippet_matches();
                        format!("Snippet \"{label}\" saved")
                    }
                    Err(kestrel::SnippetSaveError::Invalid(error)) => {
                        self.snippet_draft = Some(submitted);
                        self.snippet_draft_error =
                            Some(kestrel::SnippetDraftError::from_error(&error));
                        format!("Snippet was not saved: {error}")
                    }
                    Err(error @ kestrel::SnippetSaveError::Storage(_)) => {
                        self.snippet_draft = Some(submitted);
                        self.snippet_draft_error = None;
                        format!("Snippet was not saved: {}", error.message())
                    }
                }
            }
            SnippetsCommand::Delete(name) => match self.runtime.delete_snippet(&name) {
                Ok(()) => {
                    self.refresh_snippet_matches();
                    if self
                        .snippet_draft
                        .as_ref()
                        .is_some_and(|draft| draft.name == name)
                    {
                        self.snippet_draft = None;
                        self.snippet_draft_error = None;
                    }
                    format!("Snippet \"{name}\" deleted")
                }
                Err(error) => format!("Snippet was not deleted: {error}"),
            },
            SnippetsCommand::Search(query) => {
                self.snippet_query = query.clone();
                self.refresh_snippet_matches();
                if query.trim().is_empty() {
                    String::new()
                } else {
                    format!("{} snippets match \"{query}\"", self.snippet_matches.len())
                }
            }
            SnippetsCommand::Edit(name) => match self.runtime.snippet_library().get(&name) {
                Some(snippet) => {
                    self.snippet_draft = Some(SnippetDraft {
                        name: snippet.name.clone(),
                        folder: snippet.folder.clone().unwrap_or_default(),
                        trigger: snippet.trigger.clone().unwrap_or_default(),
                        content: snippet.content.clone(),
                    });
                    self.snippet_draft_error = None;
                    format!("Editing \"{name}\"")
                }
                None => format!("No snippet named \"{name}\" is stored"),
            },
            SnippetsCommand::New => {
                self.snippet_draft = Some(SnippetDraft::default());
                self.snippet_draft_error = None;
                "New snippet editor opened".to_owned()
            }
            SnippetsCommand::Cancel => {
                self.snippet_draft = None;
                self.snippet_draft_error = None;
                String::new()
            }
            SnippetsCommand::SetLimit(limit) => {
                let mut candidate = self.configuration.clone();
                let message = match limit {
                    SnippetLimit::ContentBytes(bytes) => {
                        candidate.snippets.max_content_bytes = bytes;
                        format!("Snippet content is bounded to {bytes} bytes")
                    }
                    SnippetLimit::ClipboardBytes(bytes) => {
                        candidate.snippets.clipboard_variable_bytes = bytes;
                        format!("The clipboard variable is bounded to {bytes} bytes")
                    }
                    SnippetLimit::InsertTimeoutMillis(millis) => {
                        candidate.snippets.insert_timeout_millis = millis;
                        format!("Insertion times out after {millis} ms")
                    }
                };
                return self.commit_configuration(candidate, config_path, message);
            }
            SnippetsCommand::SetProvider(preference) => {
                let mut candidate = self.configuration.clone();
                candidate.snippets.preferred_provider = preference;
                return self.commit_configuration(
                    candidate,
                    config_path,
                    format!("Insertion provider preference: {}", preference.label()),
                );
            }
        };
        Ok(message)
    }

    /// Starts one snippet insertion; the window hides once modifiers clear.
    pub(crate) fn start_snippet_insert(&mut self, name: &str) -> String {
        if self.runtime.clipboard_paste_in_progress() || self.runtime.snippet_insertion_active() {
            return "Another paste or insertion is still running".to_owned();
        }
        match self.runtime.begin_snippet_insert(name) {
            Ok(()) => String::new(),
            Err(error) => format!("Insert failed: {error}"),
        }
    }

    fn send_snippet_insert(&mut self) -> String {
        match self.runtime.send_snippet_insert() {
            Some(Ok((name, report))) => {
                let mut message = format!(
                    "Inserted \"{name}\" ({} bytes via {})",
                    report.bytes,
                    report.provider.label()
                );
                if report.clipboard_truncated {
                    message.push_str(" · clipboard variable clipped to the bound");
                }
                if report.clipboard_empty {
                    message.push_str(" · the live selection was empty");
                }
                message
            }
            Some(Err(error)) => format!("Insert failed: {error}"),
            None => String::new(),
        }
    }

    fn refresh_snippet_matches(&mut self) {
        self.snippet_matches = self
            .runtime
            .snippet_matches(&self.snippet_query, SNIPPET_SEARCH_LIMIT);
    }
}

fn optional_field(value: String) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}
