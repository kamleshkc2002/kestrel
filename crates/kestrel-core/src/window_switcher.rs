//! Window switcher listing and filtering preferences.

use serde::{Deserialize, Serialize};

/// Which entries the window switcher lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SwitcherMode {
    /// One entry per application, using its most recently used window.
    #[default]
    Applications,
    /// One entry per open window across applications.
    AllWindows,
}

/// Portable settings for the window switcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSwitcherSettings {
    #[serde(default)]
    pub mode: SwitcherMode,
    /// Minimized windows stay listed unless this is off.
    #[serde(default = "default_true")]
    pub include_minimized: bool,
    /// Fullscreen windows stay listed unless this is off.
    #[serde(default = "default_true")]
    pub include_fullscreen: bool,
    /// Skip highlight, scroll, and panel-resize animations in the switcher.
    #[serde(default)]
    pub reduce_motion: bool,
}

impl Default for WindowSwitcherSettings {
    fn default() -> Self {
        Self {
            mode: SwitcherMode::Applications,
            include_minimized: true,
            include_fullscreen: true,
            reduce_motion: false,
        }
    }
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::{SwitcherMode, WindowSwitcherSettings};

    #[test]
    fn defaults_list_applications_including_minimized_and_fullscreen_windows() {
        let settings = WindowSwitcherSettings::default();
        assert_eq!(settings.mode, SwitcherMode::Applications);
        assert!(settings.include_minimized);
        assert!(settings.include_fullscreen);
        assert!(!settings.reduce_motion);
    }
}
