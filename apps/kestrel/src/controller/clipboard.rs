//! Clipboard history: history changes, paste, search and preview, image text
//! and export, saved pins, and the clipboard settings. Paste and
//! `SetPastePlainText` share the `kestrel-clipboard-paste` worker name.

use std::{path::Path, rc::Rc};

use kestrel::{ClipboardCommand, ClipboardServiceCommand};

use super::{
    ApplicationController, CLIPBOARD_PREVIEW_BYTES, CLIPBOARD_SEARCH_LIMIT, ControllerOperation,
    ControllerState, TargetedPanel,
};

enum Route {
    /// `request_clipboard_operation`: a search parks while another
    /// operation runs; everything else renders the Clipboard panel.
    Clipboard,
    /// `request_targeted_operation` on the Clipboard panel.
    Targeted,
    /// `request_operation`: a full refresh.
    Full,
}

/// Runs one clipboard command from the window, the command bar, Settings, or
/// the command line.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: ClipboardCommand) {
    let (route, worker) = match &command {
        ClipboardCommand::Paste {
            item_id,
            plain_text,
        } => {
            controller.start_clipboard_paste(*item_id, *plain_text);
            return;
        }
        ClipboardCommand::History(_) => (Route::Clipboard, "kestrel-clipboard"),
        ClipboardCommand::Search(_) => (Route::Clipboard, "kestrel-clipboard-search"),
        ClipboardCommand::Preview(_) => (Route::Clipboard, "kestrel-clipboard-preview"),
        ClipboardCommand::CopyImageText(_) => (Route::Targeted, "kestrel-clipboard-image-text"),
        ClipboardCommand::SetPasteKeys(_) => (Route::Full, "kestrel-clipboard-paste-keys"),
        ClipboardCommand::SetPasteKeyOverride { .. } => {
            (Route::Full, "kestrel-clipboard-paste-override")
        }
        ClipboardCommand::RemovePasteKeyOverride(_) => {
            (Route::Full, "kestrel-clipboard-paste-override-remove")
        }
        ClipboardCommand::SetLayout(_) => (Route::Full, "kestrel-clipboard-layout"),
        ClipboardCommand::SetLimit(_) => (Route::Full, "kestrel-clipboard-limit"),
        ClipboardCommand::SetKeepPinned { .. }
        | ClipboardCommand::WipeSavedPins
        | ClipboardCommand::ResetSavedPins => (Route::Full, "kestrel-clipboard-saved-pins"),
        ClipboardCommand::SetFilterSensitive(_) => (Route::Full, "kestrel-clipboard-filter"),
        ClipboardCommand::SetPastePlainText(_) => (Route::Full, "kestrel-clipboard-paste"),
        ClipboardCommand::ExportImage { .. } => (Route::Full, "kestrel-clipboard-export"),
    };
    let operation = ControllerOperation::Clipboard(command);
    match route {
        Route::Clipboard => controller.request_clipboard_operation(operation, worker),
        Route::Targeted => {
            controller.request_targeted_operation(operation, worker, TargetedPanel::Clipboard);
        }
        Route::Full => controller.request_operation(operation, worker),
    }
}

impl ApplicationController {
    pub(crate) fn request_clipboard_operation(
        &self,
        operation: ControllerOperation,
        worker_name: &'static str,
    ) {
        // A search is refreshed state, not an action: the newest one waits for
        // the running operation instead of being refused.
        if let ControllerOperation::Clipboard(ClipboardCommand::Search(query)) = &operation {
            if self.refreshing.get() {
                *self.pending_clipboard_query.borrow_mut() = Some(query.clone());
                return;
            }
        }
        self.request_targeted_operation(operation, worker_name, TargetedPanel::Clipboard);
    }

    /// Starts a paste; the window hides once the modifiers clear.
    fn start_clipboard_paste(self: &Rc<Self>, item_id: u64, plain_text: bool) {
        let unavailable = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .runtime
            .clipboard_paste_unavailable();
        if let Some(reason) = unavailable {
            self.show_message(&format!("Paste is unavailable: {reason}"));
            return;
        }
        if self.refreshing.get() {
            self.show_message("Another operation is still running");
            return;
        }
        self.paste_pending.set(true);
        self.request_clipboard_operation(
            ControllerOperation::Clipboard(ClipboardCommand::Paste {
                item_id,
                plain_text,
            }),
            "kestrel-clipboard-paste",
        );
    }
}

