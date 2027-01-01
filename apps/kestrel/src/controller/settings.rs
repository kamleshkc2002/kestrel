//! Settings: appearance, the close button, autostart, what's new, shortcuts,
//! and importing or exporting the configuration.

use std::{path::Path, rc::Rc};

use kestrel::command_line::CommandLineAction;
use kestrel::{
    CloseAction, SettingsCommand, SwitcherMode, WindowSwitcherSetting,
    disable as disable_autostart, enable as enable_autostart, export_file, import_file,
};

use super::{ApplicationController, ControllerOperation, ControllerState, persist};

/// Runs one settings command from Settings, the close dialog, Overview, the
/// shortcuts page, or the command bar.
pub(crate) fn dispatch(controller: &Rc<ApplicationController>, command: SettingsCommand) {
    let worker_name = match &command {
        SettingsCommand::SetAppearance(_) => "kestrel-appearance-change",
        SettingsCommand::SetCloseAction(_) => "kestrel-close-action-change",
        SettingsCommand::SetAutostart(_) => "kestrel-autostart-change",
        SettingsCommand::SetWindowSwitcher(_) => "kestrel-window-switcher-setting",
        SettingsCommand::SetWhatsNew(_) => "kestrel-whats-new-change",
        SettingsCommand::MarkWhatsNewRead => "kestrel-whats-new-read",
        SettingsCommand::SetShortcut { .. } => "kestrel-shortcut-setting",
        SettingsCommand::ImportConfiguration(_) => "kestrel-configuration-import",
        SettingsCommand::ExportConfiguration(_) => "kestrel-configuration-export",
    };
    controller.request_operation(ControllerOperation::Settings(command), worker_name);
}

