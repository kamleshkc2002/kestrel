//! Audio mixer and output presentation.

use super::*;
use kestrel_platform::audio::{OutputKind, OutputPort, PortAvailability};

pub(crate) struct AudioPresentation<'a> {
    pub snapshot: Option<&'a AudioSnapshot>,
    pub running: bool,
    pub policy: AudioPolicy,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioViewModel {
    pub running: bool,
    pub status: String,
    /// Last switch or device-loss message.
    pub message: Option<String>,
    pub boost_ceiling_percent: u8,
    pub max_boost_percent: u8,
    pub output_groups: Vec<AudioOutputGroupViewModel>,
    /// Outputs in discovery order.
    pub outputs: Vec<AudioOutputViewModel>,
    pub streams: Vec<AudioStreamViewModel>,
    pub default_output_id: Option<u32>,
    pub inactive_streams: usize,
    pub policy: AudioPolicyViewModel,
    pub output_priority: DevicePriorityViewModel,
    /// Saved application identities left out of the mixer.
    pub excluded_apps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorityDeviceViewModel {
    /// Server device name, the stored identity.
    pub name: String,
    /// Description when connected, else the name.
    pub label: String,
    pub connected: bool,
}

/// Ranked devices first, then connected devices not yet ranked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DevicePriorityViewModel {
    pub follow: bool,
    pub ranked: Vec<PriorityDeviceViewModel>,
    pub unranked: Vec<PriorityDeviceViewModel>,
    /// The ranking is at its size limit.
    pub full: bool,
}

impl DevicePriorityViewModel {
    pub(super) fn new<'a>(
        ranked: &[String],
        follow: bool,
        connected: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    ) -> Self {
        let label = |name: &str| {
            connected
                .clone()
                .find(|(device, _)| *device == name)
                .map(|(_, description)| description.to_owned())
        };
        Self {
            follow,
            ranked: ranked
                .iter()
                .map(|name| PriorityDeviceViewModel {
                    name: name.clone(),
                    connected: label(name).is_some(),
                    label: label(name).unwrap_or_else(|| name.clone()),
                })
                .collect(),
            unranked: connected
                .filter(|(name, _)| !ranked.iter().any(|ranked| ranked == name))
                .map(|(name, description)| PriorityDeviceViewModel {
                    name: name.to_owned(),
                    label: description.to_owned(),
                    connected: true,
                })
                .collect(),
            full: ranked.len() >= kestrel_core::MAX_AUDIO_PRIORITY_DEVICES,
        }
    }
}

