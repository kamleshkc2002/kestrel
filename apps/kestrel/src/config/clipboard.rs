//! Clipboard retention and paste preferences.

use kestrel_core::{
    ClipboardPasteKeys, MAX_CLIPBOARD_AGE_HOURS, MAX_CLIPBOARD_CLEAR_SECONDS,
    MAX_CLIPBOARD_FILE_ENTRIES, MAX_CLIPBOARD_IMAGE_BYTES, MAX_CLIPBOARD_MAX_ITEMS,
    MAX_CLIPBOARD_PASTE_APP_ID_CHARS, MAX_CLIPBOARD_PASTE_KEY_OVERRIDES,
    MAX_CLIPBOARD_PINNED_MAX_AGE_DAYS, MAX_CLIPBOARD_TOTAL_BYTES, MIN_CLIPBOARD_ITEM_BYTES,
    MIN_CLIPBOARD_PINNED_MAX_AGE_DAYS, PasteKeyOverride,
};

use super::{LoadedConfiguration, fields::Section};

const IGNORED_MESSAGE: &str = "The value is invalid and was ignored";
const HISTORY_LAYOUT_MESSAGE: &str =
    "History layout must be \"list\" or \"cards\"; the list was retained.";
const PASTE_KEYS_MESSAGE: &str = "Paste method must be \"ctrl_v\", \"ctrl_shift_v\", \
                                  \"shift_insert\", or \"type_text\"; Ctrl+V was retained.";
const BOUND_PREFIX: &str = "The value must be";

pub(super) fn parse_clipboard(loaded: &mut LoadedConfiguration, value: Option<&toml::Value>) {
    let Some(mut section) = Section::open(loaded, "clipboard", value) else {
        return;
    };
    let limits = &mut loaded.configuration.clipboard;
    for (key, range, target) in [
        (
            "max_items",
            1..=MAX_CLIPBOARD_MAX_ITEMS,
            &mut limits.max_items,
        ),
        (
            "max_item_bytes",
            MIN_CLIPBOARD_ITEM_BYTES..=MAX_CLIPBOARD_TOTAL_BYTES,
            &mut limits.max_item_bytes,
        ),
        (
            "max_image_bytes",
            MIN_CLIPBOARD_ITEM_BYTES..=MAX_CLIPBOARD_IMAGE_BYTES,
            &mut limits.max_image_bytes,
        ),
        (
            "max_file_entries",
            1..=MAX_CLIPBOARD_FILE_ENTRIES,
            &mut limits.max_file_entries,
        ),
        (
            "max_total_bytes",
            MIN_CLIPBOARD_ITEM_BYTES..=MAX_CLIPBOARD_TOTAL_BYTES,
            &mut limits.max_total_bytes,
        ),
        (
            "max_age_hours",
            1..=MAX_CLIPBOARD_AGE_HOURS,
            &mut limits.max_age_hours,
        ),
    ] {
        section.in_range(key, range, (BOUND_PREFIX, ""), target);
    }
    section.in_range(
        "clear_seconds",
        0..=MAX_CLIPBOARD_CLEAR_SECONDS,
        ("The automatic clear interval must be", " seconds"),
        &mut limits.clear_seconds,
    );
    section.in_range(
        "pinned_max_age_days",
        MIN_CLIPBOARD_PINNED_MAX_AGE_DAYS..=MAX_CLIPBOARD_PINNED_MAX_AGE_DAYS,
        ("The saved-pin age must be", " days"),
        &mut limits.pinned_max_age_days,
    );
    section.read_detailed("keep_pinned", IGNORED_MESSAGE, &mut limits.keep_pinned);
    section.read_detailed(
        "filter_sensitive",
        IGNORED_MESSAGE,
        &mut limits.filter_sensitive,
    );
    section.read_detailed(
        "paste_plain_text",
        IGNORED_MESSAGE,
        &mut limits.paste_plain_text,
    );
    section.read(
        "history_layout",
        HISTORY_LAYOUT_MESSAGE,
        &mut limits.history_layout,
    );
    section.read("paste_keys", PASTE_KEYS_MESSAGE, &mut limits.paste_keys);
    limits.paste_key_overrides = paste_key_overrides(&mut section);

    // Total-byte bounds cap per-item limits when inconsistent.
    let total = limits.max_total_bytes;
    let mut repaired = false;
    if limits.max_item_bytes > total {
        limits.max_item_bytes = total;
        repaired = true;
    }
    if limits.max_image_bytes > total {
        limits.max_image_bytes = total;
        repaired = true;
    }
    if repaired {
        section.warn(
            "max_total_bytes",
            format!(
                "The total byte bound ({total} bytes) is smaller than a single entry bound; the \
                 per-entry bounds were lowered to it."
            ),
        );
    }
    section.finish(loaded);
}