impl ControllerState {
    pub(crate) fn run_settings_operation(
        &mut self,
        command: SettingsCommand,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        match command {
            SettingsCommand::SetAppearance(appearance) => {
                let old = self.configuration.clone();
                self.configuration.ui.appearance = appearance;
                if let Err(error) = persist(config_path, &self.configuration) {
                    self.configuration = old;
                    return Err(format!("Appearance change was not saved: {error}"));
                }

                Ok("Appearance updated".to_owned())
            }
            SettingsCommand::SetCloseAction(close_action) => {
                self.commit_close_action(close_action, config_path)
            }
            SettingsCommand::SetAutostart(enabled) => {
                self.set_autostart(enabled, config_path)?;
                Ok(format!(
                    "Autostart {}",
                    if enabled { "enabled" } else { "disabled" }
                ))
            }
            SettingsCommand::SetWindowSwitcher(setting) => {
                let mut candidate = self.configuration.clone();
                let message = match setting {
                    WindowSwitcherSetting::Mode(mode) => {
                        candidate.window_switcher.mode = mode;
                        match mode {
                            SwitcherMode::Applications => {
                                "Window switcher now opens one entry per application".to_owned()
                            }
                            SwitcherMode::AllWindows => {
                                "Window switcher now opens every window".to_owned()
                            }
                        }
                    }
                    WindowSwitcherSetting::IncludeMinimized(include) => {
                        candidate.window_switcher.include_minimized = include;
                        if include {
                            "Minimized windows are included in the window switcher".to_owned()
                        } else {
                            "Minimized windows are left out of the window switcher".to_owned()
                        }
                    }
                    WindowSwitcherSetting::IncludeFullscreen(include) => {
                        candidate.window_switcher.include_fullscreen = include;
                        if include {
                            "Fullscreen windows are included in the window switcher".to_owned()
                        } else {
                            "Fullscreen windows are left out of the window switcher".to_owned()
                        }
                    }
                    WindowSwitcherSetting::ReduceMotion(reduce) => {
                        candidate.window_switcher.reduce_motion = reduce;
                        if reduce {
                            "The window switcher now reduces motion".to_owned()
                        } else {
                            "The window switcher now animates highlights and scrolling".to_owned()
                        }
                    }
                };
                self.commit_configuration(candidate, config_path, message)
            }
            SettingsCommand::SetWhatsNew(enabled) => {
                let old = self.configuration.clone();
                self.configuration.startup.whats_new = enabled;
                if let Err(error) = persist(config_path, &self.configuration) {
                    self.configuration = old;
                    return Err(format!("The what's new setting was not saved: {error}"));
                }
                Ok(if enabled {
                    "Overview offers what's new after an update".to_owned()
                } else {
                    "Overview no longer offers what's new after an update".to_owned()
                })
            }
            SettingsCommand::MarkWhatsNewRead => {
                self.runtime.mark_whats_new_read();
                Ok(String::new())
            }
            SettingsCommand::SetShortcut { command, trigger } => {
                let describe = |command: &str| {
                    CommandLineAction::parse(command)
                        .map_or_else(|_| command.to_owned(), |action| action.description())
                };
                let mut candidate = self.configuration.clone();
                if let Err(error) = candidate.shortcuts.set_binding(&command, trigger.as_ref()) {
                    return Err(match error {
                        kestrel_core::ShortcutEditError::InUse { command: holder } => format!(
                            "{} is already set for “{}”",
                            trigger
                                .as_ref()
                                .map(kestrel::shortcut_label)
                                .unwrap_or_default(),
                            describe(&holder)
                        ),
                        kestrel_core::ShortcutEditError::Reserved { desktop_shortcut } => format!(
                            "{desktop_shortcut} belongs to the desktop's own switcher, which keeps \
                             Alt+Tab and Super+Tab; choose a free combination instead, such as \
                             Ctrl+Alt+Tab or Super+W"
                        ),
                        kestrel_core::ShortcutEditError::Full => format!(
                            "At most {} shortcuts can be kept; remove one first",
                            kestrel_core::MAX_SHORTCUT_BINDINGS
                        ),
                    });
                }
                let message = match &trigger {
                    Some(trigger) => format!(
                        "{} now runs “{}”",
                        kestrel::shortcut_label(trigger),
                        describe(&command)
                    ),
                    None => format!("Removed the shortcut for “{}”", describe(&command)),
                };
                self.commit_configuration(candidate, config_path, message)
            }
            SettingsCommand::ImportConfiguration(path) => {
                let imported = import_file(&path)
                    .map_err(|error| format!("Could not import {}: {error}", path.display()))?;
                let old_configuration = self.configuration.clone();
                let old_warnings = std::mem::replace(&mut self.warnings, imported.warnings);
                let candidate = imported.configuration;
                if let Err(error) = self.runtime.apply_configuration(&candidate) {
                    self.warnings = old_warnings;
                    self.restore_configuration(old_configuration.clone());
                    return Err(format!(
                        "Imported configuration could not be applied: {error:?}"
                    ));
                }
                let old_autostart = old_configuration.startup.autostart;
                let new_autostart = candidate.startup.autostart;
                if old_autostart != new_autostart {
                    if let Err(error) = set_autostart_side_effect(new_autostart) {
                        self.warnings = old_warnings;
                        self.restore_configuration(old_configuration.clone());
                        return Err(format!("Imported autostart preference failed: {error}"));
                    }
                }
                if let Err(error) = persist(config_path, &candidate) {
                    if old_autostart != new_autostart {
                        let _ = set_autostart_side_effect(old_autostart);
                    }
                    self.warnings = old_warnings;
                    self.restore_configuration(old_configuration);
                    return Err(format!("Imported configuration was not saved: {error}"));
                }
                self.configuration = candidate;
                self.preset_snapshot = None;
                Ok(format!("Imported configuration from {}", path.display()))
            }
            SettingsCommand::ExportConfiguration(path) => {
                export_file(&path, &self.configuration)
                    .map_err(|error| format!("Could not export {}: {error}", path.display()))?;
                Ok(format!("Exported configuration to {}", path.display()))
            }
        }
    }

    fn commit_close_action(
        &mut self,
        close_action: CloseAction,
        config_path: Option<&Path>,
    ) -> Result<String, String> {
        let old = self.configuration.clone();
        self.configuration.ui.close_action = close_action;
        if let Err(error) = persist(config_path, &self.configuration) {
            self.configuration = old;
            return Err(format!("The close button setting was not saved: {error}"));
        }
        Ok(match close_action {
            CloseAction::Ask => "The close button asks whether to keep running".to_owned(),
            CloseAction::Minimize => "The close button minimizes the window".to_owned(),
            CloseAction::Quit => "The close button quits the app".to_owned(),
        })
    }

    fn set_autostart(&mut self, enabled: bool, config_path: Option<&Path>) -> Result<(), String> {
        if let Some(reason) = kestrel::autostart_unavailable_reason() {
            return Err(reason);
        }
        let old = self.configuration.clone();
        if old.startup.autostart != enabled {
            set_autostart_side_effect(enabled)
                .map_err(|error| format!("Could not change autostart: {error}"))?;
        }
        self.configuration.startup.autostart = enabled;
        if let Err(error) = persist(config_path, &self.configuration) {
            if old.startup.autostart != enabled {
                let _ = set_autostart_side_effect(old.startup.autostart);
            }
            self.configuration = old;
            return Err(format!("Autostart change was not saved: {error}"));
        }

        Ok(())
    }
}

fn set_autostart_side_effect(enabled: bool) -> Result<(), String> {
    if enabled {
        enable_autostart().map_err(|error| error.to_string())
    } else {
        disable_autostart().map_err(|error| error.to_string())
    }
}
