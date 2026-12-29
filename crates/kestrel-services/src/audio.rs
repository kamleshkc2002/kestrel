//! Runtime-agnostic policy and state for the PulseAudio-compatible mixer.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use kestrel_core::{
    AudioConfiguration, AudioDisconnectPolicy, AudioOutputSwitch, CapabilityReport,
    CapabilityStatus, MAX_AUDIO_BOOST_PERCENT, UNAMPLIFIED_AUDIO_VOLUME_PERCENT,
};
use kestrel_platform::audio::{
    AudioBackend, AudioDiscovery, AudioError, OutputDevice, OutputPort, PlaybackStream,
    PortAvailability, capability_for, capability_for_error,
};

/// The hard amplification cap; a policy ceiling can only be lower.
pub const MAX_VOLUME_PERCENT: u8 = MAX_AUDIO_BOOST_PERCENT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCycleDirection {
    Next,
    Previous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPolicy {
    /// Maximum requested volume, including boost.
    pub boost_percent: u8,
    pub output_switch: AudioOutputSwitch,
    pub disconnect_policy: AudioDisconnectPolicy,
    /// The volume reapplied after output loss under `ResetVolume`.
    pub disconnect_volume_percent: u8,
    pub include_inactive_streams: bool,
    /// Application identities left out of mixer control.
    pub excluded_apps: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioPolicyError {
    BoostBelowUnamplified { requested: u8 },
    BoostAboveCap { requested: u8 },
    DisconnectVolumeAboveUnamplified { requested: u8 },
}

impl fmt::Display for AudioPolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BoostBelowUnamplified { requested } => write!(
                formatter,
                "boost ceiling {requested}% is below the {UNAMPLIFIED_AUDIO_VOLUME_PERCENT}% unamplified volume"
            ),
            Self::BoostAboveCap { requested } => write!(
                formatter,
                "boost ceiling {requested}% is above the {MAX_VOLUME_PERCENT}% hard cap"
            ),
            Self::DisconnectVolumeAboveUnamplified { requested } => write!(
                formatter,
                "disconnect volume {requested}% is above the {UNAMPLIFIED_AUDIO_VOLUME_PERCENT}% unamplified volume"
            ),
        }
    }
}

impl std::error::Error for AudioPolicyError {}

impl Default for AudioPolicy {
    fn default() -> Self {
        Self::from_configuration(&AudioConfiguration::default())
    }
}

impl AudioPolicy {
    pub fn from_configuration(configuration: &AudioConfiguration) -> Self {
        Self {
            boost_percent: configuration.boost_percent,
            output_switch: configuration.output_switch,
            disconnect_policy: configuration.disconnect_policy,
            disconnect_volume_percent: configuration.disconnect_volume_percent,
            include_inactive_streams: configuration.include_inactive_streams,
            excluded_apps: configuration.excluded_apps.clone(),
        }
    }

    /// Whether the stream's application is left out of mixer control.
    pub fn excludes(&self, stream: &PlaybackStream) -> bool {
        kestrel_core::audio_identity_position(stream.application_id.as_deref(), &self.excluded_apps)
            .is_some()
    }

    pub fn validate(&self) -> Result<Self, AudioPolicyError> {
        if self.boost_percent > MAX_VOLUME_PERCENT {
            return Err(AudioPolicyError::BoostAboveCap {
                requested: self.boost_percent,
            });
        }
        if self.boost_percent < UNAMPLIFIED_AUDIO_VOLUME_PERCENT {
            return Err(AudioPolicyError::BoostBelowUnamplified {
                requested: self.boost_percent,
            });
        }
        if self.disconnect_volume_percent > UNAMPLIFIED_AUDIO_VOLUME_PERCENT {
            return Err(AudioPolicyError::DisconnectVolumeAboveUnamplified {
                requested: self.disconnect_volume_percent,
            });
        }
        Ok(self.clone())
    }

    pub fn with_boost_percent(mut self, boost_percent: u8) -> Self {
        self.boost_percent = boost_percent;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioAvailability {
    Unavailable,
    NoOutputDevices,
    NoActiveStreams,
    Ready,
}

/// Why the default output changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSwitchReason {
    /// The user picked or cycled to it.
    Manual,
    /// It is the highest-ranked connected output.
    Priority,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSwitchOutcome {
    pub output_id: u32,
    pub output_name: String,
    pub moved_streams: usize,
    pub failed_moves: usize,
    pub reason: AudioSwitchReason,
}

/// While followed, the highest-ranked connected device becomes default when
/// devices or the ranking change; a manual choice stands until then.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DevicePriority {
    pub ranked: Vec<String>,
    pub follow: bool,
}

impl DevicePriority {
    pub fn preferred<'a, T>(&self, devices: &'a [T], name: impl Fn(&T) -> &str) -> Option<&'a T> {
        self.ranked
            .iter()
            .find_map(|wanted| devices.iter().find(|device| name(device) == wanted))
    }
}

pub(crate) fn device_set_changed<'a>(
    previous: Option<impl Iterator<Item = &'a str>>,
    current: impl Iterator<Item = &'a str>,
) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    let mut previous: Vec<&str> = previous.collect();
    let mut current: Vec<&str> = current.collect();
    previous.sort_unstable();
    current.sort_unstable();
    previous != current
}

/// Ports a switch may choose, in server order. Unplugged ports are skipped
/// while any port is plugged in; a card without jack detection lists them all.
pub fn eligible_ports(ports: &[OutputPort]) -> Vec<&OutputPort> {
    let all_unavailable = ports
        .iter()
        .all(|port| port.availability == PortAvailability::Unavailable);
    ports
        .iter()
        .filter(|port| all_unavailable || port.availability != PortAvailability::Unavailable)
        .collect()
}

/// How many probes one command may make after a device swallows the exact
/// request.
const STEP_PROBES: u8 = 6;

/// The furthest one command widens a swallowed change from the level it
/// started at. A device step is normally a few points, so 20 points reaches
/// the next level of devices that round to 10 or 20 while a slow-reporting or
/// misbehaving device can never jump more than a fifth of the scale.
const MAX_PROBE_DISTANCE_PERCENT: u8 = 20;

/// The next larger probe toward the same direction, doubling the change so
/// far but never widening past [`MAX_PROBE_DISTANCE_PERCENT`] from `previous`
/// nor past the ceiling or below zero. `None` once no further level is
/// reachable.
fn next_probe_target(previous: u8, target: u8, ceiling: u8) -> Option<u8> {
    let ceiling = ceiling.min(MAX_VOLUME_PERCENT);
    let doubled = target.abs_diff(previous).saturating_mul(2);
    let next = if target > previous {
        previous
            .saturating_add(doubled)
            .min(previous.saturating_add(MAX_PROBE_DISTANCE_PERCENT))
            .min(ceiling.max(previous))
    } else {
        previous
            .saturating_sub(doubled)
            .max(previous.saturating_sub(MAX_PROBE_DISTANCE_PERCENT))
    };
    (next != previous && next != target).then_some(next)
}

/// The nearest level toward `requested` that a learned step implies, so a
/// swallowed change retries at a level the device is known to represent. The
/// retry never widens past the probe cap, the ceiling, or zero.
fn stepped_target(previous: u8, requested: u8, step: u8, ceiling: u8) -> u8 {
    if requested == previous {
        return requested;
    }
    let ceiling = ceiling.min(MAX_VOLUME_PERCENT);
    let step = step.clamp(1, MAX_PROBE_DISTANCE_PERCENT);
    let delta =
        (requested.abs_diff(previous).div_ceil(step) * step).min(MAX_PROBE_DISTANCE_PERCENT);
    if requested > previous {
        previous.saturating_add(delta).min(ceiling.max(previous))
    } else {
        previous.saturating_sub(delta)
    }
}

/// Writes one level change: the exact request first, then, only when the
/// device reports no movement, one retry at the level a learned step implies
/// or a doubling probe when no step is known. Every retry stays within
/// [`MAX_PROBE_DISTANCE_PERCENT`] of `previous` and within the ceiling.
///
/// Returns the level the server reports and, when a retry moved it, the
/// change the device actually applied.
fn write_level<B: AudioBackend>(
    backend: &mut B,
    previous: Option<u8>,
    requested: u8,
    step: Option<u8>,
    ceiling: u8,
    mut write: impl FnMut(&mut B, u8) -> Result<u8, AudioError>,
) -> Result<(u8, Option<u8>), AudioError> {
    let mut reported = write(backend, requested)?;
    let Some(previous) = previous else {
        return Ok((reported, None));
    };
    if reported != previous || requested == previous {
        return Ok((reported, None));
    }

    let ceiling = ceiling.min(MAX_VOLUME_PERCENT);
    // The exact request was swallowed, so only now widen it.
    let mut candidate = match step {
        Some(step) => stepped_target(previous, requested, step, ceiling),
        None => requested,
    };
    if candidate == previous {
        return Ok((reported, None));
    }
    if candidate == requested {
        candidate = match next_probe_target(previous, requested, ceiling) {
            Some(next) => next,
            None => return Ok((reported, None)),
        };
    }

    let mut probes = 0;
    while probes < STEP_PROBES {
        probes += 1;
        reported = write(backend, candidate)?;
        if reported != previous {
            return Ok((reported, Some(reported.abs_diff(previous))));
        }
        match next_probe_target(previous, candidate, ceiling) {
            Some(next) if next != requested => candidate = next,
            _ => break,
        }
    }
    Ok((reported, None))
}