/// Reads `[[clipboard.paste_key_overrides]]`; one bad entry never drops the rest.
fn paste_key_overrides(section: &mut Section<'_>) -> Vec<PasteKeyOverride> {
    let Some(value) = section.get("paste_key_overrides") else {
        return Vec::new();
    };
    let Some(values) = value.as_array() else {
        section.warn(
            "paste_key_overrides",
            "Must be an array of paste-key tables; no per-application shortcuts were read.",
        );
        return Vec::new();
    };
    let mut overrides: Vec<PasteKeyOverride> = Vec::new();
    for (index, value) in values.iter().enumerate() {
        let Some(table) = value.as_table() else {
            section.warn(
                "paste_key_overrides",
                format!("Paste shortcut {index} must be a table; it was ignored."),
            );
            continue;
        };
        if overrides.len() == MAX_CLIPBOARD_PASTE_KEY_OVERRIDES {
            section.warn(
                "paste_key_overrides",
                format!(
                    "Only {MAX_CLIPBOARD_PASTE_KEY_OVERRIDES} per-application paste shortcuts \
                     are kept; the remaining entries were ignored."
                ),
            );
            break;
        }
        let Some(app_id) = table.get("app_id").and_then(toml::Value::as_str) else {
            section.warn(
                "paste_key_overrides",
                format!("Paste shortcut {index} needs an app_id; it was ignored."),
            );
            continue;
        };
        let app_id = app_id.trim();
        if app_id.is_empty() {
            section.warn(
                "paste_key_overrides",
                format!("Paste shortcut {index} has an empty app_id; it was ignored."),
            );
            continue;
        }
        if app_id.chars().count() > MAX_CLIPBOARD_PASTE_APP_ID_CHARS {
            section.warn(
                "paste_key_overrides",
                format!(
                    "Paste shortcut {index} has an app_id longer than \
                     {MAX_CLIPBOARD_PASTE_APP_ID_CHARS} characters; it was ignored."
                ),
            );
            continue;
        }
        if overrides
            .iter()
            .any(|existing| existing.app_id.eq_ignore_ascii_case(app_id))
        {
            section.warn(
                "paste_key_overrides",
                format!("Paste shortcut {index} repeats an earlier application; it was ignored."),
            );
            continue;
        }
        let Some(keys) = table
            .get("keys")
            .and_then(toml::Value::as_str)
            .and_then(|name| {
                ClipboardPasteKeys::ALL
                    .into_iter()
                    .find(|keys| keys.configuration_name() == name)
            })
        else {
            section.warn(
                "paste_key_overrides",
                format!(
                    "Paste shortcut {index} needs keys of \"ctrl_v\", \"ctrl_shift_v\", or \
                     \"shift_insert\"; it was ignored."
                ),
            );
            continue;
        };
        if keys == ClipboardPasteKeys::TypeText {
            section.warn(
                "paste_key_overrides",
                format!(
                    "Paste shortcut {index} cannot type the text; typing is a global method. \
                     It was ignored."
                ),
            );
            continue;
        }
        overrides.push(PasteKeyOverride {
            app_id: app_id.to_owned(),
            keys,
        });
    }
    overrides
}

#[cfg(test)]
mod tests {
    use kestrel_core::ApplicationConfiguration;

