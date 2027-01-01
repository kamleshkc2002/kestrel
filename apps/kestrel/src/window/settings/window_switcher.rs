//! Window switcher settings and the capability report on the Settings page.

use crate::window::widgets::{plain_row, turn_on_row};
use adw::prelude::*;
use async_channel::Sender;
use gtk::accessible::Property;
use kestrel::{
    ApplicationCommand, ApplicationViewModel, SettingsCommand, SwitcherMode, WindowSwitcherSetting,
};

pub(super) fn add_window_switcher_groups(
    view_model: &ApplicationViewModel,
    commands: &Sender<ApplicationCommand>,
    filter_rows: &mut Vec<(gtk::Widget, String)>,
) -> Vec<adw::PreferencesGroup> {
    let switcher = &view_model.window_switcher;
    let group = adw::PreferencesGroup::builder()
        .title("Window switcher")
        .description(
            "Switch between open windows in a floating list without taking over your \
             desktop's own switcher.",
        )
        .build();
    if let Some(turn_on) = &switcher.turn_on {
        let row = turn_on_row(turn_on, commands);
        filter_rows.push((
            row.clone().upcast(),
            "window switcher off turn on feature hub".to_owned(),
        ));
        group.add(&row);
    }

    let mode_row = adw::ComboRow::builder()
        .title("Default mode")
        .subtitle("What windows.switcher lists: one entry per application or every open window.")
        .model(&gtk::StringList::new(&["Applications", "All windows"]))
        .selected(match switcher.settings.mode {
            SwitcherMode::Applications => 0,
            SwitcherMode::AllWindows => 1,
        })
        .build();
    mode_row.update_property(&[Property::Label("Window switcher default mode")]);
    let sender = commands.clone();
    mode_row.connect_selected_notify(move |row| {
        let mode = if row.selected() == 1 {
            SwitcherMode::AllWindows
        } else {
            SwitcherMode::Applications
        };
        let _ = sender.try_send(ApplicationCommand::Settings(
            SettingsCommand::SetWindowSwitcher(WindowSwitcherSetting::Mode(mode)),
        ));
    });
    filter_rows.push((
        mode_row.clone().upcast(),
        "window switcher default mode applications all windows".to_owned(),
    ));
    group.add(&mode_row);

    for (title, subtitle, active, setting, keywords) in [
        (
            "Include minimized windows",
            "Keep minimized windows listed and restore one before raising it.",
            switcher.settings.include_minimized,
            WindowSwitcherSetting::IncludeMinimized(switcher.settings.include_minimized),
            "window switcher include minimized windows hidden restore",
        ),
        (
            "Include fullscreen windows",
            "Keep fullscreen windows listed with their title.",
            switcher.settings.include_fullscreen,
            WindowSwitcherSetting::IncludeFullscreen(switcher.settings.include_fullscreen),
            "window switcher include fullscreen windows game",
        ),
        (
            "Reduce motion",
            "Skip highlight and scroll animations; the selected row jumps into place.",
            switcher.settings.reduce_motion,
            WindowSwitcherSetting::ReduceMotion(switcher.settings.reduce_motion),
            "window switcher reduce motion animations",
        ),
    ] {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .active(active)
            .build();
        row.update_property(&[Property::Label(title)]);
        let sender = commands.clone();
        row.connect_active_notify(move |row| {
            let setting = match setting {
                WindowSwitcherSetting::IncludeMinimized(_) => {
                    WindowSwitcherSetting::IncludeMinimized(row.is_active())
                }
                WindowSwitcherSetting::IncludeFullscreen(_) => {
                    WindowSwitcherSetting::IncludeFullscreen(row.is_active())
                }
                WindowSwitcherSetting::ReduceMotion(_) => {
                    WindowSwitcherSetting::ReduceMotion(row.is_active())
                }
                WindowSwitcherSetting::Mode(mode) => WindowSwitcherSetting::Mode(mode),
            };
            let _ = sender.try_send(ApplicationCommand::Settings(
                SettingsCommand::SetWindowSwitcher(setting),
            ));
        });
        filter_rows.push((row.clone().upcast(), keywords.to_owned()));
        group.add(&row);
    }

    let capability = &switcher.capability;
    let report_group = adw::PreferencesGroup::builder()
        .title("Window switcher capabilities")
        .description(
            "What the active window provider supports today, and how the switcher takes keys \
             without a global grab.",
        )
        .build();
    let provider_row = plain_row()
        .title("Active window provider")
        .subtitle(&capability.provider)
        .subtitle_lines(0)
        .build();
    filter_rows.push((
        provider_row.clone().upcast(),
        format!("window switcher provider active {}", capability.provider).to_lowercase(),
    ));
    report_group.add(&provider_row);
    for row in &capability.rows {
        let detail = format!("{}: {}", row.state, row.detail);
        let item = plain_row()
            .title(row.label)
            .subtitle(&detail)
            .subtitle_lines(0)
            .build();
        filter_rows.push((
            item.clone().upcast(),
            format!(
                "window switcher capability {} {} {}",
                row.label, row.state, row.detail
            )
            .to_lowercase(),
        ));
        report_group.add(&item);
    }
    if let Some(note) = &capability.flatpak_note {
        let row = plain_row()
            .title("Flatpak")
            .subtitle(note)
            .subtitle_lines(0)
            .build();
        filter_rows.push((
            row.clone().upcast(),
            format!("window switcher flatpak sandbox {note}").to_lowercase(),
        ));
        report_group.add(&row);
    }
    let keyboard_row = plain_row()
        .title("Keyboard model")
        .subtitle(capability.keyboard_model)
        .subtitle_lines(0)
        .build();
    filter_rows.push((
        keyboard_row.clone().upcast(),
        format!(
            "window switcher keyboard model keys focus escape return shortcuts {}",
            capability.keyboard_model
        )
        .to_lowercase(),
    ));
    report_group.add(&keyboard_row);

    vec![group, report_group]
}
