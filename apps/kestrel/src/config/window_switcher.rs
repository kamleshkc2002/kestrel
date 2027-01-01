//! Window switcher listing mode and filtering preferences.

use super::{LoadedConfiguration, fields::Section};

const MODE_MESSAGE: &str =
    "Mode must be \"applications\" or \"all_windows\"; applications was retained.";

pub(super) fn parse_window_switcher(loaded: &mut LoadedConfiguration, value: Option<&toml::Value>) {
    let Some(mut section) = Section::open(loaded, "window_switcher", value) else {
        return;
    };
    let settings = &mut loaded.configuration.window_switcher;
    section.read("mode", MODE_MESSAGE, &mut settings.mode);
    section.read(
        "include_minimized",
        super::fields::BOOL_MESSAGE,
        &mut settings.include_minimized,
    );
    section.read(
        "include_fullscreen",
        super::fields::BOOL_MESSAGE,
        &mut settings.include_fullscreen,
    );
    section.read(
        "reduce_motion",
        super::fields::BOOL_MESSAGE,
        &mut settings.reduce_motion,
    );
    section.finish(loaded);
}

#[cfg(test)]
mod tests {
    use kestrel_core::{SwitcherMode, WindowSwitcherSettings};

    use crate::config::{export_string, parse};

    #[test]
    fn window_switcher_settings_round_trip_and_keep_defaults_on_invalid_values() {
        let loaded = parse(
            r#"
schema_version = 5
[window_switcher]
mode = "all_windows"
include_minimized = false
include_fullscreen = false
reduce_motion = true
"#,
        )
        .expect("document itself is valid TOML");
        assert_eq!(
            loaded.configuration.window_switcher,
            WindowSwitcherSettings {
                mode: SwitcherMode::AllWindows,
                include_minimized: false,
                include_fullscreen: false,
                reduce_motion: true,
            }
        );
        assert!(loaded.warnings.is_empty());
        let exported = export_string(&loaded.configuration).expect("configuration exports");
        let reloaded = parse(&exported).expect("exported configuration parses");
        assert_eq!(
            reloaded.configuration.window_switcher,
            WindowSwitcherSettings {
                mode: SwitcherMode::AllWindows,
                include_minimized: false,
                include_fullscreen: false,
                reduce_motion: true,
            }
        );
        assert!(reloaded.warnings.is_empty());

        let directory = tempfile::TempDir::new().expect("temp dir");
        let path = directory.path().join("kestrel/config.toml");
        crate::config::save(&path, &loaded.configuration).expect("configuration saves");
        let loaded_from_disk = crate::config::load(&path).expect("configuration loads");
        assert_eq!(
            loaded_from_disk.configuration.window_switcher,
            WindowSwitcherSettings {
                mode: SwitcherMode::AllWindows,
                include_minimized: false,
                include_fullscreen: false,
                reduce_motion: true,
            }
        );
        assert!(loaded_from_disk.warnings.is_empty());

        let loaded = parse(
            r#"
schema_version = 5
[window_switcher]
mode = "grid"
include_minimized = "yes"
include_fullscreen = "no"
reduce_motion = "sometimes"
"#,
        )
        .expect("document itself is valid TOML");
        assert_eq!(
            loaded.configuration.window_switcher,
            WindowSwitcherSettings::default()
        );
        let mut warned = loaded
            .warnings
            .iter()
            .map(|warning| warning.feature_id.as_str())
            .collect::<Vec<_>>();
        warned.sort_unstable();
        assert_eq!(
            warned,
            [
                "window_switcher.include_fullscreen",
                "window_switcher.include_minimized",
                "window_switcher.mode",
                "window_switcher.reduce_motion",
            ]
        );
    }

    #[test]
    fn window_switcher_section_defaults_when_absent() {
        let loaded = parse("schema_version = 5\n").expect("valid configuration");
        assert_eq!(
            loaded.configuration.window_switcher,
            WindowSwitcherSettings::default()
        );
        assert!(loaded.warnings.is_empty());
    }
}