/// The port after the active one in server order, wrapping around.
fn next_output_port<'a>(ports: &'a [OutputPort], active: Option<&str>) -> Option<&'a OutputPort> {
    let eligible = eligible_ports(ports);
    if eligible.len() < 2 {
        return None;
    }
    let index = active
        .and_then(|name| eligible.iter().position(|port| port.name == name))
        .map_or(0, |index| (index + 1) % eligible.len());
    Some(eligible[index])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioReconcileOutcome {
    pub lost_output_ids: Vec<u32>,
    pub rehomed_streams: usize,
    pub volume_resets: usize,
    pub failures: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSnapshot {
    pub availability: AudioAvailability,
    pub outputs: Vec<OutputDevice>,
    pub streams: Vec<PlaybackStream>,
    pub inactive_streams: usize,
    pub boost_ceiling_percent: u8,
    pub last_switch: Option<AudioSwitchOutcome>,
    pub last_reconcile: Option<AudioReconcileOutcome>,
    /// IDs of listed streams left out of mixer control by application.
    pub excluded_stream_ids: BTreeSet<u32>,
}

impl AudioSnapshot {
    fn unavailable(policy: &AudioPolicy) -> Self {
        Self {
            availability: AudioAvailability::Unavailable,
            outputs: Vec::new(),
            streams: Vec::new(),
            inactive_streams: 0,
            boost_ceiling_percent: policy.boost_percent,
            last_switch: None,
            last_reconcile: None,
            excluded_stream_ids: BTreeSet::new(),
        }
    }

    pub fn default_output(&self) -> Option<&OutputDevice> {
        self.outputs
            .iter()
            .find(|output| output.is_default)
            .or_else(|| self.outputs.first())
    }

    pub fn outputs_by_card(&self) -> Vec<(Option<String>, Vec<&OutputDevice>)> {
        let mut groups: Vec<(Option<String>, Vec<&OutputDevice>)> = Vec::new();
        for output in &self.outputs {
            let key = output.card_name.clone();
            match groups.iter_mut().find(|(label, _)| *label == key) {
                Some((_, devices)) => devices.push(output),
                None => groups.push((key, vec![output])),
            }
        }
        groups
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioCommand {
    SetStreamVolume { stream_id: u32, volume_percent: u8 },
    SetStreamMute { stream_id: u32, muted: bool },
    MoveStream { stream_id: u32, output_id: u32 },
    SetOutputVolume { output_id: u32, volume_percent: u8 },
    SetOutputMute { output_id: u32, muted: bool },
    SetDefaultOutput { output_id: u32 },
    SetOutputPort { output_id: u32, port: String },
    CycleOutput { direction: AudioCycleDirection },
    CycleOutputPort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioCommandError {
    VolumeOutOfRange { requested: u8, maximum: u8 },
    UnknownStream { stream_id: u32 },
    ReadOnlyStream { stream_id: u32 },
    ExcludedStream { stream_id: u32 },
    UnknownOutput { output_id: u32 },
    UnknownPort { output_id: u32, port: String },
    NoAlternateOutput,
    NoAlternatePort,
    Backend(AudioError),
    Refresh(AudioError),
}

impl fmt::Display for AudioCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VolumeOutOfRange { requested, maximum } => write!(
                formatter,
                "volume {requested}% is outside the configured 0..={maximum}% range"
            ),
            Self::UnknownStream { stream_id } => {
                write!(formatter, "stream {stream_id} is no longer available")
            }
            Self::ReadOnlyStream { stream_id } => {
                write!(
                    formatter,
                    "stream {stream_id} does not accept volume changes"
                )
            }
            Self::ExcludedStream { stream_id } => {
                write!(
                    formatter,
                    "stream {stream_id} belongs to an application left out of the mixer"
                )
            }
            Self::UnknownOutput { output_id } => {
                write!(formatter, "output {output_id} is no longer available")
            }
            Self::UnknownPort { output_id, port } => {
                write!(formatter, "port {port} is not on output {output_id}")
            }
            Self::NoAlternateOutput => {
                formatter.write_str("no other output device is available to switch to")
            }
            Self::NoAlternatePort => {
                formatter.write_str("no other port is available on the default output")
            }
            Self::Backend(error) | Self::Refresh(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for AudioCommandError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCommandFailure {
    pub error: AudioCommandError,
    pub capability: CapabilityReport,
    pub snapshot: AudioSnapshot,
}

pub type AudioCommandResult = Result<AudioSnapshot, Box<AudioCommandFailure>>;

pub struct AudioMixerService<B> {
    backend: B,
    policy: AudioPolicy,
    priority: DevicePriority,
    /// The ranking changed; apply it on the next refresh.
    priority_pending: bool,
    /// Pinned application identities, in display order.
    favorites: Vec<String>,
    /// Unfiltered discovery used for validation and reconciliation.
    discovered: Option<AudioDiscovery>,
    last_switch: Option<AudioSwitchOutcome>,
    last_reconcile: Option<AudioReconcileOutcome>,
    latest: AudioSnapshot,
    capability: CapabilityReport,
    /// Streams and outputs Kestrel muted because their level reached zero;
    /// raising the level unmutes only these.
    zero_muted_streams: BTreeSet<u32>,
    zero_muted_outputs: BTreeSet<u32>,
    /// The smallest change each stream and output proved the server applies,
    /// so a step below a device's own rounding still moves the level.
    stream_steps: BTreeMap<u32, u8>,
    output_steps: BTreeMap<u32, u8>,
}

impl<B: AudioBackend> AudioMixerService<B> {
    pub fn new(backend: B) -> Self {
        Self::with_policy(backend, AudioPolicy::default())
            .expect("the built-in audio policy is valid")
    }

    pub fn with_policy(backend: B, policy: AudioPolicy) -> Result<Self, AudioPolicyError> {
        let policy = policy.validate()?;
        let latest = AudioSnapshot::unavailable(&policy);
        Ok(Self {
            backend,
            policy,
            priority: DevicePriority::default(),
            priority_pending: false,
            favorites: Vec::new(),
            discovered: None,
            last_switch: None,
            last_reconcile: None,
            latest,
            capability: CapabilityReport::new(
                kestrel_platform::audio::FEATURE_ID,
                CapabilityStatus::Unsupported {
                    reason: "Audio discovery has not started.".to_string(),
                },
                "Audio mixer has not been started.",
            ),
            zero_muted_streams: BTreeSet::new(),
            zero_muted_outputs: BTreeSet::new(),
            stream_steps: BTreeMap::new(),
            output_steps: BTreeMap::new(),
        })
    }

    pub fn latest(&self) -> &AudioSnapshot {
        &self.latest
    }

    pub fn capability(&self) -> &CapabilityReport {
        &self.capability
    }

    pub fn policy(&self) -> AudioPolicy {
        self.policy.clone()
    }

    pub fn set_policy(&mut self, policy: AudioPolicy) -> Result<(), AudioPolicyError> {
        self.policy = policy.validate()?;
        match self.discovered.as_ref() {
            Some(discovery) => {
                let latest = self.present(discovery);
                self.latest = latest;
            }
            None => self.latest.boost_ceiling_percent = self.policy.boost_percent,
        }
        Ok(())
    }

    /// Applies a changed ranking on the next refresh when following.
    pub fn set_priority(&mut self, priority: DevicePriority) {
        if priority != self.priority {
            self.priority_pending = priority.follow;
            self.priority = priority;
        }
    }

    /// Lists pinned applications first.
    pub fn set_favorites(&mut self, favorites: Vec<String>) {
        self.favorites = favorites;
        if let Some(discovery) = self.discovered.as_ref() {
            let latest = self.present(discovery);
            self.latest = latest;
        }
    }

    pub fn refresh(&mut self) -> Result<&AudioSnapshot, AudioError> {
        let mut discovery = match self.backend.discover() {
            Ok(discovery) => discovery,
            Err(error) => {
                self.capability = capability_for_error(&error);
                self.discovered = None;
                self.last_reconcile = None;
                self.zero_muted_streams.clear();
                self.zero_muted_outputs.clear();
                self.latest = AudioSnapshot::unavailable(&self.policy);
                return Err(error);
            }
        };

        let lost = self.lost_output_ids(&discovery);
        if !lost.is_empty() {
            let outcome = self.reconcile_lost_outputs(&lost, &discovery);
            self.last_reconcile = Some(outcome);
            // Refresh after reconciliation to avoid stale routing in the snapshot.
            if let Ok(rediscovered) = self.backend.discover() {
                discovery = rediscovered;
            } else {
                if let Some(reconcile) = self.last_reconcile.as_mut() {
                    reconcile.failures += 1;
                }
            }
        }

        let devices_changed = device_set_changed(
            self.discovered
                .as_ref()
                .map(|previous| previous.outputs.iter().map(|output| output.name.as_str())),
            discovery.outputs.iter().map(|output| output.name.as_str()),
        );
        if self.priority.follow && (devices_changed || self.priority_pending) {
            self.priority_pending = false;
            let target = self
                .priority
                .preferred(&discovery.outputs, |output| output.name.as_str())
                .filter(|output| !output.is_default)
                .map(|output| output.id);
            if let Some(target) = target {
                // Switching reads the current discovery for names and streams.
                self.discovered = Some(discovery.clone());
                self.switch_default_output(target, AudioSwitchReason::Priority);
                if let Ok(rediscovered) = self.backend.discover() {
                    discovery = rediscovered;
                }
            }
        }

        self.capability = capability_for(&discovery);
        // A mute lifted elsewhere, or a device that left, ends Kestrel's claim.
        self.zero_muted_streams.retain(|id| {
            discovery
                .streams
                .iter()
                .any(|stream| stream.id == *id && stream.muted)
        });
        self.zero_muted_outputs.retain(|id| {
            discovery
                .outputs
                .iter()
                .any(|output| output.id == *id && output.muted)
        });
        // A device that left ends what Kestrel learned about its step.
        self.stream_steps
            .retain(|id, _| discovery.streams.iter().any(|stream| stream.id == *id));
        self.output_steps
            .retain(|id, _| discovery.outputs.iter().any(|output| output.id == *id));
        self.latest = self.present(&discovery);
        self.discovered = Some(discovery);
        Ok(&self.latest)
    }

    pub fn execute(&mut self, command: AudioCommand) -> AudioCommandResult {
        let mutation = self.validate(&command).and_then(|()| self.mutate(command));

        let refresh = self.refresh().cloned();
        match (mutation, refresh) {
            (Ok(()), Ok(snapshot)) => Ok(snapshot),
            (Err(error), _) => Err(self.failure(error)),
            (Ok(()), Err(error)) => Err(self.failure(AudioCommandError::Refresh(error))),
        }
    }

    fn mutate(&mut self, command: AudioCommand) -> Result<(), AudioCommandError> {
        match command {
            AudioCommand::SetStreamVolume {
                stream_id,
                volume_percent,
            } => {
                let muted = self.stream(stream_id).is_ok_and(|stream| stream.muted);
                let reported = self.set_stream_level(stream_id, volume_percent)?;
                if reported == 0 && !muted {
                    self.backend
                        .set_stream_mute(stream_id, true)
                        .map_err(AudioCommandError::Backend)?;
                    self.zero_muted_streams.insert(stream_id);
                } else if reported > 0 && self.zero_muted_streams.remove(&stream_id) {
                    self.backend
                        .set_stream_mute(stream_id, false)
                        .map_err(AudioCommandError::Backend)?;
                }
                Ok(())
            }
            AudioCommand::SetStreamMute { stream_id, muted } => {
                self.zero_muted_streams.remove(&stream_id);
                self.backend
                    .set_stream_mute(stream_id, muted)
                    .map_err(AudioCommandError::Backend)
            }
            AudioCommand::MoveStream {
                stream_id,
                output_id,
            } => self
                .backend
                .move_stream(stream_id, output_id)
                .map_err(AudioCommandError::Backend),
            AudioCommand::SetOutputVolume {
                output_id,
                volume_percent,
            } => {
                let muted = self.output(output_id).is_ok_and(|output| output.muted);
                let reported = self.set_output_level(output_id, volume_percent)?;
                if reported == 0 && !muted {
                    self.backend
                        .set_output_mute(output_id, true)
                        .map_err(AudioCommandError::Backend)?;
                    self.zero_muted_outputs.insert(output_id);
                } else if reported > 0 && self.zero_muted_outputs.remove(&output_id) {
                    self.backend
                        .set_output_mute(output_id, false)
                        .map_err(AudioCommandError::Backend)?;
                }
                Ok(())
            }
            AudioCommand::SetOutputMute { output_id, muted } => {
                self.zero_muted_outputs.remove(&output_id);
                self.backend
                    .set_output_mute(output_id, muted)
                    .map_err(AudioCommandError::Backend)
            }
            AudioCommand::SetDefaultOutput { output_id } => {
                self.switch_default_output(output_id, AudioSwitchReason::Manual);
                Ok(())
            }
            AudioCommand::SetOutputPort { output_id, port } => self
                .backend
                .set_output_port(output_id, &port)
                .map_err(AudioCommandError::Backend),
            AudioCommand::CycleOutput { direction } => {
                let target = self.cycle_target(direction)?;
                self.switch_default_output(target, AudioSwitchReason::Manual);
                Ok(())
            }
            AudioCommand::CycleOutputPort => {
                let (output_id, port) = self.cycle_port_target()?;
                self.backend
                    .set_output_port(output_id, &port)
                    .map_err(AudioCommandError::Backend)
            }
        }
    }

    fn switch_default_output(&mut self, output_id: u32, reason: AudioSwitchReason) {
        let Some(output_name) = self.discovered.as_ref().and_then(|discovery| {
            discovery
                .outputs
                .iter()
                .find(|output| output.id == output_id)
                .map(|output| output.name.clone())
        }) else {
            return;
        };

        if self.backend.set_default_output(&output_name).is_err() {
            return;
        }

        let mut outcome = AudioSwitchOutcome {
            output_id,
            output_name,
            moved_streams: 0,
            failed_moves: 0,
            reason,
        };
        if self.policy.output_switch == AudioOutputSwitch::AllStreams {
            let stream_ids = self
                .discovered
                .as_ref()
                .map(|discovery| {
                    discovery
                        .streams
                        .iter()
                        .filter(|stream| {
                            !stream.corked
                                && stream.output_id != output_id
                                && !self.policy.excludes(stream)
                        })
                        .map(|stream| stream.id)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for stream_id in stream_ids {
                match self.backend.move_stream(stream_id, output_id) {
                    Ok(()) => outcome.moved_streams += 1,
                    Err(_) => outcome.failed_moves += 1,
                }
            }
        }
        self.last_switch = Some(outcome);
    }

    fn cycle_target(&self, direction: AudioCycleDirection) -> Result<u32, AudioCommandError> {
        let Some(discovery) = self.discovered.as_ref() else {
            return Err(AudioCommandError::NoAlternateOutput);
        };
        if discovery.outputs.len() < 2 {
            return Err(AudioCommandError::NoAlternateOutput);
        }
        let current = discovery
            .outputs
            .iter()
            .position(|output| output.is_default)
            .unwrap_or(0);
        let next = match direction {
            AudioCycleDirection::Next => (current + 1) % discovery.outputs.len(),
            AudioCycleDirection::Previous => {
                (current + discovery.outputs.len() - 1) % discovery.outputs.len()
            }
        };
        Ok(discovery.outputs[next].id)
    }

    /// The default output's next port, with the output ID it belongs to.
    fn cycle_port_target(&self) -> Result<(u32, String), AudioCommandError> {
        let output = self
            .discovered
            .as_ref()
            .and_then(|discovery| discovery.outputs.iter().find(|output| output.is_default))
            .ok_or(AudioCommandError::NoAlternatePort)?;
        let port = next_output_port(&output.ports, output.active_port.as_deref())
            .ok_or(AudioCommandError::NoAlternatePort)?;
        Ok((output.id, port.name.clone()))
    }

    fn lost_output_ids(&self, discovery: &AudioDiscovery) -> Vec<u32> {
        let Some(previous) = self.discovered.as_ref() else {
            return Vec::new();
        };
        let mut lost = previous
            .outputs
            .iter()
            .filter(|output| {
                !discovery
                    .outputs
                    .iter()
                    .any(|remaining| remaining.id == output.id)
            })
            .map(|output| output.id)
            .collect::<Vec<_>>();
        lost.sort_unstable();
        lost
    }

    fn reconcile_lost_outputs(
        &mut self,
        lost: &[u32],
        discovery: &AudioDiscovery,
    ) -> AudioReconcileOutcome {
        let mut outcome = AudioReconcileOutcome {
            lost_output_ids: lost.to_vec(),
            rehomed_streams: 0,
            volume_resets: 0,
            failures: 0,
        };
        let target = discovery
            .outputs
            .iter()
            .find(|output| output.is_default)
            .or_else(|| discovery.outputs.first())
            .map(|output| output.id);
        let affected = discovery
            .streams
            .iter()
            .filter(|stream| lost.contains(&stream.output_id) && !self.policy.excludes(stream))
            .map(|stream| stream.id)
            .collect::<Vec<_>>();

        for stream_id in affected {
            if let Some(target) = target {
                match self.backend.move_stream(stream_id, target) {
                    Ok(()) => outcome.rehomed_streams += 1,
                    Err(_) => outcome.failures += 1,
                }
            }
            if self.policy.disconnect_policy == AudioDisconnectPolicy::ResetVolume {
                match self.backend.set_stream_volume(
                    stream_id,
                    self.policy.disconnect_volume_percent,
                    self.policy.boost_percent,
                ) {
                    Ok(_) => outcome.volume_resets += 1,
                    Err(_) => outcome.failures += 1,
                }
            }
        }
        outcome
    }

    /// Writes a stream level and returns the level the server reports, while
    /// remembering the change the device proved it applies.
    fn set_stream_level(
        &mut self,
        stream_id: u32,
        volume_percent: u8,
    ) -> Result<u8, AudioCommandError> {
        let previous = self
            .stream(stream_id)
            .ok()
            .and_then(|stream| stream.volume_percent);
        let step = self.stream_steps.get(&stream_id).copied();
        let ceiling = self.policy.boost_percent;
        let (reported, learned) = write_level(
            &mut self.backend,
            previous,
            volume_percent,
            step,
            ceiling,
            |backend, target| backend.set_stream_volume(stream_id, target, ceiling),
        )
        .map_err(AudioCommandError::Backend)?;
        if let Some(learned) = learned {
            self.stream_steps.insert(stream_id, learned);
        }
        Ok(reported)
    }

    /// The output counterpart of [`Self::set_stream_level`].
    fn set_output_level(
        &mut self,
        output_id: u32,
        volume_percent: u8,
    ) -> Result<u8, AudioCommandError> {
        let previous = self
            .output(output_id)
            .ok()
            .map(|output| output.volume_percent);
        let step = self.output_steps.get(&output_id).copied();
        let ceiling = self.policy.boost_percent;
        let (reported, learned) = write_level(
            &mut self.backend,
            previous,
            volume_percent,
            step,
            ceiling,
            |backend, target| backend.set_output_volume(output_id, target, ceiling),
        )
        .map_err(AudioCommandError::Backend)?;
        if let Some(learned) = learned {
            self.output_steps.insert(output_id, learned);
        }
        Ok(reported)
    }

    fn validate(&self, command: &AudioCommand) -> Result<(), AudioCommandError> {
        match command {
            AudioCommand::SetStreamVolume {
                stream_id,
                volume_percent,
            } => {
                let stream = self.controllable_stream(*stream_id)?;
                self.check_volume(*volume_percent)?;
                if !stream.volume_writable {
                    return Err(AudioCommandError::ReadOnlyStream {
                        stream_id: *stream_id,
                    });
                }
            }
            AudioCommand::SetStreamMute { stream_id, .. } => {
                self.controllable_stream(*stream_id)?;
            }
            AudioCommand::MoveStream {
                stream_id,
                output_id,
            } => {
                self.controllable_stream(*stream_id)?;
                self.output(*output_id)?;
            }
            AudioCommand::SetOutputVolume {
                output_id,
                volume_percent,
            } => {
                self.check_volume(*volume_percent)?;
                self.output(*output_id)?;
            }
            AudioCommand::SetOutputMute { output_id, .. } => {
                self.output(*output_id)?;
            }
            AudioCommand::SetDefaultOutput { output_id } => {
                self.output(*output_id)?;
            }
            AudioCommand::SetOutputPort { output_id, port } => {
                let output = self.output(*output_id)?;
                if !output.ports.iter().any(|candidate| candidate.name == *port) {
                    return Err(AudioCommandError::UnknownPort {
                        output_id: *output_id,
                        port: port.clone(),
                    });
                }
            }
            AudioCommand::CycleOutput { direction } => {
                self.cycle_target(*direction)?;
            }
            AudioCommand::CycleOutputPort => {
                self.cycle_port_target()?;
            }
        }
        Ok(())
    }

    fn check_volume(&self, volume_percent: u8) -> Result<(), AudioCommandError> {
        if volume_percent > self.policy.boost_percent {
            return Err(AudioCommandError::VolumeOutOfRange {
                requested: volume_percent,
                maximum: self.policy.boost_percent,
            });
        }
        Ok(())
    }

    fn stream(&self, stream_id: u32) -> Result<&PlaybackStream, AudioCommandError> {
        self.discovered
            .as_ref()
            .and_then(|discovery| {
                discovery
                    .streams
                    .iter()
                    .find(|stream| stream.id == stream_id)
            })
            .ok_or(AudioCommandError::UnknownStream { stream_id })
    }

    /// A stream that exists and whose application is not left out of the mixer.
    fn controllable_stream(&self, stream_id: u32) -> Result<&PlaybackStream, AudioCommandError> {
        let stream = self.stream(stream_id)?;
        if self.policy.excludes(stream) {
            return Err(AudioCommandError::ExcludedStream { stream_id });
        }
        Ok(stream)
    }

    fn output(&self, output_id: u32) -> Result<&OutputDevice, AudioCommandError> {
        self.discovered
            .as_ref()
            .and_then(|discovery| {
                discovery
                    .outputs
                    .iter()
                    .find(|output| output.id == output_id)
            })
            .ok_or(AudioCommandError::UnknownOutput { output_id })
    }

    fn present(&self, discovery: &AudioDiscovery) -> AudioSnapshot {
        let active_count = discovery
            .streams
            .iter()
            .filter(|stream| !stream.corked)
            .count();
        let mut streams = if self.policy.include_inactive_streams {
            discovery.streams.clone()
        } else {
            discovery
                .streams
                .iter()
                .filter(|stream| !stream.corked)
                .cloned()
                .collect()
        };
        // Pinned applications first, in their order; the rest keep server order.
        streams.sort_by_key(|stream| {
            kestrel_core::audio_identity_position(stream.application_id.as_deref(), &self.favorites)
                .unwrap_or(usize::MAX)
        });
        let excluded_stream_ids = streams
            .iter()
            .filter(|stream| self.policy.excludes(stream))
            .map(|stream| stream.id)
            .collect();
        let availability = if discovery.outputs.is_empty() {
            AudioAvailability::NoOutputDevices
        } else if active_count == 0 {
            AudioAvailability::NoActiveStreams
        } else {
            AudioAvailability::Ready
        };
        AudioSnapshot {
            availability,
            outputs: discovery.outputs.clone(),
            streams,
            inactive_streams: discovery.streams.len() - active_count,
            boost_ceiling_percent: self.policy.boost_percent,
            last_switch: self.last_switch.clone(),
            last_reconcile: self.last_reconcile.clone(),
            excluded_stream_ids,
        }
    }

    fn failure(&self, error: AudioCommandError) -> Box<AudioCommandFailure> {
        Box::new(AudioCommandFailure {
            error,
            capability: self.capability.clone(),
            snapshot: self.latest.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::VecDeque, rc::Rc};

    use kestrel_core::{AudioDisconnectPolicy, AudioOutputSwitch};
    use kestrel_platform::audio::{
        AudioBackend, AudioDiscovery, AudioError, AudioErrorKind, FEATURE_ID, OutputDevice,
        OutputKind, OutputPort, PlaybackStream, PortAvailability,
    };

    use super::{
        AudioAvailability, AudioCommand, AudioCommandError, AudioCycleDirection, AudioMixerService,
        AudioPolicy, AudioPolicyError, MAX_VOLUME_PERCENT, next_output_port, next_probe_target,
        stepped_target, write_level,
    };

    #[derive(Default)]
    struct FakeLog {
        volume_calls: Vec<(u32, u8)>,
        mute_calls: Vec<(u32, bool)>,
        move_calls: Vec<(u32, u32)>,
        output_volume_calls: Vec<(u32, u8)>,
        output_mute_calls: Vec<(u32, bool)>,
        default_calls: Vec<String>,
        port_calls: Vec<(u32, String)>,
    }

    struct FakeBackend {
        discoveries: VecDeque<Result<AudioDiscovery, AudioError>>,
        mutation_error: Option<AudioError>,
        log: Rc<RefCell<FakeLog>>,
    }

    fn fake(
        discoveries: impl IntoIterator<Item = Result<AudioDiscovery, AudioError>>,
    ) -> (FakeBackend, Rc<RefCell<FakeLog>>) {
        let log = Rc::new(RefCell::new(FakeLog::default()));
        (
            FakeBackend {
                discoveries: discoveries.into_iter().collect(),
                mutation_error: None,
                log: Rc::clone(&log),
            },
            log,
        )
    }

    impl AudioBackend for FakeBackend {
        fn discover(&mut self) -> Result<AudioDiscovery, AudioError> {
            self.discoveries
                .pop_front()
                .expect("fake discovery must be available")
        }

        fn set_stream_volume(
            &mut self,
            stream_id: u32,
            volume_percent: u8,
            _ceiling_percent: u8,
        ) -> Result<u8, AudioError> {
            self.log
                .borrow_mut()
                .volume_calls
                .push((stream_id, volume_percent));
            self.mutation_error.clone().map_or(Ok(volume_percent), Err)
        }

        fn set_stream_mute(&mut self, stream_id: u32, muted: bool) -> Result<(), AudioError> {
            self.log.borrow_mut().mute_calls.push((stream_id, muted));
            self.mutation_error.clone().map_or(Ok(()), Err)
        }

        fn move_stream(&mut self, stream_id: u32, output_id: u32) -> Result<(), AudioError> {
            self.log
                .borrow_mut()
                .move_calls
                .push((stream_id, output_id));
            self.mutation_error.clone().map_or(Ok(()), Err)
        }

        fn set_output_volume(
            &mut self,
            output_id: u32,
            volume_percent: u8,
            _ceiling_percent: u8,
        ) -> Result<u8, AudioError> {
            self.log
                .borrow_mut()
                .output_volume_calls
                .push((output_id, volume_percent));
            self.mutation_error.clone().map_or(Ok(volume_percent), Err)
        }

        fn set_output_mute(&mut self, output_id: u32, muted: bool) -> Result<(), AudioError> {
            self.log
                .borrow_mut()
                .output_mute_calls
                .push((output_id, muted));
            self.mutation_error.clone().map_or(Ok(()), Err)
        }

        fn set_default_output(&mut self, output_name: &str) -> Result<(), AudioError> {
            self.log
                .borrow_mut()
                .default_calls
                .push(output_name.to_owned());
            self.mutation_error.clone().map_or(Ok(()), Err)
        }

        fn set_output_port(&mut self, output_id: u32, port_name: &str) -> Result<(), AudioError> {
            self.log
                .borrow_mut()
                .port_calls
                .push((output_id, port_name.to_owned()));
            self.mutation_error.clone().map_or(Ok(()), Err)
        }
    }

    /// A device that only accepts levels in 5% steps and reports the level it
    /// actually applied.
    struct RoundingBackend {
        streams: Vec<PlaybackStream>,
        outputs: Vec<OutputDevice>,
        log: Rc<RefCell<FakeLog>>,
        failure: Option<AudioError>,
        /// A device that reports the level it already had for every write.
        stuck: bool,
    }

    impl RoundingBackend {
        fn new(stream_volume: u8, output_volume: u8) -> (Self, Rc<RefCell<FakeLog>>) {
            let log = Rc::new(RefCell::new(FakeLog::default()));
            (
                Self {
                    streams: vec![stream(7, 3, stream_volume)],
                    outputs: vec![output(3, true, output_volume)],
                    log: Rc::clone(&log),
                    failure: None,
                    stuck: false,
                },
                log,
            )
        }

        /// A device that never moves, however large the write.
        fn never_moves(stream_volume: u8, output_volume: u8) -> (Self, Rc<RefCell<FakeLog>>) {
            let (mut backend, log) = Self::new(stream_volume, output_volume);
            backend.stuck = true;
            (backend, log)
        }

        /// Rounds to the nearest multiple of the device's 5% step.
        fn quantise(percent: u8) -> u8 {
            (percent + 2) / 5 * 5
        }
    }

    impl AudioBackend for RoundingBackend {
        fn discover(&mut self) -> Result<AudioDiscovery, AudioError> {
            discovery(self.outputs.clone(), self.streams.clone())
        }

        fn set_stream_volume(
            &mut self,
            stream_id: u32,
            volume_percent: u8,
            _ceiling_percent: u8,
        ) -> Result<u8, AudioError> {
            self.log
                .borrow_mut()
                .volume_calls
                .push((stream_id, volume_percent));
            if let Some(error) = self.failure.clone() {
                return Err(error);
            }
            let applied = Self::quantise(volume_percent);
            let stream = self
                .streams
                .iter_mut()
                .find(|stream| stream.id == stream_id)
                .ok_or_else(|| AudioError {
                    kind: AudioErrorKind::Rejected,
                    message: format!("stream {stream_id} is gone"),
                })?;
            if self.stuck {
                return Ok(stream.volume_percent.unwrap_or(0));
            }
            stream.volume_percent = Some(applied);
            Ok(applied)
        }

        fn set_stream_mute(&mut self, stream_id: u32, muted: bool) -> Result<(), AudioError> {
            self.log.borrow_mut().mute_calls.push((stream_id, muted));
            if let Some(stream) = self
                .streams
                .iter_mut()
                .find(|stream| stream.id == stream_id)
            {
                stream.muted = muted;
            }
            Ok(())
        }

        fn move_stream(&mut self, stream_id: u32, output_id: u32) -> Result<(), AudioError> {
            if let Some(stream) = self
                .streams
                .iter_mut()
                .find(|stream| stream.id == stream_id)
            {
                stream.output_id = output_id;
            }
            Ok(())
        }

        fn set_output_volume(
            &mut self,
            output_id: u32,
            volume_percent: u8,
            _ceiling_percent: u8,
        ) -> Result<u8, AudioError> {
            self.log
                .borrow_mut()
                .output_volume_calls
                .push((output_id, volume_percent));
            if let Some(error) = self.failure.clone() {
                return Err(error);
            }
            let applied = Self::quantise(volume_percent);
            let output = self
                .outputs
                .iter_mut()
                .find(|output| output.id == output_id)
                .ok_or_else(|| AudioError {
                    kind: AudioErrorKind::Rejected,
                    message: format!("output {output_id} is gone"),
                })?;
            if self.stuck {
                return Ok(output.volume_percent);
            }
            output.volume_percent = applied;
            Ok(applied)
        }

        fn set_output_mute(&mut self, output_id: u32, muted: bool) -> Result<(), AudioError> {
            self.log
                .borrow_mut()
                .output_mute_calls
                .push((output_id, muted));
            if let Some(output) = self
                .outputs
                .iter_mut()
                .find(|output| output.id == output_id)
            {
                output.muted = muted;
            }
            Ok(())
        }

        fn set_default_output(&mut self, output_name: &str) -> Result<(), AudioError> {
            for output in &mut self.outputs {
                output.is_default = output.name == output_name;
            }
            Ok(())
        }

        fn set_output_port(&mut self, _output_id: u32, _port_name: &str) -> Result<(), AudioError> {
            Ok(())
        }
    }

    fn output(id: u32, is_default: bool, volume_percent: u8) -> OutputDevice {
        OutputDevice {
            id,
            name: format!("output-{id}"),
            description: format!("Output {id}"),
            volume_percent,
            muted: false,
            is_default,
            card_name: Some("Built-in Audio".to_string()),
            port_description: Some("Speakers".to_string()),
            ports: vec![
                OutputPort {
                    name: "analog-output-speaker".to_string(),
                    description: "Speakers".to_string(),
                    availability: PortAvailability::Available,
                },
                OutputPort {
                    name: "analog-output-headphones".to_string(),
                    description: "Headphones".to_string(),
                    availability: PortAvailability::Unavailable,
                },
            ],
            active_port: Some("analog-output-speaker".to_string()),
            kind: OutputKind::Unknown,
        }
    }

    fn port(name: &str, availability: PortAvailability) -> OutputPort {
        OutputPort {
            name: name.to_string(),
            description: name.to_string(),
            availability,
        }
    }

    fn ported_output(id: u32, ports: Vec<OutputPort>, active_port: &str) -> OutputDevice {
        OutputDevice {
            ports,
            active_port: Some(active_port.to_string()),
            ..output(id, true, 50)
        }
    }

    fn stream(id: u32, output_id: u32, volume_percent: u8) -> PlaybackStream {
        PlaybackStream {
            id,
            name: "Playback".to_string(),
            application_name: Some("Player".to_string()),
            application_id: Some("player".to_string()),
            media_name: None,
            output_id,
            volume_percent: Some(volume_percent),
            volume_writable: true,
            muted: false,
            corked: false,
        }
    }

    fn corked_stream(id: u32, output_id: u32) -> PlaybackStream {
        PlaybackStream {
            corked: true,
            ..stream(id, output_id, 50)
        }
    }

    fn discovery(
        outputs: Vec<OutputDevice>,
        streams: Vec<PlaybackStream>,
    ) -> Result<AudioDiscovery, AudioError> {
        Ok(AudioDiscovery {
            server: kestrel_platform::audio::AudioServer {
                server_name: Some("PulseAudio".to_string()),
                default_output_name: Some(
                    outputs
                        .iter()
                        .find(|output| output.is_default)
                        .map(|output| output.name.clone())
                        .unwrap_or_else(|| "output-1".to_string()),
                ),
            },
            outputs,
            streams,
        })
    }

    fn standard(volume_percent: u8) -> Result<AudioDiscovery, AudioError> {
        discovery(
            vec![output(3, true, 50)],
            vec![stream(7, 3, volume_percent)],
        )
    }

    #[test]
    fn refresh_represents_no_active_streams_explicitly() {
        let (backend, log) = fake([discovery(vec![output(3, true, 50)], Vec::new())]);
        let mut service = AudioMixerService::new(backend);

        let snapshot = service.refresh().expect("discovery succeeds");

        assert_eq!(snapshot.availability, AudioAvailability::NoActiveStreams);
        assert!(snapshot.streams.is_empty());
        assert_eq!(
            snapshot.boost_ceiling_percent,
            AudioPolicy::default().boost_percent
        );
        assert!(log.borrow().volume_calls.is_empty());
    }

    #[test]
    fn successful_mutation_returns_refreshed_state() {
        let (backend, log) = fake([standard(20), standard(70)]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let snapshot = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 70,
            })
            .expect("mutation succeeds");

        assert_eq!(snapshot.streams[0].volume_percent, Some(70));
        assert_eq!(log.borrow().volume_calls, vec![(7, 70)]);
    }

    #[test]
    fn rejected_mutation_still_returns_refreshed_state_and_capability() {
        let error = AudioError {
            kind: AudioErrorKind::Rejected,
            message: "rejected".to_string(),
        };
        let (mut backend, _log) = fake([standard(20), standard(20)]);
        backend.mutation_error = Some(error.clone());
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let failure = service
            .execute(AudioCommand::SetStreamMute {
                stream_id: 7,
                muted: true,
            })
            .expect_err("mutation is rejected");

        assert_eq!(failure.error, AudioCommandError::Backend(error));
        assert_eq!(failure.snapshot.streams[0].volume_percent, Some(20));
        assert_eq!(failure.capability.feature_id, FEATURE_ID);
    }

    #[test]
    fn boost_within_the_policy_ceiling_reaches_the_backend() {
        let (backend, log) = fake([standard(100), standard(130)]);
        let mut service =
            AudioMixerService::with_policy(backend, AudioPolicy::default().with_boost_percent(130))
                .expect("policy is valid");
        service.refresh().expect("initial discovery");

        let snapshot = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 130,
            })
            .expect("boosted volume is accepted");

        assert_eq!(snapshot.streams[0].volume_percent, Some(130));
        assert_eq!(log.borrow().volume_calls, vec![(7, 130)]);
    }

    #[test]
    fn volume_above_the_policy_ceiling_is_rejected_without_mutation() {
        let (backend, log) = fake([standard(20), standard(20)]);
        let mut service =
            AudioMixerService::with_policy(backend, AudioPolicy::default().with_boost_percent(120))
                .expect("policy is valid");
        service.refresh().expect("initial discovery");

        let failure = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 121,
            })
            .expect_err("above the configured ceiling is rejected");

        assert_eq!(
            failure.error,
            AudioCommandError::VolumeOutOfRange {
                requested: 121,
                maximum: 120
            }
        );
        assert_eq!(failure.snapshot.boost_ceiling_percent, 120);
        assert_eq!(failure.snapshot.streams[0].volume_percent, Some(20));
        assert!(
            log.borrow().volume_calls.is_empty(),
            "a rejected request must not reach the backend"
        );
    }

    #[test]
    fn policy_rejects_invalid_boost_boundaries() {
        for (label, requested, expected) in [
            (
                "above hard cap",
                MAX_VOLUME_PERCENT + 1,
                AudioPolicyError::BoostAboveCap {
                    requested: MAX_VOLUME_PERCENT + 1,
                },
            ),
            (
                "below unamplified volume",
                99,
                AudioPolicyError::BoostBelowUnamplified { requested: 99 },
            ),
        ] {
            let (backend, _log) = fake([standard(20)]);
            let result = AudioMixerService::with_policy(
                backend,
                AudioPolicy::default().with_boost_percent(requested),
            );
            assert_eq!(result.err(), Some(expected), "{label}");
        }
    }

    #[test]
    fn output_loss_rehomes_streams_without_failing_the_refresh() {
        let before = discovery(
            vec![output(3, true, 50), output(4, false, 50)],
            vec![stream(7, 4, 80)],
        );
        let stale = discovery(vec![output(3, true, 50)], vec![stream(7, 4, 80)]);
        let repaired = discovery(vec![output(3, true, 50)], vec![stream(7, 3, 80)]);
        let (backend, log) = fake([before, stale, repaired]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let snapshot = service.refresh().expect("device loss is not a failure");

        assert_eq!(snapshot.streams[0].output_id, 3, "no stale routing remains");
        assert_eq!(
            snapshot.last_reconcile,
            Some(super::AudioReconcileOutcome {
                lost_output_ids: vec![4],
                rehomed_streams: 1,
                volume_resets: 0,
                failures: 0,
            })
        );
        assert_eq!(snapshot.outputs.len(), 1);
        assert_eq!(log.borrow().move_calls, vec![(7, 3)]);
        assert!(log.borrow().volume_calls.is_empty());
    }

    #[test]
    fn disconnect_policies_rehome_streams_with_or_without_volume_reset() {
        for (label, policy, repaired_volume, expected_resets, expected_volume_calls) in [
            (
                "reset volume",
                AudioPolicy {
                    disconnect_policy: AudioDisconnectPolicy::ResetVolume,
                    disconnect_volume_percent: 60,
                    ..AudioPolicy::default()
                },
                60,
                1,
                vec![(7, 60)],
            ),
            ("preserve volume", AudioPolicy::default(), 80, 0, Vec::new()),
        ] {
            let before = discovery(
                vec![output(3, true, 50), output(4, false, 50)],
                vec![stream(7, 4, 80)],
            );
            let stale = discovery(vec![output(3, true, 50)], vec![stream(7, 4, 80)]);
            let repaired = discovery(
                vec![output(3, true, 50)],
                vec![stream(7, 3, repaired_volume)],
            );
            let (backend, log) = fake([before, stale, repaired]);
            let mut service =
                AudioMixerService::with_policy(backend, policy).expect("policy is valid");
            service.refresh().expect("initial discovery");

            let snapshot = service.refresh().expect("device loss is reconciled");
            let reconcile = snapshot.last_reconcile.clone().expect("loss recorded");
            assert_eq!(reconcile.volume_resets, expected_resets, "{label}");
            assert_eq!(reconcile.rehomed_streams, 1, "{label}");
            assert_eq!(log.borrow().volume_calls, expected_volume_calls, "{label}");
            assert_eq!(log.borrow().move_calls, vec![(7, 3)], "{label}");
        }
    }

    #[test]
    fn inactive_streams_are_hidden_from_the_snapshot_but_still_commandable() {
        let with_idle = discovery(
            vec![output(3, true, 50)],
            vec![stream(7, 3, 50), corked_stream(8, 3)],
        );
        let (backend, log) = fake([with_idle.clone(), with_idle.clone(), with_idle]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let snapshot = service.latest();
        assert_eq!(
            snapshot
                .streams
                .iter()
                .map(|stream| stream.id)
                .collect::<Vec<_>>(),
            vec![7]
        );
        assert_eq!(snapshot.inactive_streams, 1);
        assert_eq!(snapshot.availability, AudioAvailability::Ready);

        service
            .execute(AudioCommand::SetStreamMute {
                stream_id: 8,
                muted: true,
            })
            .expect("hidden streams stay addressable by ID");

        assert_eq!(log.borrow().mute_calls, vec![(8, true)]);
    }

    #[test]
    fn include_inactive_policy_lists_corked_streams() {
        let with_idle = discovery(
            vec![output(3, true, 50)],
            vec![stream(7, 3, 50), corked_stream(8, 3)],
        );
        let (backend, _log) = fake([with_idle]);
        let policy = AudioPolicy {
            include_inactive_streams: true,
            ..AudioPolicy::default()
        };
        let mut service = AudioMixerService::with_policy(backend, policy).expect("policy is valid");

        let snapshot = service.refresh().expect("discovery succeeds");

        assert_eq!(
            snapshot
                .streams
                .iter()
                .map(|stream| stream.id)
                .collect::<Vec<_>>(),
            vec![7, 8]
        );
        assert_eq!(snapshot.inactive_streams, 1);
    }

    #[test]
    fn output_volume_and_mute_require_a_discovered_output() {
        let (backend, log) = fake([standard(50), standard(50), standard(50)]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let failure = service
            .execute(AudioCommand::SetOutputVolume {
                output_id: 99,
                volume_percent: 50,
            })
            .expect_err("unknown output is rejected");
        assert_eq!(
            failure.error,
            AudioCommandError::UnknownOutput { output_id: 99 }
        );

        let failure = service
            .execute(AudioCommand::SetOutputVolume {
                output_id: 3,
                volume_percent: MAX_VOLUME_PERCENT + 1,
            })
            .expect_err("above the ceiling is rejected");
        assert_eq!(
            failure.error,
            AudioCommandError::VolumeOutOfRange {
                requested: MAX_VOLUME_PERCENT + 1,
                maximum: AudioPolicy::default().boost_percent,
            }
        );
        assert!(
            log.borrow().output_volume_calls.is_empty(),
            "rejected output requests must not reach the backend"
        );
    }

    #[test]
    fn output_volume_and_mute_reach_the_backend() {
        let (backend, log) = fake([standard(50), standard(50), standard(50)]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        service
            .execute(AudioCommand::SetOutputVolume {
                output_id: 3,
                volume_percent: 120,
            })
            .expect("boosted output volume succeeds");
        service
            .execute(AudioCommand::SetOutputMute {
                output_id: 3,
                muted: true,
            })
            .expect("output mute succeeds");

        assert_eq!(log.borrow().output_volume_calls, vec![(3, 120)]);
        assert_eq!(log.borrow().output_mute_calls, vec![(3, true)]);
    }

    #[test]
    fn a_step_request_shows_the_level_the_server_applies() {
        let (backend, log) = RoundingBackend::new(50, 50);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let snapshot = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 53,
            })
            .expect("the level write succeeds");

        assert_eq!(log.borrow().volume_calls, vec![(7, 53)]);
        assert_eq!(
            snapshot.streams[0].volume_percent,
            Some(55),
            "the shown level is the server's, not the request"
        );
        assert_eq!(
            snapshot.outputs[0].volume_percent, 50,
            "only the selected stream changes"
        );
    }

    #[test]
    fn repeated_output_steps_keep_moving_in_both_directions() {
        let (backend, log) = RoundingBackend::new(50, 50);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let mut up = Vec::new();
        for _ in 0..4 {
            let current = service.latest().outputs[0].volume_percent;
            let snapshot = service
                .execute(AudioCommand::SetOutputVolume {
                    output_id: 3,
                    volume_percent: current + 1,
                })
                .expect("the level write succeeds");
            up.push(snapshot.outputs[0].volume_percent);
        }
        assert_eq!(up, vec![55, 60, 65, 70]);

        let mut down = Vec::new();
        for _ in 0..4 {
            let current = service.latest().outputs[0].volume_percent;
            let snapshot = service
                .execute(AudioCommand::SetOutputVolume {
                    output_id: 3,
                    volume_percent: current - 1,
                })
                .expect("the level write succeeds");
            down.push(snapshot.outputs[0].volume_percent);
        }
        assert_eq!(down, vec![65, 60, 55, 50]);

        assert_eq!(
            service.latest().streams[0].volume_percent,
            Some(50),
            "the output steps leave the stream alone"
        );
        assert!(
            log.borrow().output_volume_calls.len() > 8,
            "the swallowed steps probe larger levels before moving"
        );
    }

    #[test]
    fn failed_and_timed_out_level_writes_keep_the_previous_level() {
        for kind in [AudioErrorKind::Rejected, AudioErrorKind::TimedOut] {
            let (mut backend, _log) = RoundingBackend::new(60, 60);
            let error = AudioError {
                kind,
                message: "the volume write did not complete".to_string(),
            };
            backend.failure = Some(error.clone());
            let mut service = AudioMixerService::new(backend);
            service.refresh().expect("initial discovery");

            let failure = service
                .execute(AudioCommand::SetOutputVolume {
                    output_id: 3,
                    volume_percent: 80,
                })
                .expect_err("the write fails");

            assert_eq!(failure.error, AudioCommandError::Backend(error));
            assert_eq!(
                failure.snapshot.outputs[0].volume_percent, 60,
                "{kind:?} leaves the previous level shown"
            );
        }
    }

    #[test]
    fn probe_targets_double_but_stay_within_the_distance_cap() {
        assert_eq!(next_probe_target(50, 51, 130), Some(52));
        assert_eq!(
            next_probe_target(50, 66, 130),
            Some(70),
            "the cap bounds the doubling"
        );
        assert_eq!(
            next_probe_target(50, 70, 130),
            None,
            "the cap stops probing"
        );
        assert_eq!(next_probe_target(140, 141, 150), Some(142));
        assert_eq!(
            next_probe_target(148, 149, 150),
            Some(150),
            "the ceiling bounds it"
        );
        assert_eq!(next_probe_target(148, 150, 150), None);
        assert_eq!(next_probe_target(5, 4, 130), Some(3));
        assert_eq!(next_probe_target(2, 1, 130), Some(0), "zero is the floor");
        assert_eq!(next_probe_target(2, 0, 130), None);
    }

    #[test]
    fn step_targets_widen_to_a_learned_step_and_stay_in_range() {
        assert_eq!(stepped_target(50, 51, 5, 130), 55, "a step is widened");
        assert_eq!(stepped_target(50, 48, 5, 130), 45, "downwards too");
        assert_eq!(stepped_target(50, 54, 5, 130), 55, "aligned stays");
        assert_eq!(stepped_target(3, 1, 5, 130), 0, "zero is the floor");
        assert_eq!(stepped_target(126, 128, 5, 130), 130, "ceiling bounds it");
        assert_eq!(stepped_target(50, 90, 5, 150), 70, "the cap bounds it");
        assert_eq!(stepped_target(50, 50, 5, 130), 50, "no change requested");
    }

    #[test]
    fn a_device_that_never_moves_stays_within_the_probe_cap_and_ceiling() {
        for (previous, request, ceiling, widened) in [
            (50u8, 51u8, 130u8, true),
            (50, 49, 130, true),
            (140, 141, 150, true),
            (5, 4, 130, true),
            (99, 100, 100, false),
        ] {
            let (backend, log) = RoundingBackend::never_moves(previous, previous);
            let mut service = AudioMixerService::with_policy(
                backend,
                AudioPolicy::default().with_boost_percent(ceiling),
            )
            .expect("the policy is valid");
            service.refresh().expect("initial discovery");

            let snapshot = service
                .execute(AudioCommand::SetOutputVolume {
                    output_id: 3,
                    volume_percent: request,
                })
                .expect("the level write succeeds");

            assert_eq!(
                snapshot.outputs[0].volume_percent, previous,
                "a device that never moves keeps its level"
            );
            let calls = log.borrow().output_volume_calls.clone();
            assert_eq!(
                calls.first(),
                Some(&(3, request)),
                "the exact request goes out first"
            );
            assert_eq!(
                calls.len() > 1,
                widened,
                "only a swallowing device is probed"
            );
            for (_, level) in calls {
                assert!(
                    level.abs_diff(previous) <= 20,
                    "{level}% is within the probe cap of {previous}%"
                );
                assert!(
                    level <= ceiling,
                    "{level}% is within the {ceiling}% ceiling"
                );
            }
        }
    }

    #[test]
    fn a_typed_level_is_sent_exactly_before_any_retry() {
        let (backend, log) = RoundingBackend::new(50, 50);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        // A swallowed single step on the output teaches the device's own 5% step.
        service
            .execute(AudioCommand::SetOutputVolume {
                output_id: 3,
                volume_percent: 51,
            })
            .expect("the level write succeeds");
        assert_eq!(
            service.latest().streams[0].volume_percent,
            Some(50),
            "the stream keeps its level while the output learns the step"
        );

        let before = log.borrow().volume_calls.len();
        let snapshot = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 56,
            })
            .expect("the level write succeeds");

        assert_eq!(
            &log.borrow().volume_calls[before..],
            &[(7, 56)],
            "the typed level goes out exactly once"
        );
        assert_eq!(
            snapshot.streams[0].volume_percent,
            Some(55),
            "the device's own rounding shows"
        );
    }

    #[test]
    fn a_swallowed_step_retries_with_the_learned_step_in_both_directions() {
        let (backend, log) = RoundingBackend::new(50, 50);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");
        service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 51,
            })
            .expect("the level write succeeds");
        assert_eq!(service.latest().streams[0].volume_percent, Some(55));

        let before = log.borrow().volume_calls.len();
        let up = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 56,
            })
            .expect("the level write succeeds");
        assert_eq!(
            &log.borrow().volume_calls[before..],
            &[(7, 56), (7, 60)],
            "the swallowed step retries one learned step up"
        );
        assert_eq!(up.streams[0].volume_percent, Some(60));

        let before = log.borrow().volume_calls.len();
        let down = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 59,
            })
            .expect("the level write succeeds");
        assert_eq!(
            &log.borrow().volume_calls[before..],
            &[(7, 59), (7, 55)],
            "the swallowed step retries one learned step down"
        );
        assert_eq!(down.streams[0].volume_percent, Some(55));

        let before = log.borrow().volume_calls.len();
        let same = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 55,
            })
            .expect("the level write succeeds");
        assert_eq!(
            &log.borrow().volume_calls[before..],
            &[(7, 55)],
            "a level equal to the current one sends nothing extra"
        );
        assert_eq!(same.streams[0].volume_percent, Some(55));
    }

    #[test]
    fn a_moved_probe_learns_the_change_the_device_applied() {
        let (mut backend, _log) = RoundingBackend::new(50, 50);
        let mut targets = Vec::new();
        let mut writes = 0;
        let (reported, learned) =
            write_level(&mut backend, Some(50), 52, None, 130, |_backend, target| {
                targets.push(target);
                writes += 1;
                Ok(if writes == 1 { 50 } else { 55 })
            })
            .expect("the writes succeed");

        assert_eq!(
            targets,
            vec![52, 54],
            "the exact request is probed once it is swallowed"
        );
        assert_eq!(reported, 55);
        assert_eq!(
            learned,
            Some(5),
            "the applied change is learned, not the requested widening"
        );
    }

    fn muted_stream(id: u32, output_id: u32, volume_percent: u8) -> PlaybackStream {
        PlaybackStream {
            muted: true,
            ..stream(id, output_id, volume_percent)
        }
    }

    fn muted_output(id: u32, volume_percent: u8) -> OutputDevice {
        OutputDevice {
            muted: true,
            ..output(id, true, volume_percent)
        }
    }

    #[test]
    fn zero_level_mutes_and_raising_it_unmutes() {
        let (backend, log) = fake([
            standard(50),
            discovery(vec![output(3, true, 50)], vec![muted_stream(7, 3, 0)]),
            standard(40),
            discovery(vec![muted_output(3, 0)], vec![stream(7, 3, 40)]),
            discovery(vec![output(3, true, 30)], vec![stream(7, 3, 40)]),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("discovery succeeds");

        service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 0,
            })
            .expect("zero is accepted");
        service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 40,
            })
            .expect("raising is accepted");
        service
            .execute(AudioCommand::SetOutputVolume {
                output_id: 3,
                volume_percent: 0,
            })
            .expect("zero is accepted");
        let snapshot = service
            .execute(AudioCommand::SetOutputVolume {
                output_id: 3,
                volume_percent: 30,
            })
            .expect("raising is accepted");

        let log = log.borrow();
        assert_eq!(log.mute_calls, vec![(7, true), (7, false)]);
        assert_eq!(log.output_mute_calls, vec![(3, true), (3, false)]);
        assert!(!snapshot.outputs[0].muted, "the re-read state is unmuted");
    }

    #[test]
    fn a_mute_kestrel_did_not_set_survives_level_changes() {
        let (backend, log) = fake([
            // The user muted the stream before touching its level.
            discovery(vec![output(3, true, 50)], vec![muted_stream(7, 3, 50)]),
            discovery(vec![output(3, true, 50)], vec![muted_stream(7, 3, 0)]),
            discovery(vec![output(3, true, 50)], vec![muted_stream(7, 3, 40)]),
            // Zero mutes the output, then the user mutes it explicitly.
            discovery(vec![muted_output(3, 0)], vec![muted_stream(7, 3, 40)]),
            discovery(vec![muted_output(3, 0)], vec![muted_stream(7, 3, 40)]),
            discovery(vec![muted_output(3, 30)], vec![muted_stream(7, 3, 40)]),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("discovery succeeds");

        for volume_percent in [0, 40] {
            service
                .execute(AudioCommand::SetStreamVolume {
                    stream_id: 7,
                    volume_percent,
                })
                .expect("level changes are accepted");
        }
        service
            .execute(AudioCommand::SetOutputVolume {
                output_id: 3,
                volume_percent: 0,
            })
            .expect("zero is accepted");
        service
            .execute(AudioCommand::SetOutputMute {
                output_id: 3,
                muted: true,
            })
            .expect("mute is accepted");
        service
            .execute(AudioCommand::SetOutputVolume {
                output_id: 3,
                volume_percent: 30,
            })
            .expect("raising is accepted");

        let log = log.borrow();
        assert!(log.mute_calls.is_empty(), "the user's stream mute stays");
        assert_eq!(
            log.output_mute_calls,
            vec![(3, true), (3, true)],
            "raising never lifts a mute the user confirmed"
        );
    }

    #[test]
    fn a_mute_lifted_elsewhere_is_not_lifted_again() {
        let (backend, log) = fake([
            standard(50),
            discovery(vec![output(3, true, 50)], vec![muted_stream(7, 3, 0)]),
            // Another mixer unmuted the stream at zero.
            standard(0),
            standard(40),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("discovery succeeds");

        service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 0,
            })
            .expect("zero is accepted");
        service.refresh().expect("discovery succeeds");
        service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 40,
            })
            .expect("raising is accepted");

        assert_eq!(log.borrow().mute_calls, vec![(7, true)]);
    }

    #[test]
    fn cycling_outputs_wraps_and_follows_the_switch_policy() {
        let first = discovery(
            vec![
                output(3, true, 50),
                output(4, false, 50),
                output(5, false, 50),
            ],
            vec![stream(7, 3, 50), stream(9, 5, 50)],
        );
        let second = discovery(
            vec![
                output(3, false, 50),
                output(4, true, 50),
                output(5, false, 50),
            ],
            vec![stream(7, 4, 50), stream(9, 5, 50)],
        );
        let third = discovery(
            vec![
                output(3, false, 50),
                output(4, false, 50),
                output(5, true, 50),
            ],
            vec![stream(7, 4, 50), stream(9, 5, 50)],
        );
        let fourth = discovery(
            vec![
                output(3, true, 50),
                output(4, false, 50),
                output(5, false, 50),
            ],
            vec![stream(7, 4, 50), stream(9, 3, 50)],
        );
        let (backend, log) = fake([first, second, third, fourth]);
        let policy = AudioPolicy {
            output_switch: AudioOutputSwitch::AllStreams,
            ..AudioPolicy::default()
        };
        let mut service = AudioMixerService::with_policy(backend, policy).expect("policy is valid");
        service.refresh().expect("initial discovery");

        service
            .execute(AudioCommand::CycleOutput {
                direction: AudioCycleDirection::Next,
            })
            .expect("first cycle succeeds");
        service
            .execute(AudioCommand::CycleOutput {
                direction: AudioCycleDirection::Next,
            })
            .expect("second cycle succeeds");
        let snapshot = service
            .execute(AudioCommand::CycleOutput {
                direction: AudioCycleDirection::Next,
            })
            .expect("third cycle wraps");

        assert_eq!(
            log.borrow().default_calls,
            vec![
                "output-4".to_string(),
                "output-5".to_string(),
                "output-3".to_string()
            ],
            "cycles advance forward and wrap past the last output"
        );
        assert_eq!(
            snapshot.last_switch,
            Some(super::AudioSwitchOutcome {
                output_id: 3,
                output_name: "output-3".to_string(),
                moved_streams: 2,
                failed_moves: 0,
                reason: super::AudioSwitchReason::Manual,
            })
        );
        assert_eq!(
            log.borrow().move_calls,
            vec![(7, 4), (9, 4), (7, 5), (7, 3), (9, 3)],
            "the all-streams policy re-homes playing streams and skips ones already on the target"
        );
    }

    #[test]
    fn previous_direction_steps_backwards_from_the_default_output() {
        let first = discovery(
            vec![
                output(3, true, 50),
                output(4, false, 50),
                output(5, false, 50),
            ],
            Vec::new(),
        );
        let second = discovery(
            vec![
                output(3, false, 50),
                output(4, false, 50),
                output(5, true, 50),
            ],
            Vec::new(),
        );
        let (backend, log) = fake([first, second]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        service
            .execute(AudioCommand::CycleOutput {
                direction: AudioCycleDirection::Previous,
            })
            .expect("previous cycle succeeds");

        assert_eq!(log.borrow().default_calls, vec!["output-5".to_string()]);
    }

    #[test]
    fn default_output_switch_leaves_streams_in_place_by_default() {
        let (backend, log) = fake([standard(50), standard(50)]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let snapshot = service
            .execute(AudioCommand::SetDefaultOutput { output_id: 3 })
            .expect("switching to the only output succeeds");

        assert_eq!(
            snapshot.last_switch,
            Some(super::AudioSwitchOutcome {
                output_id: 3,
                output_name: "output-3".to_string(),
                moved_streams: 0,
                failed_moves: 0,
                reason: super::AudioSwitchReason::Manual,
            })
        );
        assert!(log.borrow().move_calls.is_empty());
    }

    #[test]
    fn unknown_default_output_is_rejected() {
        let (backend, log) = fake([standard(50), standard(50)]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let failure = service
            .execute(AudioCommand::SetDefaultOutput { output_id: 99 })
            .expect_err("unknown output is rejected");

        assert_eq!(
            failure.error,
            AudioCommandError::UnknownOutput { output_id: 99 }
        );
        assert!(log.borrow().default_calls.is_empty());
    }

    #[test]
    fn cycling_requires_an_alternate_output() {
        let (backend, log) = fake([standard(50), standard(50)]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let failure = service
            .execute(AudioCommand::CycleOutput {
                direction: AudioCycleDirection::Next,
            })
            .expect_err("a single output cannot be cycled");

        assert_eq!(failure.error, AudioCommandError::NoAlternateOutput);
        assert!(log.borrow().default_calls.is_empty());
    }

    #[test]
    fn setting_an_output_port_switches_and_refreshes() {
        let before = ported_output(
            3,
            vec![
                port("speaker", PortAvailability::Available),
                port("headphones", PortAvailability::Available),
            ],
            "speaker",
        );
        let after = ported_output(
            3,
            vec![
                port("speaker", PortAvailability::Available),
                port("headphones", PortAvailability::Available),
            ],
            "headphones",
        );
        let (backend, log) = fake([
            discovery(vec![before], vec![]),
            discovery(vec![after], vec![]),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let snapshot = service
            .execute(AudioCommand::SetOutputPort {
                output_id: 3,
                port: "headphones".to_string(),
            })
            .expect("the port switch succeeds");

        assert_eq!(log.borrow().port_calls, vec![(3, "headphones".to_string())]);
        assert_eq!(
            snapshot.outputs[0].active_port.as_deref(),
            Some("headphones")
        );
    }

    #[test]
    fn an_unknown_port_is_rejected_without_a_backend_call() {
        let (backend, log) = fake([standard(50), standard(50)]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let failure = service
            .execute(AudioCommand::SetOutputPort {
                output_id: 3,
                port: "displayport".to_string(),
            })
            .expect_err("a port the output does not list is rejected");

        assert_eq!(
            failure.error,
            AudioCommandError::UnknownPort {
                output_id: 3,
                port: "displayport".to_string(),
            }
        );
        assert!(
            log.borrow().port_calls.is_empty(),
            "a rejected port must not reach the backend"
        );
    }

    #[test]
    fn port_cycles_skip_unplugged_ports_and_wrap() {
        let all_unknown = vec![
            port("a", PortAvailability::Unknown),
            port("b", PortAvailability::Unknown),
            port("c", PortAvailability::Unknown),
        ];
        let all_unavailable = vec![
            port("a", PortAvailability::Unavailable),
            port("b", PortAvailability::Unavailable),
        ];
        let all_unplugged_but_one = vec![
            port("a", PortAvailability::Unavailable),
            port("b", PortAvailability::Unavailable),
            port("c", PortAvailability::Available),
        ];
        for (label, ports, active, expected) in [
            ("forward", all_unknown.clone(), Some("a"), Some("b")),
            ("forward again", all_unknown.clone(), Some("b"), Some("c")),
            ("wraps", all_unknown.clone(), Some("c"), Some("a")),
            (
                "jumps over an unplugged port",
                vec![
                    port("speaker", PortAvailability::Available),
                    port("headphones", PortAvailability::Unavailable),
                    port("hdmi", PortAvailability::Available),
                ],
                Some("speaker"),
                Some("hdmi"),
            ),
            (
                "a single plugged-in port has no alternative",
                vec![
                    port("speaker", PortAvailability::Available),
                    port("headphones", PortAvailability::Unavailable),
                ],
                Some("speaker"),
                None,
            ),
            (
                "two of three unplugged leaves no alternative",
                all_unplugged_but_one,
                Some("c"),
                None,
            ),
            (
                "every port unplugged still cycles",
                all_unavailable.clone(),
                Some("a"),
                Some("b"),
            ),
            (
                "one port never cycles",
                vec![port("a", PortAvailability::Available)],
                Some("a"),
                None,
            ),
        ] {
            assert_eq!(
                next_output_port(&ports, active).map(|port| port.name.as_str()),
                expected,
                "{label}"
            );
        }
    }

    #[test]
    fn cycling_ports_reaches_the_backend_and_requires_an_alternative() {
        let ported = ported_output(
            3,
            vec![
                port("speaker", PortAvailability::Available),
                port("headphones", PortAvailability::Available),
            ],
            "speaker",
        );
        let switched = ported_output(
            3,
            vec![
                port("speaker", PortAvailability::Available),
                port("headphones", PortAvailability::Available),
            ],
            "headphones",
        );
        let (backend, log) = fake([
            discovery(vec![ported], vec![]),
            discovery(vec![switched], vec![]),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        service
            .execute(AudioCommand::CycleOutputPort)
            .expect("the cycle switches the default output's port");

        assert_eq!(log.borrow().port_calls, vec![(3, "headphones".to_string())]);

        let single = ported_output(
            3,
            vec![
                port("speaker", PortAvailability::Available),
                port("headphones", PortAvailability::Unavailable),
            ],
            "speaker",
        );
        let (backend, log) = fake([
            discovery(vec![single.clone()], vec![]),
            discovery(vec![single], vec![]),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let failure = service
            .execute(AudioCommand::CycleOutputPort)
            .expect_err("a lone plugged-in port cannot be cycled");

        assert_eq!(failure.error, AudioCommandError::NoAlternatePort);
        assert!(log.borrow().port_calls.is_empty());
    }

    #[test]
    fn routing_requires_a_discovered_output() {
        let (backend, _log) = fake([standard(20), standard(20)]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let failure = service
            .execute(AudioCommand::MoveStream {
                stream_id: 7,
                output_id: 99,
            })
            .expect_err("unknown output is rejected");

        assert_eq!(
            failure.error,
            AudioCommandError::UnknownOutput { output_id: 99 }
        );
    }

    #[test]
    fn discovery_failure_clears_routing_state_instead_of_reporting_stale_devices() {
        let (backend, _log) = fake([
            standard(50),
            Err(AudioError {
                kind: AudioErrorKind::Unavailable,
                message: "server went away".to_string(),
            }),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");

        let error = service
            .refresh()
            .expect_err("the unavailable server is reported");

        assert_eq!(error.kind, AudioErrorKind::Unavailable);
        assert_eq!(
            service.latest().availability,
            AudioAvailability::Unavailable
        );
        assert!(service.latest().outputs.is_empty());
        assert!(service.latest().streams.is_empty());
    }

    #[test]
    fn policy_change_represents_the_retained_discovery_without_rediscovery() {
        let with_idle = discovery(
            vec![output(3, true, 50)],
            vec![stream(7, 3, 50), corked_stream(8, 3)],
        );
        let (backend, _log) = fake([with_idle]);
        let mut service = AudioMixerService::new(backend);
        service.refresh().expect("initial discovery");
        assert_eq!(service.latest().streams.len(), 1);

        let mut policy = service.policy();
        policy.include_inactive_streams = true;
        service.set_policy(policy).expect("policy is valid");

        assert_eq!(service.latest().streams.len(), 2);
    }

    #[test]
    fn outputs_are_grouped_by_owning_card_in_discovery_order() {
        let mut headset = output(6, false, 40);
        headset.card_name = None;
        let grouped = discovery(
            vec![output(3, true, 50), output(4, false, 50), headset],
            Vec::new(),
        );
        let (backend, _log) = fake([grouped]);
        let mut service = AudioMixerService::new(backend);

        let snapshot = service.refresh().expect("discovery succeeds");
        let groups = snapshot.outputs_by_card();

        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0.as_deref(), Some("Built-in Audio"));
        assert_eq!(groups[0].1.len(), 2);
        assert_eq!(groups[1].0, None);
        assert_eq!(groups[1].1.len(), 1);
        assert_eq!(snapshot.default_output().map(|output| output.id), Some(3));
    }

    fn ranked(names: &[&str]) -> super::DevicePriority {
        super::DevicePriority {
            ranked: names.iter().map(|name| (*name).to_owned()).collect(),
            follow: true,
        }
    }

    #[test]
    fn followed_priority_selects_the_best_connected_output_on_arrival_and_loss() {
        let (backend, log) = fake([
            // Start: only the built-in output, already default.
            discovery(vec![output(1, true, 50)], vec![]),
            // The ranked headset arrives; the switch rediscovers once.
            discovery(vec![output(1, true, 50), output(2, false, 50)], vec![]),
            discovery(vec![output(1, false, 50), output(2, true, 50)], vec![]),
            // The headset leaves and the server falls back to an unranked HDMI
            // output; rehoming rediscovers, then the switch rediscovers.
            discovery(vec![output(1, false, 50), output(3, true, 50)], vec![]),
            discovery(vec![output(1, false, 50), output(3, true, 50)], vec![]),
            discovery(vec![output(1, true, 50), output(3, false, 50)], vec![]),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.set_priority(ranked(&["output-2", "output-1"]));
        service.refresh().expect("start");
        assert!(log.borrow().default_calls.is_empty(), "already the best");
        service.refresh().expect("arrival");
        assert_eq!(log.borrow().default_calls, ["output-2"]);
        let snapshot = service.refresh().expect("loss").clone();
        assert_eq!(log.borrow().default_calls, ["output-2", "output-1"]);
        assert_eq!(snapshot.default_output().map(|output| output.id), Some(1));
        assert_eq!(
            snapshot.last_switch.map(|switch| switch.reason),
            Some(super::AudioSwitchReason::Priority)
        );
    }

    #[test]
    fn a_manual_choice_stands_until_devices_change_and_unfollowed_rankings_do_nothing() {
        let (backend, log) = fake([
            discovery(vec![output(1, true, 50), output(2, false, 50)], vec![]),
            discovery(vec![output(1, false, 50), output(2, true, 50)], vec![]),
            // The user picks output 1 by hand.
            discovery(vec![output(1, false, 50), output(2, true, 50)], vec![]),
            discovery(vec![output(1, true, 50), output(2, false, 50)], vec![]),
            // Same devices again: the ranking does not override the choice.
            discovery(vec![output(1, true, 50), output(2, false, 50)], vec![]),
        ]);
        let mut service = AudioMixerService::new(backend);
        service.set_priority(ranked(&["output-2"]));
        service.refresh().expect("start");
        service
            .execute(AudioCommand::SetDefaultOutput { output_id: 1 })
            .expect("manual switch");
        service.refresh().expect("unchanged devices");
        assert_eq!(log.borrow().default_calls, ["output-2", "output-1"]);

        let (backend, log) = fake([discovery(
            vec![output(1, true, 50), output(2, false, 50)],
            vec![],
        )]);
        let mut unfollowed = AudioMixerService::new(backend);
        unfollowed.set_priority(super::DevicePriority {
            follow: false,
            ..ranked(&["output-2"])
        });
        unfollowed.refresh().expect("refresh");
        assert!(log.borrow().default_calls.is_empty());
    }

    #[test]
    fn pinned_applications_lead_in_their_order() {
        let app = |id: u32, app: &str| PlaybackStream {
            application_id: Some(app.to_owned()),
            ..stream(id, 1, 50)
        };
        let (backend, _) = fake([discovery(
            vec![output(1, true, 50)],
            vec![
                app(1, "browser"),
                app(2, "chat"),
                app(3, "music"),
                app(4, "game"),
            ],
        )]);
        let mut service = AudioMixerService::new(backend);
        service.set_favorites(vec!["music".into(), "browser".into(), "absent".into()]);
        let order: Vec<u32> = service
            .refresh()
            .expect("refresh")
            .streams
            .iter()
            .map(|stream| stream.id)
            .collect();
        assert_eq!(order, [3, 1, 2, 4]);
    }

    fn application_stream(
        id: u32,
        output_id: u32,
        volume_percent: u8,
        application: &str,
    ) -> PlaybackStream {
        PlaybackStream {
            application_id: Some(application.to_owned()),
            ..stream(id, output_id, volume_percent)
        }
    }

    #[test]
    fn excluded_streams_stay_listed_and_refuse_every_stream_command() {
        let initial = discovery(
            vec![output(3, true, 50), output(4, false, 50)],
            vec![
                application_stream(7, 3, 65, "player"),
                application_stream(8, 3, 40, "browser"),
            ],
        );
        let updated = discovery(
            vec![output(3, true, 50), output(4, false, 50)],
            vec![
                application_stream(7, 3, 65, "player"),
                application_stream(8, 3, 45, "browser"),
            ],
        );
        let (backend, log) = fake([
            initial.clone(),
            initial.clone(),
            initial.clone(),
            initial,
            updated,
        ]);
        let policy = AudioPolicy {
            excluded_apps: vec!["player".into()],
            ..AudioPolicy::default()
        };
        let mut service = AudioMixerService::with_policy(backend, policy).expect("policy is valid");
        let snapshot = service.refresh().expect("initial discovery");

        assert_eq!(
            snapshot
                .streams
                .iter()
                .map(|stream| stream.id)
                .collect::<Vec<_>>(),
            vec![7, 8],
            "an excluded stream stays listed"
        );
        assert_eq!(snapshot.streams[0].volume_percent, Some(65));
        assert_eq!(snapshot.streams[0].output_id, 3);
        assert!(snapshot.excluded_stream_ids.contains(&7));
        assert!(!snapshot.excluded_stream_ids.contains(&8));

        for command in [
            AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 90,
            },
            AudioCommand::SetStreamMute {
                stream_id: 7,
                muted: true,
            },
            AudioCommand::MoveStream {
                stream_id: 7,
                output_id: 4,
            },
        ] {
            let failure = service
                .execute(command)
                .expect_err("an excluded stream refuses control");
            assert_eq!(
                failure.error,
                AudioCommandError::ExcludedStream { stream_id: 7 }
            );
            assert!(failure.snapshot.excluded_stream_ids.contains(&7));
        }
        assert!(log.borrow().volume_calls.is_empty());
        assert!(log.borrow().mute_calls.is_empty());
        assert!(log.borrow().move_calls.is_empty());

        let snapshot = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 8,
                volume_percent: 45,
            })
            .expect("other streams stay controllable");
        assert_eq!(log.borrow().volume_calls, vec![(8, 45)]);
        assert_eq!(snapshot.streams[1].volume_percent, Some(45));
    }

    #[test]
    fn output_switch_leaves_excluded_streams_on_their_output() {
        let before = discovery(
            vec![output(3, true, 50), output(4, false, 50)],
            vec![
                application_stream(7, 3, 65, "player"),
                application_stream(8, 3, 40, "browser"),
            ],
        );
        let after = discovery(
            vec![output(3, false, 50), output(4, true, 50)],
            vec![
                application_stream(7, 3, 65, "player"),
                application_stream(8, 4, 40, "browser"),
            ],
        );
        let (backend, log) = fake([before, after]);
        let policy = AudioPolicy {
            output_switch: AudioOutputSwitch::AllStreams,
            excluded_apps: vec!["player".into()],
            ..AudioPolicy::default()
        };
        let mut service = AudioMixerService::with_policy(backend, policy).expect("policy is valid");
        service.refresh().expect("initial discovery");

        let snapshot = service
            .execute(AudioCommand::SetDefaultOutput { output_id: 4 })
            .expect("the default output switches");

        assert_eq!(log.borrow().default_calls, vec!["output-4".to_string()]);
        assert_eq!(log.borrow().move_calls, vec![(8, 4)]);
        let switch = snapshot.last_switch.as_ref().expect("switch recorded");
        assert_eq!(switch.moved_streams, 1);
        assert_eq!(
            snapshot
                .streams
                .iter()
                .find(|stream| stream.id == 7)
                .map(|stream| stream.output_id),
            Some(3)
        );
        assert_eq!(
            snapshot
                .streams
                .iter()
                .find(|stream| stream.id == 8)
                .map(|stream| stream.output_id),
            Some(4)
        );
    }

    #[test]
    fn output_loss_reconciliation_skips_excluded_streams() {
        let before = discovery(
            vec![output(3, true, 50), output(4, false, 50)],
            vec![
                application_stream(7, 4, 65, "player"),
                application_stream(8, 4, 80, "browser"),
            ],
        );
        let stale = discovery(
            vec![output(3, true, 50)],
            vec![
                application_stream(7, 4, 65, "player"),
                application_stream(8, 4, 80, "browser"),
            ],
        );
        let repaired = discovery(
            vec![output(3, true, 50)],
            vec![
                application_stream(7, 3, 65, "player"),
                application_stream(8, 3, 40, "browser"),
            ],
        );
        let (backend, log) = fake([before, stale, repaired]);
        let policy = AudioPolicy {
            disconnect_policy: AudioDisconnectPolicy::ResetVolume,
            disconnect_volume_percent: 40,
            excluded_apps: vec!["player".into()],
            ..AudioPolicy::default()
        };
        let mut service = AudioMixerService::with_policy(backend, policy).expect("policy is valid");
        service.refresh().expect("initial discovery");

        let snapshot = service.refresh().expect("device loss is reconciled");

        let reconcile = snapshot.last_reconcile.as_ref().expect("loss recorded");
        assert_eq!(reconcile.lost_output_ids, vec![4]);
        assert_eq!(reconcile.rehomed_streams, 1);
        assert_eq!(reconcile.volume_resets, 1);
        assert_eq!(log.borrow().move_calls, vec![(8, 3)]);
        assert_eq!(log.borrow().volume_calls, vec![(8, 40)]);
    }

    #[test]
    fn removing_an_exclusion_restores_control_without_restarting() {
        let initial = discovery(
            vec![output(3, true, 50)],
            vec![
                application_stream(7, 3, 65, "player"),
                application_stream(8, 3, 40, "browser"),
            ],
        );
        let updated = discovery(
            vec![output(3, true, 50)],
            vec![
                application_stream(7, 3, 70, "player"),
                application_stream(8, 3, 40, "browser"),
            ],
        );
        let (backend, log) = fake([initial.clone(), initial, updated]);
        let policy = AudioPolicy {
            excluded_apps: vec!["player".into()],
            ..AudioPolicy::default()
        };
        let mut service = AudioMixerService::with_policy(backend, policy).expect("policy is valid");
        service.refresh().expect("initial discovery");
        service.set_favorites(vec!["player".into()]);

        let failure = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 70,
            })
            .expect_err("the excluded stream is refused");
        assert_eq!(
            failure.error,
            AudioCommandError::ExcludedStream { stream_id: 7 }
        );

        let mut policy = service.policy();
        policy.excluded_apps.clear();
        service
            .set_policy(policy)
            .expect("the updated policy is valid");
        assert!(service.latest().excluded_stream_ids.is_empty());
        assert_eq!(
            service.latest().streams[0].id,
            7,
            "the stream stays listed with its saved level"
        );

        let snapshot = service
            .execute(AudioCommand::SetStreamVolume {
                stream_id: 7,
                volume_percent: 70,
            })
            .expect("removing the exclusion restores control");
        assert_eq!(log.borrow().volume_calls, vec![(7, 70)]);
        assert_eq!(snapshot.streams[0].volume_percent, Some(70));
    }
}