impl ControllerState {
    pub(crate) fn run_clipboard_operation(
        &mut self,
        command: ClipboardCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let message = match command {
            ClipboardCommand::History(command) => {
                let summary = clipboard_command_summary(&command);
                match self.runtime.execute_clipboard_command(command) {
                    Some(Ok(snapshot)) => {
                        self.refresh_clipboard_matches();
                        format!("{summary} · {} entries retained", snapshot.items.len())
                    }
                    Some(Err(error)) => format!("{summary} failed: {error}"),
                    None => "Clipboard history is not running; enable clipboard.history first"
                        .to_owned(),
                }
            }
            ClipboardCommand::Paste {
                item_id,
                plain_text,
            } => {
                match self
                    .runtime
                    .execute_clipboard_command(ClipboardServiceCommand::PasteItem {
                        item_id,
                        plain_text,
                    }) {
                    Some(Ok(_)) => String::new(),
                    Some(Err(error)) => {
                        log::debug!(
                            target: "clipboard.history",
                            "paste did not start: {error:?}"
                        );
                        return Err(format!("Paste failed: {error}"));
                    }
                    None => {
                        return Err(
                            "Clipboard history is not running; enable clipboard.history first"
                                .to_owned(),
                        );
                    }
                }
            }
            ClipboardCommand::SetPasteKeys(keys) => {
                let mut candidate = self.configuration.clone();
                candidate.clipboard.paste_keys = keys;
                return self.commit_configuration(
                    candidate,
                    config_path,
                    format!("Paste method: {}", keys.label()),
                );
            }
            ClipboardCommand::SetPasteKeyOverride { app_id, keys } => {
                let app_id = app_id.trim();
                if app_id.is_empty() {
                    return Err("An application ID is required".to_owned());
                }
                if app_id.chars().count() > kestrel_core::MAX_CLIPBOARD_PASTE_APP_ID_CHARS {
                    return Err(format!(
                        "Application IDs are limited to {} characters",
                        kestrel_core::MAX_CLIPBOARD_PASTE_APP_ID_CHARS
                    ));
                }
                if keys == kestrel_core::ClipboardPasteKeys::TypeText {
                    return Err("Typing the text can only be the default paste shortcut".to_owned());
                }
                let mut candidate = self.configuration.clone();
                let overrides = &mut candidate.clipboard.paste_key_overrides;
                match overrides
                    .iter_mut()
                    .find(|rule| rule.app_id.eq_ignore_ascii_case(app_id))
                {
                    Some(rule) => {
                        rule.app_id = app_id.to_owned();
                        rule.keys = keys;
                    }
                    None => {
                        if overrides.len() >= kestrel_core::MAX_CLIPBOARD_PASTE_KEY_OVERRIDES {
                            return Err(format!(
                                "At most {} applications can have their own paste shortcut",
                                kestrel_core::MAX_CLIPBOARD_PASTE_KEY_OVERRIDES
                            ));
                        }
                        overrides.push(kestrel_core::PasteKeyOverride {
                            app_id: app_id.to_owned(),
                            keys,
                        });
                    }
                }
                return self.commit_configuration(
                    candidate,
                    config_path,
                    format!("Paste shortcut for {app_id}: {}", keys.label()),
                );
            }
            ClipboardCommand::RemovePasteKeyOverride(app_id) => {
                let app_id = app_id.trim();
                let mut candidate = self.configuration.clone();
                let before = candidate.clipboard.paste_key_overrides.len();
                candidate
                    .clipboard
                    .paste_key_overrides
                    .retain(|rule| !rule.app_id.eq_ignore_ascii_case(app_id));
                if before == candidate.clipboard.paste_key_overrides.len() {
                    return Ok(format!("No paste shortcut is set for {app_id}"));
                }
                return self.commit_configuration(
                    candidate,
                    config_path,
                    format!("Paste shortcut for {app_id} removed"),
                );
            }
            ClipboardCommand::Search(query) => {
                self.clipboard_query = query.clone();
                self.clipboard_preview = None;
                match self
                    .runtime
                    .clipboard_search(&query, CLIPBOARD_SEARCH_LIMIT)
                {
                    Some(Ok(matches)) => {
                        let shown = matches.len();
                        self.clipboard_matches = matches;
                        if query.trim().is_empty() {
                            // The initial listing shows its count in the window.
                            String::new()
                        } else {
                            format!("{shown} entries match \"{query}\"")
                        }
                    }
                    Some(Err(error)) => {
                        self.clipboard_matches.clear();
                        format!("Clipboard search failed: {error}")
                    }
                    None => {
                        self.clipboard_matches.clear();
                        "Clipboard history is not running".to_owned()
                    }
                }
            }
            ClipboardCommand::CopyImageText(item_id) => {
                match self.runtime.copy_clipboard_image_text(item_id) {
                    Ok(characters) => {
                        format!("Copied {characters} characters of text from the image")
                    }
                    Err(message) => message,
                }
            }
            ClipboardCommand::SetLayout(layout) => {
                let mut candidate = self.configuration.clone();
                candidate.clipboard.history_layout = layout;
                return self.commit_configuration(
                    candidate,
                    config_path,
                    format!(
                        "Clipboard history shown as {}",
                        layout.label().to_lowercase()
                    ),
                );
            }
            ClipboardCommand::Preview(item_id) => {
                self.clipboard_preview = None;
                match self
                    .runtime
                    .clipboard_preview(item_id, CLIPBOARD_PREVIEW_BYTES)
                {
                    Some(Ok(preview)) => {
                        let truncated = if preview.truncated {
                            " (truncated)"
                        } else {
                            ""
                        };
                        self.clipboard_preview = Some(preview);
                        format!("Entry preview loaded{truncated}")
                    }
                    Some(Err(error)) => format!("Entry preview failed: {error}"),
                    None => "Clipboard history is not running".to_owned(),
                }
            }
            ClipboardCommand::SetLimit(limit) => {
                let mut candidate = self.configuration.clone();
                let message = match limit {
                    kestrel::ClipboardLimit::Items(items) => {
                        candidate.clipboard.max_items = items;
                        format!("Clipboard retains at most {items} entries")
                    }
                    kestrel::ClipboardLimit::ItemBytes(bytes) => {
                        candidate.clipboard.max_item_bytes = bytes;
                        format!("Clipboard text entries are bounded to {bytes} bytes")
                    }
                    kestrel::ClipboardLimit::ImageBytes(bytes) => {
                        candidate.clipboard.max_image_bytes = bytes;
                        format!("Clipboard image entries are bounded to {bytes} bytes")
                    }
                    kestrel::ClipboardLimit::FileEntries(entries) => {
                        candidate.clipboard.max_file_entries = entries;
                        format!("Clipboard file entries are bounded to {entries} paths")
                    }
                    kestrel::ClipboardLimit::MaxAgeHours(hours) => {
                        candidate.clipboard.max_age_hours = hours;
                        format!("Clipboard entries expire after {hours} hours")
                    }
                    kestrel::ClipboardLimit::ClearSeconds(seconds) => {
                        candidate.clipboard.clear_seconds = seconds;
                        if seconds == 0 {
                            "Automatic selection clearing is disabled".to_owned()
                        } else {
                            format!("The live selection is cleared after {seconds} seconds")
                        }
                    }
                    kestrel::ClipboardLimit::PinnedMaxAgeDays(days) => {
                        candidate.clipboard.pinned_max_age_days = days;
                        format!("Saved pins are kept for up to {days} days")
                    }
                };
                return self.commit_configuration(candidate, config_path, message);
            }
            ClipboardCommand::SetKeepPinned {
                keep_pinned,
                delete_saved,
            } => {
                let mut message = if keep_pinned {
                    "Pinned entries are kept across restarts".to_owned()
                } else {
                    "Pinned entries stay in memory only".to_owned()
                };
                if !keep_pinned && delete_saved {
                    let report = self.runtime.wipe_saved_pins(true)?;
                    let pins = saved_pin_count(report.saved_count);
                    message = format!(
                        "Pinned entries stay in memory only; {pins}, about {}, were deleted",
                        kestrel_core::format_bytes(report.saved_bytes as f64)
                    );
                    if let Some(error) = report.key_error {
                        message.push_str(&format!(
                            ". The saved file was removed, but the keyring key could not be \
                             deleted: {error}"
                        ));
                    }
                }
                let mut candidate = self.configuration.clone();
                candidate.clipboard.keep_pinned = keep_pinned;
                return self.commit_configuration(candidate, config_path, message);
            }
            ClipboardCommand::WipeSavedPins => {
                let report = self.runtime.wipe_saved_pins(false)?;
                let pins = saved_pin_count(report.saved_count);
                let mut message = format!(
                    "Deleted {pins}, about {}",
                    kestrel_core::format_bytes(report.saved_bytes as f64)
                );
                if let Some(error) = report.key_error {
                    message.push_str(&format!(
                        ". The saved file was removed, but the keyring key could not be deleted: \
                         {error}"
                    ));
                }
                message
            }
            ClipboardCommand::ResetSavedPins => {
                let report = self.runtime.wipe_saved_pins(true)?;
                if let Some(error) = report.key_error {
                    format!(
                        "The saved file was removed, but the keyring key could not be deleted: \
                         {error}"
                    )
                } else {
                    "Saved pins were reset; pinning starts fresh".to_owned()
                }
            }
            ClipboardCommand::SetFilterSensitive(filter) => {
                let mut candidate = self.configuration.clone();
                candidate.clipboard.filter_sensitive = filter;
                return self.commit_configuration(
                    candidate,
                    config_path,
                    format!(
                        "Sensitive-pattern filtering {}",
                        if filter { "enabled" } else { "disabled" }
                    ),
                );
            }
            ClipboardCommand::SetPastePlainText(plain) => {
                let mut candidate = self.configuration.clone();
                candidate.clipboard.paste_plain_text = plain;
                return self.commit_configuration(
                    candidate,
                    config_path,
                    format!(
                        "Quick paste copies {}",
                        if plain {
                            "plain text"
                        } else {
                            "the original form"
                        }
                    ),
                );
            }
            ClipboardCommand::ExportImage {
                entry_id,
                dest,
                replace,
            } => {
                let max_bytes = u64::from(self.configuration.clipboard.max_image_bytes);
                self.runtime
                    .export_clipboard_image(entry_id, &dest, replace, max_bytes)?
            }
        };
        Ok(message)
    }

