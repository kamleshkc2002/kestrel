//! Audio mixer and microphone controls.

use super::widgets::{icon_button, on_spin_button_settled, plain_row};
use adw::prelude::*;
use async_channel::Sender;
use gtk::{Align, Orientation, accessible::Property};
use kestrel::{
    ApplicationCommand, AudioCycleDirection, AudioDirection, AudioOutputViewModel,
    AudioPreferenceEdit, AudioSettingsCommand, AudioStreamViewModel, AudioViewModel,
    DevicePriorityViewModel, MicrophoneCommand, MicrophoneViewModel, PanelMoveDirection,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AudioLevelTarget {
    Output(u32),
    Stream(u32),
    Input(u32),
    Capture(u32),
}

impl AudioLevelTarget {
    fn command(self, volume_percent: u8, muted: bool) -> (ApplicationCommand, ApplicationCommand) {
        match self {
            Self::Output(output_id) => (
                ApplicationCommand::Audio(kestrel::AudioCommand::SetOutputVolume {
                    output_id,
                    volume_percent,
                }),
                ApplicationCommand::Audio(kestrel::AudioCommand::SetOutputMute {
                    output_id,
                    muted,
                }),
            ),
            Self::Stream(stream_id) => (
                ApplicationCommand::Audio(kestrel::AudioCommand::SetStreamVolume {
                    stream_id,
                    volume_percent,
                }),
                ApplicationCommand::Audio(kestrel::AudioCommand::SetStreamMute {
                    stream_id,
                    muted,
                }),
            ),
            Self::Input(input_id) => (
                ApplicationCommand::Microphone(MicrophoneCommand::SetInputVolume {
                    input_id,
                    volume_percent,
                }),
                ApplicationCommand::Microphone(MicrophoneCommand::SetInputMute { input_id, muted }),
            ),
            Self::Capture(stream_id) => (
                ApplicationCommand::Microphone(MicrophoneCommand::SetCaptureVolume {
                    stream_id,
                    volume_percent,
                }),
                ApplicationCommand::Microphone(MicrophoneCommand::SetCaptureMute {
                    stream_id,
                    muted,
                }),
            ),
        }
    }
}

fn build_audio_level_controls(
    target: AudioLevelTarget,
    label: &str,
    volume_percent: u8,
    muted: bool,
    volume_writable: bool,
    boost_ceiling_percent: u8,
    commands: &Sender<ApplicationCommand>,
) -> gtk::Box {
    let controls = gtk::Box::new(Orientation::Horizontal, 6);

    let mute = gtk::Switch::builder()
        .active(muted)
        .valign(Align::Center)
        .build();
    let mute_label = format!("Mute {label}");
    mute.update_property(&[
        Property::Label(&mute_label),
        Property::Description(&format!("Mute or unmute {label}")),
    ]);
    mute.set_tooltip_text(Some(&mute_label));
    let sender = commands.clone();
    mute.connect_state_set(move |_, muted| {
        let (_, mute_command) = target.command(volume_percent, muted);
        let _ = sender.try_send(mute_command);
        gtk::glib::Propagation::Proceed
    });
    controls.append(&mute);

    let volume = gtk::SpinButton::with_range(0.0, f64::from(boost_ceiling_percent), 1.0);
    volume.set_value(f64::from(volume_percent));
    volume.set_numeric(true);
    volume.set_width_chars(4);
    volume.set_sensitive(volume_writable);
    volume.set_valign(Align::Center);
    let volume_label = format!("{label} volume");
    volume.update_property(&[
        Property::Label(&volume_label),
        Property::Description(&format!(
            "Volume from 0 to {boost_ceiling_percent} percent, the configured amplification ceiling"
        )),
    ]);
    volume.set_tooltip_text(Some(&if volume_writable {
        format!("{label} volume, up to the {boost_ceiling_percent}% boost ceiling")
    } else {
        format!("{label} does not accept volume changes")
    }));
    let sender = commands.clone();
    on_spin_button_settled(&volume, move |value| {
        let (volume_command, _) = target.command(value as u8, muted);
        let _ = sender.try_send(volume_command);
    });
    controls.append(&volume);

    let unit = gtk::Label::new(Some("%"));
    unit.set_valign(Align::Center);
    controls.append(&unit);

    controls
}

fn build_audio_route_row(
    stream: &AudioStreamViewModel,
    outputs: &[AudioOutputViewModel],
    commands: &Sender<ApplicationCommand>,
) -> adw::ComboRow {
    let names = outputs
        .iter()
        .map(|output| output.title.as_str())
        .collect::<Vec<_>>();
    let selected = outputs
        .iter()
        .position(|output| output.id == stream.output_id)
        .unwrap_or(0);
    let row = adw::ComboRow::builder()
        .title(format!("Route {}", stream.title))
        .subtitle(&stream.detail)
        .model(&gtk::StringList::new(&names))
        .selected(selected as u32)
        .build();
    let sender = commands.clone();
    let stream_id = stream.id;
    let target_ids = outputs.iter().map(|output| output.id).collect::<Vec<_>>();
    let current_output_id = stream.output_id;
    row.connect_selected_notify(move |row| {
        let Some(&output_id) = target_ids.get(row.selected() as usize) else {
            return;
        };
        if output_id == current_output_id {
            return;
        }
        let _ = sender.try_send(ApplicationCommand::Audio(
            kestrel::AudioCommand::MoveStream {
                stream_id,
                output_id,
            },
        ));
    });
    row
}

pub(super) fn build_audio_controls(
    audio: &AudioViewModel,
    commands: &Sender<ApplicationCommand>,
) -> gtk::Box {
    let container = gtk::Box::new(Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder().title("Audio").build();
    // While stopped, the row below carries the status.
    if audio.running {
        group.set_description(Some(gtk::glib::markup_escape_text(&audio.status).as_str()));
    }

    if !audio.running {
        let row = plain_row()
            .title("Audio mixer is not running")
            .subtitle(&audio.status)
            .subtitle_lines(0)
            .sensitive(false)
            .build();
        row.update_property(&[Property::Label("The audio mixer is not running")]);
        group.add(&row);
        container.append(&group);
        return container;
    }

    let master = audio
        .default_output_id
        .and_then(|id| audio.outputs.iter().find(|output| output.id == id));
    let master_row = plain_row()
        .title("Master output")
        .subtitle(match master {
            Some(output) => format!("{} · {}", output.title, output.detail),
            None => "No default output device is available.".to_owned(),
        })
        .subtitle_lines(0)
        .sensitive(master.is_some())
        .build();
    master_row.update_property(&[Property::Label("Master output volume and mute")]);
    if let Some(output) = master {
        master_row.add_suffix(&build_audio_level_controls(
            AudioLevelTarget::Output(output.id),
            "the master output",
            output.volume_percent,
            output.muted,
            true,
            audio.boost_ceiling_percent,
            commands,
        ));
    }
    group.add(&master_row);

    let cycle_row = plain_row()
        .title("Switch output")
        .subtitle(match audio.policy.move_all_streams {
            true => "Cycle the default output; playing streams move with it.",
            false => "Cycle the default output; playing streams keep their device.",
        })
        .subtitle_lines(0)
        .build();
    let cycle = gtk::Box::new(Orientation::Horizontal, 6);
    let can_cycle = audio.outputs.len() > 1;
    for (direction, icon, label) in [
        (
            AudioCycleDirection::Previous,
            "go-previous-symbolic",
            "Switch to the previous output",
        ),
        (
            AudioCycleDirection::Next,
            "go-next-symbolic",
            "Switch to the next output",
        ),
    ] {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .valign(Align::Center)
            .build();
        button.set_sensitive(can_cycle);
        button.update_property(&[
            Property::Label(label),
            Property::Description(&format!(
                "{label}. {}",
                if can_cycle {
                    "Cycles through the discovered outputs."
                } else {
                    "At least two output devices are required."
                }
            )),
        ]);
        button.set_tooltip_text(Some(&if can_cycle {
            label.to_owned()
        } else {
            format!("{label} (a second output device is required)")
        }));
        let sender = commands.clone();
        button.connect_clicked(move |_| {
            let _ = sender.try_send(ApplicationCommand::Audio(
                kestrel::AudioCommand::CycleOutput { direction },
            ));
        });
        cycle.append(&button);
    }
    cycle_row.add_suffix(&cycle);
    group.add(&cycle_row);

    if let Some(message) = &audio.message {
        let row = plain_row()
            .title("Last audio change")
            .subtitle(message)
            .subtitle_lines(0)
            .build();
        row.update_property(&[Property::Label(&format!("Last audio change: {message}"))]);
        group.add(&row);
    }
    container.append(&group);

    if audio.outputs.is_empty() {
        container.append(&build_priority_group(
            AudioDirection::Output,
            &audio.output_priority,
            commands,
        ));
        return container;
    }

    for device_group in &audio.output_groups {
        let card = adw::PreferencesGroup::builder()
            .title(&device_group.label)
            .build();
        for output in &device_group.outputs {
            let row = plain_row()
                .title(&output.title)
                .subtitle(&output.name)
                .subtitle_lines(0)
                .build();
            row.update_property(&[Property::Label(&format!(
                "{} ({})",
                output.title, output.detail
            ))]);
            row.add_suffix(&build_audio_level_controls(
                AudioLevelTarget::Output(output.id),
                &output.title,
                output.volume_percent,
                output.muted,
                true,
                audio.boost_ceiling_percent,
                commands,
            ));
            if let Some(picker) = build_output_port_picker(output, commands) {
                row.add_suffix(&picker);
            }
            if !output.is_default {
                let make_default = gtk::Button::with_label("Use");
                make_default.set_valign(Align::Center);
                let label = format!("Make {} the default output", output.title);
                make_default.update_property(&[
                    Property::Label(&label),
                    Property::Description(&format!(
                        "Make {} the default output without moving streams unless configured",
                        output.title
                    )),
                ]);
                make_default.set_tooltip_text(Some(&label));
                let sender = commands.clone();
                let output_id = output.id;
                make_default.connect_clicked(move |_| {
                    let _ = sender.try_send(ApplicationCommand::Audio(
                        kestrel::AudioCommand::SetDefaultOutput { output_id },
                    ));
                });
                row.add_suffix(&make_default);
            }
            card.add(&row);
        }
        container.append(&card);
    }

    let streams = adw::PreferencesGroup::builder()
        .title("Playback streams")
        .description(if audio.inactive_streams == 0 {
            "Per-stream volume, mute, and routing.".to_owned()
        } else {
            format!(
                "Per-stream volume, mute, and routing. {} inactive streams are hidden; show them \
                 from Settings → Audio.",
                audio.inactive_streams
            )
        })
        .build();
    if audio.streams.is_empty() {
        let row = plain_row()
            .title("No playing streams")
            .subtitle("Start playback in an application to control its volume.")
            .subtitle_lines(0)
            .sensitive(false)
            .build();
        row.update_property(&[Property::Label("No playback streams are active")]);
        streams.add(&row);
    }
    let routable = audio.outputs.len() > 1;
    for stream in &audio.streams {
        let row = plain_row()
            .title(&stream.title)
            .subtitle(&stream.detail)
            .subtitle_lines(0)
            .build();
        row.update_property(&[Property::Label(&format!(
            "{}: {}",
            stream.title, stream.detail
        ))]);
        let level = build_audio_level_controls(
            AudioLevelTarget::Stream(stream.id),
            &stream.title,
            stream.volume_percent.unwrap_or(0),
            stream.muted,
            stream.volume_writable && !stream.excluded,
            audio.boost_ceiling_percent,
            commands,
        );
        if stream.excluded {
            level.set_sensitive(false);
            level.set_tooltip_text(Some("Left out of the mixer, read-only"));
        }
        row.add_suffix(&level);
        if let Some(pin) = build_pin_controls(stream, commands) {
            row.add_suffix(&pin);
        }
        if let Some(exclusion) = build_exclusion_control(stream, commands) {
            row.add_suffix(&exclusion);
        }
        streams.add(&row);
        if routable && !stream.excluded {
            streams.add(&build_audio_route_row(stream, &audio.outputs, commands));
        }
    }
    container.append(&streams);
    container.append(&build_priority_group(
        AudioDirection::Output,
        &audio.output_priority,
        commands,
    ));

    container
}

/// A picker for the ports of an output, when it has more than one.
fn build_output_port_picker(
    output: &AudioOutputViewModel,
    commands: &Sender<ApplicationCommand>,
) -> Option<gtk::DropDown> {
    if output.ports.len() < 2 {
        return None;
    }
    let labels = output
        .ports
        .iter()
        .map(|(_, label)| label.as_str())
        .collect::<Vec<_>>();
    let picker = gtk::DropDown::from_strings(&labels);
    picker.set_valign(Align::Center);
    let label = format!("Port for {}", output.title);
    picker.update_property(&[
        Property::Label(&label),
        Property::Description("Choose which connector of this output plays audio"),
    ]);
    picker.set_tooltip_text(Some(&label));
    let selected = output
        .ports
        .iter()
        .position(|(name, _)| output.active_port.as_deref() == Some(name.as_str()))
        .unwrap_or(0);
    picker.set_selected(selected as u32);

    let names = output
        .ports
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let active = output.active_port.clone();
    let output_id = output.id;
    let sender = commands.clone();
    picker.connect_selected_notify(move |picker| {
        let Some(port) = names.get(picker.selected() as usize) else {
            return;
        };
        // Reselecting the current port after a rebuild commands nothing.
        if active.as_deref() == Some(port.as_str()) {
            return;
        }
        let _ = sender.try_send(ApplicationCommand::Audio(
            kestrel::AudioCommand::SetOutputPort {
                output_id,
                port: port.clone(),
            },
        ));
    });
    Some(picker)
}

fn send_on_click(
    button: &gtk::Button,
    commands: &Sender<ApplicationCommand>,
    edit: AudioPreferenceEdit,
) {
    let sender = commands.clone();
    button.connect_clicked(move |_| {
        let _ = sender.try_send(ApplicationCommand::AudioSettings(
            AudioSettingsCommand::Preference(edit.clone()),
        ));
    });
}

fn build_pin_controls(
    stream: &AudioStreamViewModel,
    commands: &Sender<ApplicationCommand>,
) -> Option<gtk::Box> {
    let application_id = stream.application_id.clone()?;
    let controls = gtk::Box::new(Orientation::Horizontal, 0);
    if let Some((index, total)) = stream.pinned {
        for (icon, label, toward, sensitive) in [
            (
                "go-up-symbolic",
                "earlier",
                PanelMoveDirection::Up,
                index > 0,
            ),
            (
                "go-down-symbolic",
                "later",
                PanelMoveDirection::Down,
                index + 1 < total,
            ),
        ] {
            let button = icon_button(icon, &format!("Show {} {label}", stream.title), sensitive);
            send_on_click(
                &button,
                commands,
                AudioPreferenceEdit::MovePinned {
                    application_id: application_id.clone(),
                    toward,
                },
            );
            controls.append(&button);
        }
    }
    let (icon, label, edit) = match stream.pinned {
        Some(_) => (
            "starred-symbolic",
            format!("Unpin {}", stream.title),
            AudioPreferenceEdit::Unpin(application_id),
        ),
        None => (
            "non-starred-symbolic",
            format!("Pin {} to the top of the mixer", stream.title),
            AudioPreferenceEdit::Pin(application_id),
        ),
    };
    let pin = icon_button(icon, &label, true);
    send_on_click(&pin, commands, edit);
    controls.append(&pin);
    Some(controls)
}

fn build_exclusion_control(
    stream: &AudioStreamViewModel,
    commands: &Sender<ApplicationCommand>,
) -> Option<gtk::Button> {
    let application_id = stream.application_id.clone()?;
    // The lock shows the stream's state: closed while it is left out of the
    // mixer, open while Kestrel controls it. The label names the action.
    let (icon, label, edit) = if stream.excluded {
        (
            "changes-prevent-symbolic",
            format!("Include {} in the mixer", stream.title),
            AudioPreferenceEdit::IncludeApplication(application_id),
        )
    } else {
        (
            "changes-allow-symbolic",
            format!("Leave {} out of the mixer", stream.title),
            AudioPreferenceEdit::ExcludeApplication(application_id),
        )
    };
    let button = icon_button(icon, &label, true);
    send_on_click(&button, commands, edit);
    Some(button)
}

fn build_priority_group(
    direction: AudioDirection,
    priority: &DevicePriorityViewModel,
    commands: &Sender<ApplicationCommand>,
) -> adw::PreferencesGroup {
    let kind = match direction {
        AudioDirection::Output => "output",
        AudioDirection::Input => "input",
    };
    let group = adw::PreferencesGroup::builder()
        .title(format!(
            "{}{} priority",
            kind[..1].to_uppercase(),
            &kind[1..]
        ))
        .description(format!(
            "When {kind}s connect or disconnect, the highest-ranked connected {kind} is \
             selected. Disconnected devices keep their rank."
        ))
        .build();

    let follow_row = plain_row()
        .title("Follow the ranking")
        .subtitle(format!("Switch the default {kind} automatically"))
        .build();
    let follow = gtk::Switch::builder()
        .active(priority.follow)
        .valign(Align::Center)
        .build();
    follow.update_property(&[Property::Label(&format!("Follow the {kind} ranking"))]);
    let sender = commands.clone();
    follow.connect_state_set(move |_, follow| {
        let _ = sender.try_send(ApplicationCommand::AudioSettings(
            AudioSettingsCommand::Preference(AudioPreferenceEdit::Follow { direction, follow }),
        ));
        gtk::glib::Propagation::Proceed
    });
    follow_row.add_suffix(&follow);
    follow_row.set_activatable_widget(Some(&follow));
    group.add(&follow_row);

    let total = priority.ranked.len();
    for (index, device) in priority.ranked.iter().enumerate() {
        let row = plain_row()
            .title(&device.label)
            .subtitle(format!(
                "Rank {} · {}",
                index + 1,
                if device.connected {
                    "connected"
                } else {
                    "not connected"
                }
            ))
            .subtitle_lines(0)
            .build();
        for (icon, label, toward, sensitive) in [
            (
                "go-up-symbolic",
                "Rank higher",
                PanelMoveDirection::Up,
                index > 0,
            ),
            (
                "go-down-symbolic",
                "Rank lower",
                PanelMoveDirection::Down,
                index + 1 < total,
            ),
        ] {
            let button = icon_button(icon, &format!("{label}: {}", device.label), sensitive);
            send_on_click(
                &button,
                commands,
                AudioPreferenceEdit::MoveDevice {
                    direction,
                    name: device.name.clone(),
                    toward,
                },
            );
            row.add_suffix(&button);
        }
        let remove = icon_button(
            "list-remove-symbolic",
            &format!("Remove {} from the ranking", device.label),
            true,
        );
        send_on_click(
            &remove,
            commands,
            AudioPreferenceEdit::Unrank {
                direction,
                name: device.name.clone(),
            },
        );
        row.add_suffix(&remove);
        group.add(&row);
    }

    for device in &priority.unranked {
        let row = plain_row()
            .title(&device.label)
            .subtitle("Not ranked")
            .build();
        let add = icon_button(
            "list-add-symbolic",
            &format!("Rank {} last", device.label),
            !priority.full,
        );
        send_on_click(
            &add,
            commands,
            AudioPreferenceEdit::Rank {
                direction,
                name: device.name.clone(),
            },
        );
        row.add_suffix(&add);
        group.add(&row);
    }
    group
}

/// Builds microphone controls; mixed mute state leaves the switch usable.
pub(super) fn build_microphone_controls(
    microphone: &MicrophoneViewModel,
    commands: &Sender<ApplicationCommand>,
) -> gtk::Box {
    let container = gtk::Box::new(Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder()
        .title("Microphone controls")
        .build();
    // While stopped, the row below carries the status.
    if microphone.running {
        group.set_description(Some(
            gtk::glib::markup_escape_text(&microphone.status).as_str(),
        ));
    }
    container.append(&group);
    if !microphone.running {
        let row = plain_row()
            .title("Microphone control is not running")
            .subtitle(&microphone.status)
            .subtitle_lines(0)
            .sensitive(false)
            .build();
        group.add(&row);
        return container;
    }

    let controllable = microphone.muted.is_some() || microphone.mixed;
    let row = plain_row()
        .title("Mute all inputs")
        .subtitle(&microphone.mute_label)
        .build();
    let mute = gtk::Switch::builder()
        .active(microphone.muted.unwrap_or(false))
        .valign(Align::Center)
        .sensitive(controllable)
        .build();
    mute.update_property(&[Property::Label("Mute all microphone inputs")]);
    mute.set_tooltip_text(Some("Also available as Ctrl+Shift+M and from the tray"));
    let sender = commands.clone();
    mute.connect_state_set(move |_, muted| {
        let _ = sender.try_send(ApplicationCommand::Microphone(
            kestrel::MicrophoneCommand::SetMuted(muted),
        ));
        // The next backend refresh supplies the switch state.
        gtk::glib::Propagation::Stop
    });
    row.add_suffix(&mute);
    row.set_activatable_widget(Some(&mute));
    group.add(&row);

    if !microphone.inputs.is_empty() {
        let labels = microphone
            .inputs
            .iter()
            .map(|input| input.label.as_str())
            .collect::<Vec<_>>();
        let model = gtk::StringList::new(&labels);
        let selected = microphone
            .default_input_id
            .and_then(|id| microphone.inputs.iter().position(|input| input.id == id))
            .and_then(|position| u32::try_from(position).ok())
            .unwrap_or(gtk::INVALID_LIST_POSITION);
        let combo = adw::ComboRow::builder()
            .title("Default input")
            .subtitle(if microphone.default_input_id.is_some() {
                "The audio server records from this input by default"
            } else {
                "No input is the server default"
            })
            .model(&model)
            .selected(selected)
            .build();
        combo.update_property(&[Property::Label("Default microphone input")]);
        let ids = microphone
            .inputs
            .iter()
            .map(|input| input.id)
            .collect::<Vec<_>>();
        let sender = commands.clone();
        combo.connect_selected_notify(move |combo| {
            let Some(input_id) = usize::try_from(combo.selected())
                .ok()
                .and_then(|position| ids.get(position))
            else {
                return;
            };
            let _ = sender.try_send(ApplicationCommand::Microphone(
                kestrel::MicrophoneCommand::SetDefaultInput {
                    input_id: *input_id,
                },
            ));
        });
        group.add(&combo);
    }
    let default_input = microphone
        .default_input_id
        .and_then(|id| microphone.inputs.iter().find(|input| input.id == id));
    if let (Some(input), Some(volume_percent)) = (default_input, microphone.default_input_volume) {
        let row = plain_row()
            .title("Input level")
            .subtitle(format!("{} · as the audio server reports it", input.label))
            .subtitle_lines(0)
            .build();
        row.add_suffix(&build_audio_level_controls(
            AudioLevelTarget::Input(input.id),
            &input.label,
            volume_percent,
            input.muted,
            true,
            kestrel_core::MAX_AUDIO_BOOST_PERCENT,
            commands,
        ));
        group.add(&row);
    }
    if let Some(message) = &microphone.message {
        let notice = plain_row()
            .title("Input change")
            .subtitle(message)
            .subtitle_lines(0)
            .build();
        group.add(&notice);
    }

    let recording = adw::PreferencesGroup::builder()
        .title("Recording applications")
        .description("Applications reading from an input or capturing system audio.")
        .build();
    if microphone.capture_streams.is_empty() {
        recording.add(
            &plain_row()
                .title("No application is recording")
                .sensitive(false)
                .build(),
        );
    }
    for stream in &microphone.capture_streams {
        let row = plain_row()
            .title(&stream.title)
            .subtitle(&stream.detail)
            .subtitle_lines(0)
            .build();
        row.update_property(&[Property::Label(&format!(
            "{}: {}",
            stream.title, stream.detail
        ))]);
        row.add_suffix(&build_audio_level_controls(
            AudioLevelTarget::Capture(stream.id),
            &stream.title,
            stream.volume_percent.unwrap_or(0),
            stream.muted,
            stream.volume_writable,
            kestrel_core::MAX_AUDIO_BOOST_PERCENT,
            commands,
        ));
        recording.add(&row);
    }
    container.append(&recording);
    container.append(&build_priority_group(
        AudioDirection::Input,
        &microphone.input_priority,
        commands,
    ));
    container
}