/// Outputs sharing a hardware card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputGroupViewModel {
    pub label: String,
    pub outputs: Vec<AudioOutputViewModel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutputViewModel {
    pub id: u32,
    pub title: String,
    /// Backend name distinguishing similar devices.
    pub name: String,
    pub detail: String,
    pub is_default: bool,
    pub volume_percent: u8,
    pub muted: bool,
    pub kind: OutputKind,
    /// Ports in server order, as `(server name, label)`.
    pub ports: Vec<(String, String)>,
    /// Server name of the active port.
    pub active_port: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioStreamViewModel {
    pub id: u32,
    pub title: String,
    pub detail: String,
    pub volume_percent: Option<u8>,
    pub volume_writable: bool,
    pub muted: bool,
    pub output_id: u32,
    /// Stable application identity, when the stream reports one.
    pub application_id: Option<String>,
    /// Position among pinned applications and how many are pinned.
    pub pinned: Option<(usize, usize)>,
    /// Whether the stream's application is left out of mixer control.
    pub excluded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPolicyViewModel {
    pub boost_percent: u8,
    pub max_boost_percent: u8,
    pub move_all_streams: bool,
    pub output_switch_label: &'static str,
    pub reset_volume_on_disconnect: bool,
    pub disconnect_policy_label: &'static str,
    pub disconnect_volume_percent: u8,
    pub include_inactive_streams: bool,
}

impl AudioViewModel {
    pub(crate) fn from_presentation(
        configuration: &kestrel_core::AudioConfiguration,
        presentation: AudioPresentation<'_>,
    ) -> Self {
        let policy = presentation.policy;
        let policy_view = AudioPolicyViewModel {
            boost_percent: policy.boost_percent,
            max_boost_percent: kestrel_core::MAX_AUDIO_BOOST_PERCENT,
            move_all_streams: policy.output_switch == kestrel_core::AudioOutputSwitch::AllStreams,
            output_switch_label: policy.output_switch.label(),
            reset_volume_on_disconnect: policy.disconnect_policy
                == kestrel_core::AudioDisconnectPolicy::ResetVolume,
            disconnect_policy_label: policy.disconnect_policy.label(),
            disconnect_volume_percent: policy.disconnect_volume_percent,
            include_inactive_streams: policy.include_inactive_streams,
        };
        let output_priority = DevicePriorityViewModel::new(
            &configuration.output_priority,
            configuration.follow_output_priority,
            presentation
                .snapshot
                .filter(|_| presentation.running)
                .map(|snapshot| snapshot.outputs.as_slice())
                .unwrap_or_default()
                .iter()
                .map(|output| (output.name.as_str(), output.description.as_str())),
        );
        let Some(snapshot) = presentation.snapshot.filter(|_| presentation.running) else {
            return Self {
                running: presentation.running,
                status: if presentation.running {
                    "The audio mixer has not produced a snapshot yet.".to_owned()
                } else {
                    "The audio mixer is not running. Enable audio.mixer in the Feature Hub to \
                     load the PulseAudio-compatible mixer."
                        .to_owned()
                },
                message: None,
                boost_ceiling_percent: configuration.boost_percent,
                max_boost_percent: kestrel_core::MAX_AUDIO_BOOST_PERCENT,
                output_groups: Vec::new(),
                outputs: Vec::new(),
                streams: Vec::new(),
                default_output_id: None,
                inactive_streams: 0,
                policy: policy_view,
                output_priority,
                excluded_apps: configuration.excluded_apps.clone(),
            };
        };

        let outputs = snapshot.outputs.iter().map(output_view).collect::<Vec<_>>();
        let output_groups = snapshot
            .outputs_by_card()
            .into_iter()
            .map(|(label, devices)| AudioOutputGroupViewModel {
                label: label.unwrap_or_else(|| "Other outputs".to_owned()),
                outputs: devices.into_iter().map(output_view).collect(),
            })
            .collect();
        let favorites = &configuration.mixer_favorites;
        let streams = snapshot
            .streams
            .iter()
            .map(|stream| {
                let excluded = snapshot.excluded_stream_ids.contains(&stream.id);
                AudioStreamViewModel {
                    id: stream.id,
                    title: stream
                        .application_name
                        .clone()
                        .or_else(|| stream.media_name.clone())
                        .unwrap_or_else(|| stream.name.clone()),
                    detail: audio_stream_detail(stream, &snapshot.outputs, excluded),
                    volume_percent: stream.volume_percent,
                    volume_writable: stream.volume_writable,
                    muted: stream.muted,
                    output_id: stream.output_id,
                    application_id: stream.application_id.clone(),
                    pinned: kestrel_core::audio_identity_position(
                        stream.application_id.as_deref(),
                        favorites,
                    )
                    .map(|index| (index, favorites.len())),
                    excluded,
                }
            })
            .collect();

        Self {
            running: true,
            status: audio_status(snapshot),
            message: audio_message(snapshot),
            boost_ceiling_percent: snapshot.boost_ceiling_percent,
            max_boost_percent: kestrel_core::MAX_AUDIO_BOOST_PERCENT,
            output_groups,
            outputs,
            streams,
            default_output_id: snapshot.default_output().map(|output| output.id),
            inactive_streams: snapshot.inactive_streams,
            policy: policy_view,
            output_priority,
            excluded_apps: configuration.excluded_apps.clone(),
        }
    }
}

fn audio_status(snapshot: &AudioSnapshot) -> String {
    match snapshot.availability {
        AudioAvailability::Unavailable => {
            "The PulseAudio-compatible server is unreachable; check the audio service for this \
             session."
                .to_owned()
        }
        AudioAvailability::NoOutputDevices => {
            "The server reports no output devices. Connect or enable an output device.".to_owned()
        }
        AudioAvailability::NoActiveStreams => {
            "No application is playing audio. Output devices remain adjustable.".to_owned()
        }
        AudioAvailability::Ready => {
            let hidden = snapshot.inactive_streams;
            let suffix = if hidden == 0 {
                String::new()
            } else {
                format!(" ({hidden} inactive hidden)")
            };
            // Inactive streams are excluded from the playing count.
            let playing = snapshot
                .streams
                .iter()
                .filter(|stream| !stream.corked)
                .count();
            format!(
                "{} outputs · {playing} playing streams{suffix}",
                snapshot.outputs.len()
            )
        }
    }
}

fn audio_message(snapshot: &AudioSnapshot) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(switch) = &snapshot.last_switch {
        let label = snapshot
            .outputs
            .iter()
            .find(|output| output.id == switch.output_id)
            .map_or(switch.output_name.as_str(), |output| {
                output.description.as_str()
            });
        let mut text = match switch.reason {
            kestrel_services::audio::AudioSwitchReason::Manual => {
                format!("Switched the default output to {label}.")
            }
            kestrel_services::audio::AudioSwitchReason::Priority => {
                format!("Switched to {label}, the highest-ranked connected output.")
            }
        };
        if switch.moved_streams > 0 {
            text.push_str(&format!(" Moved {} streams.", switch.moved_streams));
        }
        if switch.failed_moves > 0 {
            text.push_str(&format!(" {} moves failed.", switch.failed_moves));
        }
        parts.push(text);
    }
    if let Some(reconcile) = &snapshot.last_reconcile {
        let ids = reconcile
            .lost_output_ids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let mut text = format!(
            "Output {ids} disappeared; re-homed {} streams.",
            reconcile.rehomed_streams
        );
        if reconcile.volume_resets > 0 {
            text.push_str(&format!(
                " Reset {} stream volumes.",
                reconcile.volume_resets
            ));
        }
        if reconcile.failures > 0 {
            text.push_str(&format!(" {} repairs failed.", reconcile.failures));
        }
        parts.push(text);
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Symbolic icon representing an output class.
pub fn output_icon(kind: OutputKind) -> &'static str {
    match kind {
        OutputKind::Speakers => "audio-speakers-symbolic",
        OutputKind::Headphones => "audio-headphones-symbolic",
        OutputKind::Display => "video-display-symbolic",
        OutputKind::Bluetooth => "bluetooth-active-symbolic",
        OutputKind::Unknown => "audio-card-symbolic",
    }
}

fn output_view(output: &kestrel_platform::audio::OutputDevice) -> AudioOutputViewModel {
    AudioOutputViewModel {
        id: output.id,
        title: output.description.clone(),
        name: output.name.clone(),
        detail: audio_output_detail(output),
        is_default: output.is_default,
        volume_percent: output.volume_percent,
        muted: output.muted,
        kind: output.kind,
        ports: output_ports(output),
        active_port: output.active_port.clone(),
    }
}

/// The ports worth offering, in server order: unplugged ones only while they
/// are active or nothing else is usable, so the active port stays visible.
fn output_ports(output: &kestrel_platform::audio::OutputDevice) -> Vec<(String, String)> {
    let eligible = kestrel_services::audio::eligible_ports(&output.ports);
    output
        .ports
        .iter()
        .filter(|port| {
            output.active_port.as_deref() == Some(port.name.as_str())
                || eligible.iter().any(|candidate| candidate.name == port.name)
        })
        .map(|port| (port.name.clone(), audio_port_label(port)))
        .collect()
}

/// The port description, marking a port without a plugged-in device.
fn audio_port_label(port: &OutputPort) -> String {
    match port.availability {
        PortAvailability::Unavailable => format!("{} (unplugged)", port.description),
        PortAvailability::Unknown | PortAvailability::Available => port.description.clone(),
    }
}

fn audio_output_detail(output: &kestrel_platform::audio::OutputDevice) -> String {
    let mut parts = Vec::new();
    if output.is_default {
        parts.push("Default output".to_owned());
    }
    parts.push(format!("{}%", output.volume_percent));
    if output.muted {
        parts.push("Muted".to_owned());
    }
    if let Some(port) = &output.port_description {
        parts.push(port.clone());
    }
    parts.join(" · ")
}

fn audio_stream_detail(
    stream: &kestrel_platform::audio::PlaybackStream,
    outputs: &[kestrel_platform::audio::OutputDevice],
    excluded: bool,
) -> String {
    let target = outputs
        .iter()
        .find(|output| output.id == stream.output_id)
        .map(|output| output.description.clone())
        .unwrap_or_else(|| "Output no longer available".to_owned());
    let mut parts = Vec::new();
    if excluded {
        parts.push("Left out of the mixer, read-only".to_owned());
    }
    parts.push(format!("Playing on {target}"));
    if let Some(media) = &stream.media_name {
        parts.push(media.clone());
    }
    if stream.corked {
        parts.push("Inactive".to_owned());
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_model::test_support::*;

    #[test]
    fn stopped_mixer_presentation_points_at_the_feature_hub() {
        let configuration = ApplicationConfiguration::default();
        let view_model = ApplicationViewModel::new(
            std::iter::empty(),
            std::iter::empty(),
            AudioPresentation {
                snapshot: None,
                running: false,
                policy: AudioPolicy::default(),
            },
            MicrophonePresentation {
                snapshot: &MicrophoneSnapshot::unavailable(),
                running: false,
            },
            test_speed_presentation(),
            test_shortcuts_presentation(),
            test_capture_presentation(),
            ClipboardPresentation::default(),
            SnippetsPresentation {
                library: &SnippetLibrary::default(),
                policy: SnippetPolicy::default(),
                running: false,
                provider: None,
                unavailable_reason: None,
                stopped_reason: None,
                directory: None,
                provider_preference: kestrel_core::SnippetProviderPreference::Auto,
                search_query: "",
                matches: &[],
                draft: None,
                draft_error: None,
                warnings: &[],
            },
            CommandBarPresentation::default(),
            MonitorPresentation {
                snapshot: None,
                history: None,
                alerts: Default::default(),
                running: false,
            },
            &[],
            &configuration,
            false,
        );

        let audio = &view_model.audio;
        assert!(!audio.running);
        assert!(audio.status.contains("Feature Hub"));
        assert!(audio.outputs.is_empty());
        assert!(audio.output_groups.is_empty());
    }

    #[test]
    fn running_mixer_presents_grouped_devices_streams_and_effective_policy() {
        let configuration = ApplicationConfiguration::default();
        let snapshot = audio_snapshot(vec![audio_stream(7, 3, false)], 1);
        let policy = AudioPolicy {
            boost_percent: 140,
            output_switch: kestrel_core::AudioOutputSwitch::AllStreams,
            disconnect_policy: kestrel_core::AudioDisconnectPolicy::ResetVolume,
            disconnect_volume_percent: 80,
            include_inactive_streams: false,
            excluded_apps: Vec::new(),
        };
        let view_model = ApplicationViewModel::new(
            std::iter::empty(),
            std::iter::empty(),
            AudioPresentation {
                snapshot: Some(&snapshot),
                running: true,
                policy,
            },
            MicrophonePresentation {
                snapshot: &MicrophoneSnapshot::unavailable(),
                running: false,
            },
            test_speed_presentation(),
            test_shortcuts_presentation(),
            test_capture_presentation(),
            ClipboardPresentation::default(),
            SnippetsPresentation {
                library: &SnippetLibrary::default(),
                policy: SnippetPolicy::default(),
                running: false,
                provider: None,
                unavailable_reason: None,
                stopped_reason: None,
                directory: None,
                provider_preference: kestrel_core::SnippetProviderPreference::Auto,
                search_query: "",
                matches: &[],
                draft: None,
                draft_error: None,
                warnings: &[],
            },
            CommandBarPresentation::default(),
            MonitorPresentation {
                snapshot: None,
                history: None,
                alerts: Default::default(),
                running: false,
            },
            &[],
            &configuration,
            false,
        );

        let audio = &view_model.audio;
        assert!(audio.running);
        assert!(audio.status.contains("2 outputs"));
        assert!(audio.status.contains("1 playing streams"));
        assert!(audio.status.contains("1 inactive hidden"));
        assert_eq!(audio.default_output_id, Some(3));
        assert_eq!(audio.inactive_streams, 1);
        assert_eq!(audio.output_groups.len(), 1);
        assert_eq!(audio.output_groups[0].label, "Built-in Audio");
        assert_eq!(audio.output_groups[0].outputs.len(), 2);
        assert!(
            audio.output_groups[0].outputs[0]
                .detail
                .contains("Default output")
        );
        assert!(audio.output_groups[0].outputs[1].detail.contains("Muted"));
        assert_eq!(
            audio.output_groups[0].outputs[0].kind,
            OutputKind::Headphones
        );
        assert_eq!(
            audio
                .streams
                .iter()
                .map(|stream| stream.id)
                .collect::<Vec<_>>(),
            vec![7],
            "inactive streams stay hidden unless the policy lists them"
        );
        assert!(audio.streams[0].detail.contains("Device 3"));
        assert!(
            audio
                .message
                .as_deref()
                .is_some_and(|message| message.contains("disappeared")),
            "device-loss repairs must be reported"
        );
        assert_eq!(audio.boost_ceiling_percent, 130);
        assert!(audio.policy.move_all_streams);
        assert!(audio.policy.reset_volume_on_disconnect);
        assert_eq!(audio.policy.disconnect_volume_percent, 80);
        assert_eq!(
            audio.policy.output_switch_label,
            kestrel_core::AudioOutputSwitch::AllStreams.label()
        );
    }

    #[test]
    fn inactive_policy_surfaces_corked_streams_in_presentation() {
        let configuration = ApplicationConfiguration::default();
        let snapshot = audio_snapshot(vec![audio_stream(7, 3, false), audio_stream(8, 3, true)], 1);
        let policy = AudioPolicy {
            include_inactive_streams: true,
            ..AudioPolicy::default()
        };
        let view_model = ApplicationViewModel::new(
            std::iter::empty(),
            std::iter::empty(),
            AudioPresentation {
                snapshot: Some(&snapshot),
                running: true,
                policy,
            },
            MicrophonePresentation {
                snapshot: &MicrophoneSnapshot::unavailable(),
                running: false,
            },
            test_speed_presentation(),
            test_shortcuts_presentation(),
            test_capture_presentation(),
            ClipboardPresentation::default(),
            SnippetsPresentation {
                library: &SnippetLibrary::default(),
                policy: SnippetPolicy::default(),
                running: false,
                provider: None,
                unavailable_reason: None,
                stopped_reason: None,
                directory: None,
                provider_preference: kestrel_core::SnippetProviderPreference::Auto,
                search_query: "",
                matches: &[],
                draft: None,
                draft_error: None,
                warnings: &[],
            },
            CommandBarPresentation::default(),
            MonitorPresentation {
                snapshot: None,
                history: None,
                alerts: Default::default(),
                running: false,
            },
            &[],
            &configuration,
            false,
        );

        let audio = &view_model.audio;
        assert_eq!(
            audio
                .streams
                .iter()
                .map(|stream| stream.id)
                .collect::<Vec<_>>(),
            vec![7, 8]
        );
        assert!(audio.streams[1].detail.contains("Inactive"));
        assert!(
            audio.status.contains("1 playing streams"),
            "the status must count playing streams even when inactive ones are listed"
        );
    }

    #[test]
    fn unplugged_ports_are_omitted_while_another_port_is_usable() {
        let configuration = ApplicationConfiguration::default();
        let snapshot = audio_snapshot(Vec::new(), 0);
        let view_model = AudioViewModel::from_presentation(
            &configuration.audio,
            AudioPresentation {
                snapshot: Some(&snapshot),
                running: true,
                policy: AudioPolicy::default(),
            },
        );

        assert_eq!(
            view_model.outputs[0].ports,
            vec![("analog-output-speaker".to_string(), "Speakers".to_string())],
            "the unplugged headphones are not offered while speakers play"
        );
    }

    #[test]
    fn an_active_unplugged_port_stays_visible_and_labelled() {
        let configuration = ApplicationConfiguration::default();
        let mut snapshot = audio_snapshot(Vec::new(), 0);
        snapshot.outputs[0].active_port = Some("analog-output-headphones".to_string());
        let view_model = AudioViewModel::from_presentation(
            &configuration.audio,
            AudioPresentation {
                snapshot: Some(&snapshot),
                running: true,
                policy: AudioPolicy::default(),
            },
        );

        let output = &view_model.outputs[0];
        assert_eq!(
            output.ports,
            vec![
                ("analog-output-speaker".to_string(), "Speakers".to_string()),
                (
                    "analog-output-headphones".to_string(),
                    "Headphones (unplugged)".to_string()
                ),
            ],
            "the active port stays listed even while it is unplugged"
        );
        assert_eq!(
            output.active_port.as_deref(),
            Some("analog-output-headphones")
        );
    }

    #[test]
    fn ports_without_jack_detection_are_all_listed() {
        let configuration = ApplicationConfiguration::default();
        let mut snapshot = audio_snapshot(Vec::new(), 0);
        for port in &mut snapshot.outputs[0].ports {
            port.availability = kestrel_platform::audio::PortAvailability::Unknown;
        }
        let view_model = AudioViewModel::from_presentation(
            &configuration.audio,
            AudioPresentation {
                snapshot: Some(&snapshot),
                running: true,
                policy: AudioPolicy::default(),
            },
        );

        assert_eq!(
            view_model.outputs[0].ports,
            vec![
                ("analog-output-speaker".to_string(), "Speakers".to_string()),
                (
                    "analog-output-headphones".to_string(),
                    "Headphones".to_string()
                ),
            ]
        );
    }

    #[test]
    fn a_single_usable_port_offers_no_picker() {
        let configuration = ApplicationConfiguration::default();
        let mut snapshot = audio_snapshot(Vec::new(), 0);
        for output in &mut snapshot.outputs {
            output.ports.truncate(1);
        }
        let view_model = AudioViewModel::from_presentation(
            &configuration.audio,
            AudioPresentation {
                snapshot: Some(&snapshot),
                running: true,
                policy: AudioPolicy::default(),
            },
        );

        assert!(
            view_model
                .outputs
                .iter()
                .all(|output| output.ports.len() < 2)
        );
        assert!(
            view_model
                .output_groups
                .iter()
                .flat_map(|group| &group.outputs)
                .all(|output| output.ports.len() < 2),
            "the grouped outputs agree"
        );
    }

    #[test]
    fn stream_detail_reports_a_missing_output_instead_of_stale_routing() {
        let configuration = ApplicationConfiguration::default();
        let snapshot = audio_snapshot(vec![audio_stream(7, 99, false)], 0);
        let view_model = ApplicationViewModel::new(
            std::iter::empty(),
            std::iter::empty(),
            AudioPresentation {
                snapshot: Some(&snapshot),
                running: true,
                policy: AudioPolicy::default(),
            },
            MicrophonePresentation {
                snapshot: &MicrophoneSnapshot::unavailable(),
                running: false,
            },
            test_speed_presentation(),
            test_shortcuts_presentation(),
            test_capture_presentation(),
            ClipboardPresentation::default(),
            SnippetsPresentation {
                library: &SnippetLibrary::default(),
                policy: SnippetPolicy::default(),
                running: false,
                provider: None,
                unavailable_reason: None,
                stopped_reason: None,
                directory: None,
                provider_preference: kestrel_core::SnippetProviderPreference::Auto,
                search_query: "",
                matches: &[],
                draft: None,
                draft_error: None,
                warnings: &[],
            },
            CommandBarPresentation::default(),
            MonitorPresentation {
                snapshot: None,
                history: None,
                alerts: Default::default(),
                running: false,
            },
            &[],
            &configuration,
            false,
        );

        assert!(
            view_model.audio.streams[0]
                .detail
                .contains("Output no longer available")
        );
    }

    #[test]
    fn excluded_streams_present_read_only_with_reason_and_keep_level_and_pin() {
        let mut configuration = ApplicationConfiguration::default();
        configuration.audio.mixer_favorites = vec!["application-7".into()];
        configuration.audio.excluded_apps = vec!["application-7".into()];
        let mut snapshot = audio_snapshot(
            vec![audio_stream(7, 3, false), audio_stream(8, 3, false)],
            0,
        );
        snapshot.excluded_stream_ids.insert(7);
        let view_model = AudioViewModel::from_presentation(
            &configuration.audio,
            AudioPresentation {
                snapshot: Some(&snapshot),
                running: true,
                policy: AudioPolicy::from_configuration(&configuration.audio),
            },
        );

        let excluded = &view_model.streams[0];
        assert!(excluded.excluded);
        assert_eq!(excluded.volume_percent, Some(60), "the level stays shown");
        assert_eq!(excluded.output_id, 3, "the output stays shown");
        assert_eq!(excluded.pinned, Some((0, 1)), "the pin is kept");
        assert!(excluded.detail.contains("Left out of the mixer, read-only"));
        assert!(excluded.detail.contains("Device 3"));
        assert!(!view_model.streams[1].excluded);
        assert_eq!(view_model.excluded_apps, ["application-7"]);
    }
}
