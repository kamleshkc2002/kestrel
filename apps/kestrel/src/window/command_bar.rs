//! Command bar panel.

use super::widgets::plain_row;
use adw::prelude::*;
use async_channel::Sender;
use gtk::{Align, Orientation, accessible::Property};
use kestrel::{ApplicationCommand, CommandBarCommand};

pub(super) struct CommandPanel {
    pub(super) container: gtk::Box,
    status: adw::ActionRow,
    pub(super) results: gtk::Box,
}

impl CommandPanel {
    /// Shows the status row only while it has something the rows below don't.
    pub(super) fn set_status(&self, status: &str) {
        self.status.set_subtitle(status);
        self.status.set_visible(!status.is_empty());
    }
}

pub(super) fn build_command_panel(
    command_bar: &kestrel::CommandBarViewModel,
    commands: &Sender<ApplicationCommand>,
) -> CommandPanel {
    let container = gtk::Box::new(Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder()
        .title("Command bar")
        .description(
            "Reach the app's features from the keyboard: toggles, captures, presets, snippets, \
             clipboard history, and your scripts. Applications, windows, files, and emoji are \
             optional sources below.",
        )
        .build();

    let query = gtk::SearchEntry::builder()
        .placeholder_text("Search actions, snippets, and clipboard")
        .hexpand(true)
        .build();
    query.update_property(&[
        Property::Label("Command bar query"),
        Property::Description(
            "Ranks actions, snippets, clipboard entries, configured scripts, and the \
             optional sources that are switched on",
        ),
    ]);
    let query_row = adw::ActionRow::new();
    query_row.set_title("Query");
    query_row.add_suffix(&query);
    query_row.set_activatable_widget(Some(&query));
    let sender = commands.clone();
    query.connect_search_changed(move |entry| {
        let _ = sender.try_send(ApplicationCommand::CommandBar(CommandBarCommand::Query(
            entry.text().to_string(),
        )));
    });
    if !command_bar.query.is_empty() {
        query.set_text(&command_bar.query);
    }
    group.add(&query_row);

    let status = plain_row().title("Status").subtitle_lines(0).build();
    group.add(&status);
    let placement_row = plain_row()
        .title("Floating surfaces")
        .subtitle(crate::layer_shell::observed_placement().summary())
        .subtitle_lines(0)
        .build();
    group.add(&placement_row);

    for provider in &command_bar.providers {
        let row = plain_row()
            .title(provider.label)
            .subtitle(&provider.status)
            .subtitle_lines(0)
            .build();
        let toggle = gtk::Switch::builder()
            .active(provider.enabled)
            .valign(Align::Center)
            .build();
        toggle.update_property(&[Property::Label(&format!("{} results", provider.label))]);
        toggle.set_tooltip_text(Some(provider.provider.requirement()));
        let sender = commands.clone();
        let kind = provider.provider;
        toggle.connect_state_set(move |_, enabled| {
            let switch = match kind {
                kestrel::CommandProvider::Applications => {
                    kestrel::CommandProviderSwitch::Applications(enabled)
                }
                kestrel::CommandProvider::Files => kestrel::CommandProviderSwitch::Files(enabled),
                kestrel::CommandProvider::Scripts => {
                    kestrel::CommandProviderSwitch::Scripts(enabled)
                }
                kestrel::CommandProvider::Emoji => kestrel::CommandProviderSwitch::Emoji(enabled),
                kestrel::CommandProvider::Windows => {
                    kestrel::CommandProviderSwitch::Windows(enabled)
                }
                kestrel::CommandProvider::Clipboard => {
                    kestrel::CommandProviderSwitch::Clipboard(enabled)
                }
            };
            let _ = sender.try_send(ApplicationCommand::CommandBar(
                CommandBarCommand::SetProvider(switch),
            ));
            gtk::glib::Propagation::Proceed
        });
        row.add_suffix(&toggle);
        row.set_activatable_widget(Some(&toggle));
        group.add(&row);
    }

    let ranking_summary = if command_bar.ranking_entries.is_empty() {
        "Nothing learned yet".to_string()
    } else {
        command_bar
            .ranking_entries
            .iter()
            .take(5)
            .map(|entry| {
                format!(
                    "{}{} ×{}",
                    if entry.pinned { "★ " } else { "" },
                    entry.id,
                    entry.uses
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let ranking_row = plain_row()
        .title("Learned ranking")
        .subtitle(format!(
            "{ranking_summary} · identifiers and counts only, never your queries"
        ))
        .subtitle_lines(0)
        .build();
    let reset = gtk::Button::with_label("Reset");
    reset.set_sensitive(command_bar.running);
    reset.update_property(&[Property::Label("Reset command ranking")]);
    reset.set_tooltip_text(Some("Drop every pin and learned count"));
    let sender = commands.clone();
    reset.connect_clicked(move |_| {
        let _ = sender.try_send(ApplicationCommand::CommandBar(
            CommandBarCommand::ResetRanking,
        ));
    });
    ranking_row.add_suffix(&reset);
    group.add(&ranking_row);
    group.add(&super::install::install_entry_row(commands));

    let results = gtk::Box::new(Orientation::Vertical, 6);
    let panel = CommandPanel {
        container: container.clone(),
        status,
        results: results.clone(),
    };
    panel.set_status(&command_bar.status);
    fill_command_panel(&panel, command_bar, commands);
    group.add(&results);
    container.append(&group);
    panel
}

pub(super) fn fill_command_panel(
    panel: &CommandPanel,
    command_bar: &kestrel::CommandBarViewModel,
    commands: &Sender<ApplicationCommand>,
) {
    if command_bar.results.is_empty() {
        let row = plain_row()
            .title(if command_bar.query.trim().is_empty() {
                "Type to search"
            } else {
                "No command results"
            })
            .subtitle(if command_bar.running {
                "Actions, snippets, and the sources switched on below are searched together."
            } else {
                "Enable commands.bar in the Feature Hub to use the command bar."
            })
            .sensitive(false)
            .build();
        row.update_property(&[Property::Label("No command results")]);
        panel.results.append(&row);
        return;
    }

    for result in &command_bar.results {
        let detail = if result.uses > 0 {
            format!("{} · used {} time(s)", result.detail, result.uses)
        } else {
            result.detail.clone()
        };
        let row = plain_row()
            .title(format!("{} · {}", result.source, result.title))
            .subtitle(detail)
            .subtitle_lines(0)
            .build();
        if let Some(rgb) = result.swatch {
            row.add_prefix(&color_swatch(rgb));
        }
        row.update_property(&[Property::Label(&format!(
            "{} result {}",
            result.source, result.title
        ))]);

        let controls = gtk::Box::new(Orientation::Horizontal, 6);
        let run = gtk::Button::with_label(result.action_label);
        run.set_sensitive(command_bar.running);
        run.update_property(&[Property::Label(&format!(
            "{} {}",
            result.action_label, result.title
        ))]);
        run.set_tooltip_text(Some(&format!("Matched on {}", result.matched_on)));
        let sender = commands.clone();
        let id = result.id.clone();
        run.connect_clicked(move |_| {
            let _ = sender.try_send(ApplicationCommand::CommandBar(CommandBarCommand::Run(
                id.clone(),
            )));
        });
        controls.append(&run);

        let pin = gtk::Button::with_label(if result.pinned { "Unpin" } else { "Pin" });
        pin.set_sensitive(command_bar.running);
        pin.update_property(&[Property::Label(&format!("Pin {}", result.title))]);
        let sender = commands.clone();
        let id = result.id.clone();
        let pinned = result.pinned;
        pin.connect_clicked(move |_| {
            let _ = sender.try_send(ApplicationCommand::CommandBar(CommandBarCommand::Pin {
                id: id.clone(),
                pinned: !pinned,
            }));
        });
        controls.append(&pin);
        row.add_suffix(&controls);
        panel.results.append(&row);
    }
}

/// A 16 px square in the result's color, labelled with its hex value.
pub(super) fn color_swatch(rgb: [u8; 3]) -> gtk::DrawingArea {
    let swatch = gtk::DrawingArea::new();
    swatch.set_content_width(16);
    swatch.set_content_height(16);
    swatch.set_valign(Align::Center);
    swatch.set_draw_func(move |_, context, width, height| {
        context.set_source_rgb(
            f64::from(rgb[0]) / 255.0,
            f64::from(rgb[1]) / 255.0,
            f64::from(rgb[2]) / 255.0,
        );
        context.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
        let _ = context.fill();
    });
    swatch.update_property(&[Property::Label(&format!(
        "Color swatch #{:02x}{:02x}{:02x}",
        rgb[0], rgb[1], rgb[2]
    ))]);
    swatch
}