    fn refresh_clipboard_matches(&mut self) {
        self.clipboard_preview = None;
        match self
            .runtime
            .clipboard_search(&self.clipboard_query, CLIPBOARD_SEARCH_LIMIT)
        {
            Some(Ok(matches)) => self.clipboard_matches = matches,
            Some(Err(_)) | None => self.clipboard_matches.clear(),
        }
    }
}

fn saved_pin_count(count: usize) -> String {
    if count == 1 {
        "1 saved pin".to_owned()
    } else {
        format!("{count} saved pins")
    }
}

fn clipboard_command_summary(command: &ClipboardServiceCommand) -> &'static str {
    match command {
        ClipboardServiceCommand::Refresh => "Clipboard refresh",
        ClipboardServiceCommand::CopyItem { .. } => "Clipboard copy",
        ClipboardServiceCommand::PasteItem { .. } => "Clipboard paste",
        ClipboardServiceCommand::DeleteItems { .. } => "Clipboard delete",
        ClipboardServiceCommand::SetPinned { .. } => "Clipboard pin",
        ClipboardServiceCommand::ReplaceText { .. } => "Clipboard edit",
        ClipboardServiceCommand::ClearSelection => "Clipboard selection clear",
        ClipboardServiceCommand::Wipe => "Clipboard wipe",
        ClipboardServiceCommand::ClearEntries {
            keep_pinned: true, ..
        } => "Clipboard clear unpinned",
        ClipboardServiceCommand::ClearEntries { .. } => "Clipboard wipe",
        ClipboardServiceCommand::CopyUnstoredText(_) => "Image text copy",
    }
}