    use crate::config::{export_string, parse};

    #[test]
    fn clipboard_history_layout_parses_and_a_bad_value_keeps_the_list() {
        let loaded = parse("schema_version = 3\n[clipboard]\nhistory_layout = \"cards\"\n")
            .expect("document itself is valid TOML");
        assert_eq!(
            loaded.configuration.clipboard.history_layout,
            kestrel_core::ClipboardLayout::Cards
        );
        assert!(loaded.warnings.is_empty());

        let loaded =
            parse("schema_version = 3\n[clipboard]\nhistory_layout = \"grid\"\nmax_items = 50\n")
                .expect("document itself is valid TOML");
        let clipboard = &loaded.configuration.clipboard;
        assert_eq!(
            clipboard.history_layout,
            kestrel_core::ClipboardLayout::List
        );
        assert_eq!(clipboard.max_items, 50, "other keys still apply");
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.feature_id == "clipboard.history_layout")
        );
    }

    #[test]
    fn clipboard_paste_keys_parse_through_the_documented_table() {
        for (value, expected) in [
            ("ctrl_v", kestrel_core::ClipboardPasteKeys::CtrlV),
            ("ctrl_shift_v", kestrel_core::ClipboardPasteKeys::CtrlShiftV),
            (
                "shift_insert",
                kestrel_core::ClipboardPasteKeys::ShiftInsert,
            ),
            ("type_text", kestrel_core::ClipboardPasteKeys::TypeText),
        ] {
            let loaded = parse(&format!(
                "schema_version = 3\n[clipboard]\npaste_keys = \"{value}\"\n"
            ))
            .expect("document itself is valid TOML");
            assert_eq!(
                loaded.configuration.clipboard.paste_keys, expected,
                "{value}"
            );
            assert!(loaded.warnings.is_empty(), "{value}");
        }

        let loaded =
            parse("schema_version = 3\n[clipboard]\npaste_keys = \"ctrl_c\"\nmax_items = 9\n")
                .expect("document itself is valid TOML");
        assert_eq!(
            loaded.configuration.clipboard.paste_keys,
            kestrel_core::ClipboardPasteKeys::CtrlV,
            "an unknown combination keeps the default"
        );
        assert_eq!(
            loaded.configuration.clipboard.max_items, 9,
            "other keys still apply"
        );
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.feature_id == "clipboard.paste_keys")
        );
    }

    #[test]
    fn clipboard_table_parses_every_retention_bound() {
        let loaded = parse(
            r#"
schema_version = 3
[clipboard]
max_items = 250
max_item_bytes = 524288
max_image_bytes = 2097152
max_file_entries = 12
max_total_bytes = 8388608
max_age_hours = 6
clear_seconds = 45
pinned_max_age_days = 30
keep_pinned = true
filter_sensitive = true
paste_plain_text = false
"#,
        )
        .expect("document itself is valid TOML");

        let clipboard = &loaded.configuration.clipboard;
        assert_eq!(clipboard.max_items, 250);
        assert_eq!(clipboard.max_item_bytes, 524_288);
        assert_eq!(clipboard.max_image_bytes, 2_097_152);
        assert_eq!(clipboard.max_file_entries, 12);
        assert_eq!(clipboard.max_total_bytes, 8_388_608);
        assert_eq!(clipboard.max_age_hours, 6);
        assert_eq!(clipboard.clear_seconds, 45);
        assert_eq!(clipboard.pinned_max_age_days, 30);
        assert!(clipboard.keep_pinned);
        assert!(clipboard.filter_sensitive);
        assert!(!clipboard.paste_plain_text);
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.configuration.validate(), Ok(()));
    }

    #[test]
    fn malformed_clipboard_fields_are_isolated() {
        let loaded = parse(
            r#"
schema_version = 3
[clipboard]
max_items = 100000
max_item_bytes = 0
max_image_bytes = "big"
max_file_entries = 0
max_age_hours = 0
clear_seconds = 999999
pinned_max_age_days = 0
keep_pinned = "yes"
filter_sensitive = "yes"
paste_plain_text = 3
"#,
        )
        .expect("document itself is valid TOML");

        assert_eq!(
            loaded.configuration.clipboard,
            kestrel_core::ClipboardConfiguration::default()
        );
        for location in [
            "clipboard.max_items",
            "clipboard.max_item_bytes",
            "clipboard.max_image_bytes",
            "clipboard.max_file_entries",
            "clipboard.max_age_hours",
            "clipboard.clear_seconds",
            "clipboard.pinned_max_age_days",
            "clipboard.keep_pinned",
            "clipboard.filter_sensitive",
            "clipboard.paste_plain_text",
        ] {
            assert!(
                loaded
                    .warnings
                    .iter()
                    .any(|warning| warning.feature_id == location),
                "{location} must report an isolated warning"
            );
        }
        assert_eq!(loaded.configuration.validate(), Ok(()));
    }

    #[test]
    fn an_inconsistent_clipboard_bound_pair_is_reported_and_repaired() {
        let loaded = parse(
            r#"
schema_version = 3
[clipboard]
max_total_bytes = 4096
max_item_bytes = 1048576
"#,
        )
        .expect("document itself is valid TOML");

        assert_eq!(
            loaded.configuration.clipboard.max_item_bytes, 4096,
            "the per-entry bound is lowered to the explicit total bound"
        );
        assert_eq!(loaded.configuration.clipboard.max_image_bytes, 4096);
        assert_eq!(loaded.configuration.clipboard.max_total_bytes, 4096);
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.feature_id == "clipboard.max_total_bytes")
        );
        assert_eq!(loaded.configuration.validate(), Ok(()));
    }

    #[test]
    fn saved_pin_age_rejects_unlimited_and_overlong_values() {
        for value in ["0", "366"] {
            let loaded = parse(&format!(
                "schema_version = 3\n[clipboard]\npinned_max_age_days = {value}\nkeep_pinned = true\n"
            ))
            .expect("document itself is valid TOML");
            assert_eq!(
                loaded.configuration.clipboard.pinned_max_age_days,
                kestrel_core::DEFAULT_CLIPBOARD_PINNED_MAX_AGE_DAYS,
                "{value} keeps the default"
            );
            assert!(loaded.configuration.clipboard.keep_pinned);
            assert!(
                loaded
                    .warnings
                    .iter()
                    .any(|warning| warning.feature_id == "clipboard.pinned_max_age_days"),
                "{value} reports an isolated warning"
            );
            assert_eq!(loaded.configuration.validate(), Ok(()));
        }
    }

    #[test]
    fn clipboard_paste_key_overrides_parse_and_skip_bad_entries() {
        let loaded = parse(
            r#"
schema_version = 5
[clipboard]
max_items = 9

[[clipboard.paste_key_overrides]]
app_id = "  org.example.Editor  "
keys = "shift_insert"

[[clipboard.paste_key_overrides]]
app_id = "org.example.EDITOR"
keys = "ctrl_v"

[[clipboard.paste_key_overrides]]
app_id = "org.example.Terminal"
keys = "type_text"

[[clipboard.paste_key_overrides]]
app_id = ""
keys = "ctrl_v"

[[clipboard.paste_key_overrides]]
keys = "ctrl_v"

[[clipboard.paste_key_overrides]]
app_id = "org.example.BadKeys"
keys = "ctrl_c"

[[clipboard.paste_key_overrides]]
app_id = "org.example.Fallback"
keys = "ctrl_v"
"#,
        )
        .expect("document itself is valid TOML");

        let clipboard = &loaded.configuration.clipboard;
        assert_eq!(clipboard.max_items, 9, "other keys still apply");
        assert_eq!(
            clipboard.paste_key_overrides,
            vec![
                kestrel_core::PasteKeyOverride {
                    app_id: "org.example.Editor".to_owned(),
                    keys: kestrel_core::ClipboardPasteKeys::ShiftInsert,
                },
                kestrel_core::PasteKeyOverride {
                    app_id: "org.example.Fallback".to_owned(),
                    keys: kestrel_core::ClipboardPasteKeys::CtrlV,
                },
            ],
            "valid rules survive next to skipped ones"
        );
        let warnings = loaded
            .warnings
            .iter()
            .filter(|warning| warning.feature_id == "clipboard.paste_key_overrides")
            .count();
        assert_eq!(warnings, 5, "each skipped entry is reported");
        assert!(
            loaded
                .warnings
                .iter()
                .all(|warning| { warning.feature_id == "clipboard.paste_key_overrides" })
        );
        assert!(
            loaded
                .warnings
                .iter()
                .all(|warning| !warning.reason.contains("Editor")
                    && !warning.reason.contains("EDITOR")),
            "configuration warnings never repeat an application ID"
        );
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.reason.contains("earlier application"))
        );
    }

    #[test]
    fn clipboard_paste_key_overrides_are_capped() {
        let mut document = String::from("schema_version = 5\n[clipboard]\n");
        for index in 0..=kestrel_core::MAX_CLIPBOARD_PASTE_KEY_OVERRIDES {
            document.push_str(&format!(
                "\n[[clipboard.paste_key_overrides]]\napp_id = \"app.{index}\"\nkeys = \"ctrl_v\"\n"
            ));
        }
        let loaded = parse(&document).expect("document itself is valid TOML");
        assert_eq!(
            loaded.configuration.clipboard.paste_key_overrides.len(),
            kestrel_core::MAX_CLIPBOARD_PASTE_KEY_OVERRIDES
        );
        assert!(loaded.warnings.iter().any(|warning| warning.feature_id
            == "clipboard.paste_key_overrides"
            && warning.reason.contains("Only")));
    }

    #[test]
    fn clipboard_paste_key_overrides_reject_a_long_app_id() {
        let app_id = "a".repeat(kestrel_core::MAX_CLIPBOARD_PASTE_APP_ID_CHARS + 1);
        let loaded = parse(&format!(
            "schema_version = 5\n[[clipboard.paste_key_overrides]]\napp_id = \"{app_id}\"\nkeys = \"ctrl_v\"\n"
        ))
        .expect("document itself is valid TOML");
        assert!(
            loaded
                .configuration
                .clipboard
                .paste_key_overrides
                .is_empty()
        );
        assert!(
            loaded
                .warnings
                .iter()
                .any(|warning| warning.feature_id == "clipboard.paste_key_overrides")
        );
    }

    #[test]
    fn clipboard_policy_survives_export_round_trip() {
        let mut configuration = ApplicationConfiguration::default();
        configuration.clipboard.max_items = 12;
        configuration.clipboard.clear_seconds = 90;
        configuration.clipboard.filter_sensitive = true;
        configuration.clipboard.keep_pinned = true;
        configuration.clipboard.pinned_max_age_days = 30;
        configuration.clipboard.paste_keys = kestrel_core::ClipboardPasteKeys::TypeText;
        configuration.clipboard.paste_key_overrides = vec![kestrel_core::PasteKeyOverride {
            app_id: "org.example.Editor".to_owned(),
            keys: kestrel_core::ClipboardPasteKeys::ShiftInsert,
        }];

        let exported = export_string(&configuration).expect("configuration exports");
        assert!(exported.contains("[clipboard]"));
        assert!(exported.contains("max_items = 12"));
        assert!(exported.contains("paste_keys = \"type_text\""));
        assert!(exported.contains("keep_pinned = true"));
        assert!(exported.contains("pinned_max_age_days = 30"));
        assert!(exported.contains("[[clipboard.paste_key_overrides]]"));
        assert!(exported.contains("app_id = \"org.example.Editor\""));
        assert!(exported.contains("keys = \"shift_insert\""));

        let reloaded = parse(&exported).expect("exported configuration parses");
        assert_eq!(reloaded.configuration.clipboard, configuration.clipboard);
        assert!(reloaded.warnings.is_empty());
    }
}
