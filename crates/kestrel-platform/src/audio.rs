//! Typed PulseAudio-compatible discovery and control.

use std::{
    cell::{Cell, RefCell},
    error::Error,
    fmt,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use kestrel_core::{
    CapabilityEvidence, CapabilityReport, CapabilityStatus, MAX_AUDIO_BOOST_PERCENT,
};
use libpulse_binding as pulse;
use pulse::{
    callbacks::ListResult,
    context::{FlagSet as ContextFlagSet, State as ContextState},
    mainloop::standard::{IterateResult, Mainloop},
    operation,
    proplist::properties,
    volume::{ChannelVolumes, Volume},
};

use crate::CapabilityProbe;

pub const FEATURE_ID: &str = "audio.mixer";
pub const MICROPHONE_FEATURE_ID: &str = "audio.microphone";

/// A capture source; sink monitors are excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDevice {
    pub id: u32,
    /// Server source name, used to select the default.
    pub name: String,
    /// User-facing label, excluded from capability evidence.
    pub description: String,
    pub volume_percent: u8,
    pub muted: bool,
    pub is_default: bool,
}

/// Source-reading application; bounded identity, media titles dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureStream {
    pub id: u32,
    pub application_name: Option<String>,
    /// Stable identity across restarts; see [`PlaybackStream::application_id`].
    pub application_id: Option<String>,
    pub input_id: u32,
    /// Reads a sink monitor (system audio), not a microphone.
    pub from_monitor: bool,
    pub volume_percent: Option<u8>,
    pub volume_writable: bool,
    pub muted: bool,
    pub corked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDiscovery {
    pub default_input_name: Option<String>,
    pub inputs: Vec<InputDevice>,
    pub streams: Vec<CaptureStream>,
}

pub trait MicrophoneBackend {
    fn discover_inputs(&mut self) -> Result<InputDiscovery, AudioError>;
    fn set_input_mute(&mut self, input_id: u32, muted: bool) -> Result<(), AudioError>;
    /// Sets an input's level, within the effective amplification ceiling.
    fn set_input_volume(
        &mut self,
        input_id: u32,
        volume_percent: u8,
        ceiling_percent: u8,
    ) -> Result<(), AudioError>;
    /// Sets the named source as the server-wide default.
    fn set_default_input(&mut self, input_name: &str) -> Result<(), AudioError>;
    fn set_capture_volume(
        &mut self,
        stream_id: u32,
        volume_percent: u8,
        ceiling_percent: u8,
    ) -> Result<(), AudioError>;
    fn set_capture_mute(&mut self, stream_id: u32, muted: bool) -> Result<(), AudioError>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MicrophoneProbe;

impl MicrophoneProbe {
    pub fn new() -> Self {
        Self
    }
}

const OPERATION_TIMEOUT: Duration = Duration::from_secs(2);
const IDLE_SLEEP: Duration = Duration::from_millis(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioServer {
    /// Name the server reports, which identifies its implementation.
    pub server_name: Option<String>,
    pub default_output_name: Option<String>,
}

/// Physical class of a playback output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputKind {
    Speakers,
    Headphones,
    Display,
    Bluetooth,
    #[default]
    Unknown,
}

/// Classifies a sink from its bus, form factor, and active port.
pub fn output_kind(
    form_factor: Option<&str>,
    bus: Option<&str>,
    port_name: Option<&str>,
) -> OutputKind {
    if bus.is_some_and(|bus| bus.eq_ignore_ascii_case("bluetooth")) {
        return OutputKind::Bluetooth;
    }
    let port_name = port_name.unwrap_or_default();
    let port_has = |needles: &[&str]| {
        needles
            .iter()
            .any(|needle| contains_folded(port_name, needle))
    };
    if port_has(&["hdmi", "displayport"]) {
        return OutputKind::Display;
    }
    let form_factor = form_factor.unwrap_or_default();
    let form_factor_is = |needles: &[&str]| {
        needles
            .iter()
            .any(|needle| form_factor.eq_ignore_ascii_case(needle))
    };
    if form_factor_is(&["headphone", "headset"]) || port_has(&["headphone", "headset"]) {
        return OutputKind::Headphones;
    }
    if form_factor_is(&["tv"]) {
        return OutputKind::Display;
    }
    if form_factor_is(&["speaker", "internal"]) || port_has(&["speaker"]) {
        return OutputKind::Speakers;
    }
    OutputKind::Unknown
}

/// Case-insensitive ASCII containment without allocating.
fn contains_folded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Maps the server's jack detection to a port state.
fn port_availability(available: pulse::def::PortAvailable) -> PortAvailability {
    match available {
        pulse::def::PortAvailable::Yes => PortAvailability::Available,
        pulse::def::PortAvailable::No => PortAvailability::Unavailable,
        _ => PortAvailability::Unknown,
    }
}

/// Whether an output port has a device plugged in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortAvailability {
    /// The card has no jack detection for this port.
    #[default]
    Unknown,
    Available,
    Unavailable,
}

/// A selectable port of a playback output, such as speakers or headphones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPort {
    /// Server port name, used to select the port.
    pub name: String,
    /// User-facing port label.
    pub description: String,
    pub availability: PortAvailability,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub volume_percent: u8,
    pub muted: bool,
    pub is_default: bool,
    /// Card label used to group devices.
    pub card_name: Option<String>,
    pub port_description: Option<String>,
    /// Ports in server order.
    pub ports: Vec<OutputPort>,
    /// Name of the active port.
    pub active_port: Option<String>,
    pub kind: OutputKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackStream {
    pub id: u32,
    pub name: String,
    pub application_name: Option<String>,
    /// Identity priority: application ID, binary, application name; no title or PID.
    pub application_id: Option<String>,
    pub media_name: Option<String>,
    pub output_id: u32,
    pub volume_percent: Option<u8>,
    pub volume_writable: bool,
    pub muted: bool,
    /// Whether the stream is idle/corked.
    pub corked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDiscovery {
    pub server: AudioServer,
    pub outputs: Vec<OutputDevice>,
    pub streams: Vec<PlaybackStream>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioErrorKind {
    Unavailable,
    TimedOut,
    Protocol,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioError {
    pub kind: AudioErrorKind,
    pub message: String,
}

impl AudioError {
    fn new(kind: AudioErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for AudioError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for AudioError {}

/// PulseAudio operations for the audio service.
pub trait AudioBackend {
    fn discover(&mut self) -> Result<AudioDiscovery, AudioError>;
    /// Sets a stream's level, within the effective amplification ceiling, and
    /// returns the level the server reports after the write, which a device
    /// may round to one of its own steps.
    fn set_stream_volume(
        &mut self,
        stream_id: u32,
        volume_percent: u8,
        ceiling_percent: u8,
    ) -> Result<u8, AudioError>;
    fn set_stream_mute(&mut self, stream_id: u32, muted: bool) -> Result<(), AudioError>;
    fn move_stream(&mut self, stream_id: u32, output_id: u32) -> Result<(), AudioError>;
    /// Sets output volume, subject to the effective boost ceiling, and returns
    /// the level the server reports after the write.
    fn set_output_volume(
        &mut self,
        output_id: u32,
        volume_percent: u8,
        ceiling_percent: u8,
    ) -> Result<u8, AudioError>;
    fn set_output_mute(&mut self, output_id: u32, muted: bool) -> Result<(), AudioError>;
    /// Sets the named output as the server-wide default.
    fn set_default_output(&mut self, output_name: &str) -> Result<(), AudioError>;
    /// Switches an output to one of its ports.
    fn set_output_port(&mut self, output_id: u32, port_name: &str) -> Result<(), AudioError>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PulseAudioBackend;

impl PulseAudioBackend {
    pub fn new() -> Self {
        Self
    }

    fn discover_inner(&self) -> Result<AudioDiscovery, AudioError> {
        let mut session = PulseSession::connect()?;
        let server = session.server_info()?;
        let cards = session.cards()?;
        let outputs = session.outputs(server.default_output_name.as_deref(), &cards)?;
        let streams = session.streams()?;
        Ok(AudioDiscovery {
            server,
            outputs,
            streams,
        })
    }

    /// Rejects amplification above the effective ceiling, which can only be
    /// lower than the shared hard cap.
    fn check_volume_bound(volume_percent: u8, ceiling_percent: u8) -> Result<(), AudioError> {
        let ceiling = ceiling_percent.min(MAX_AUDIO_BOOST_PERCENT);
        if volume_percent > ceiling {
            return Err(AudioError::new(
                AudioErrorKind::Rejected,
                format!("volume {volume_percent}% is above the {ceiling}% amplification cap"),
            ));
        }
        Ok(())
    }
}

impl AudioBackend for PulseAudioBackend {
    fn discover(&mut self) -> Result<AudioDiscovery, AudioError> {
        self.discover_inner()
    }

    fn set_stream_volume(
        &mut self,
        stream_id: u32,
        requested: u8,
        ceiling_percent: u8,
    ) -> Result<u8, AudioError> {
        Self::check_volume_bound(requested, ceiling_percent)?;
        let mut session = PulseSession::connect()?;
        let current = session.channel_volumes(ChannelTarget::Stream(stream_id))?;
        let volumes = scale_channel_volumes(&current, requested, ceiling_percent);

        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let operation = session.context.introspect().set_sink_input_volume(
            stream_id,
            &volumes,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected volume for stream {stream_id}")
        })?;
        let reported = session.channel_volumes(ChannelTarget::Stream(stream_id))?;
        let applied = volume_percent(reported.avg());
        Ok(applied)
    }

    fn set_stream_mute(&mut self, stream_id: u32, muted: bool) -> Result<(), AudioError> {
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let mut session = PulseSession::connect()?;
        let operation = session.context.introspect().set_sink_input_mute(
            stream_id,
            muted,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected mute for stream {stream_id}")
        })
    }

    fn move_stream(&mut self, stream_id: u32, output_id: u32) -> Result<(), AudioError> {
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let mut session = PulseSession::connect()?;
        let operation = session.context.introspect().move_sink_input_by_index(
            stream_id,
            output_id,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected routing stream {stream_id} to output {output_id}")
        })
    }

    fn set_output_volume(
        &mut self,
        output_id: u32,
        requested: u8,
        ceiling_percent: u8,
    ) -> Result<u8, AudioError> {
        Self::check_volume_bound(requested, ceiling_percent)?;
        let mut session = PulseSession::connect()?;
        let current = session.channel_volumes(ChannelTarget::Output(output_id))?;
        let volumes = scale_channel_volumes(&current, requested, ceiling_percent);

        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let operation = session.context.introspect().set_sink_volume_by_index(
            output_id,
            &volumes,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected volume for output {output_id}")
        })?;
        let reported = session.channel_volumes(ChannelTarget::Output(output_id))?;
        let applied = volume_percent(reported.avg());
        Ok(applied)
    }

    fn set_output_mute(&mut self, output_id: u32, muted: bool) -> Result<(), AudioError> {
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let mut session = PulseSession::connect()?;
        let operation = session.context.introspect().set_sink_mute_by_index(
            output_id,
            muted,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected mute for output {output_id}")
        })
    }

    fn set_default_output(&mut self, output_name: &str) -> Result<(), AudioError> {
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let mut session = PulseSession::connect()?;
        let operation = session.context.set_default_sink(
            output_name,
            Box::new(move |success| result.set(Some(success))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected default output {output_name}")
        })
    }

    fn set_output_port(&mut self, output_id: u32, port_name: &str) -> Result<(), AudioError> {
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let mut session = PulseSession::connect()?;
        let operation = session.context.introspect().set_sink_port_by_index(
            output_id,
            port_name,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            // Keep the port and device names out of user-visible errors.
            format!("PulseAudio rejected a port change for output {output_id}")
        })
    }
}

impl MicrophoneBackend for PulseAudioBackend {
    fn discover_inputs(&mut self) -> Result<InputDiscovery, AudioError> {
        let mut session = PulseSession::connect()?;
        let default_input_name = session.default_source_name()?;
        let (inputs, monitors) = session.sources(default_input_name.as_deref())?;
        let streams = session.capture_streams(&monitors)?;
        Ok(InputDiscovery {
            default_input_name,
            inputs,
            streams,
        })
    }

    fn set_input_volume(
        &mut self,
        input_id: u32,
        volume_percent: u8,
        ceiling_percent: u8,
    ) -> Result<(), AudioError> {
        Self::check_volume_bound(volume_percent, ceiling_percent)?;
        let mut session = PulseSession::connect()?;
        let current = session.channel_volumes(ChannelTarget::Input(input_id))?;
        let volumes = scale_channel_volumes(&current, volume_percent, ceiling_percent);
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let operation = session.context.introspect().set_source_volume_by_index(
            input_id,
            &volumes,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected the level for input {input_id}")
        })
    }

    fn set_capture_volume(
        &mut self,
        stream_id: u32,
        volume_percent: u8,
        ceiling_percent: u8,
    ) -> Result<(), AudioError> {
        Self::check_volume_bound(volume_percent, ceiling_percent)?;
        let mut session = PulseSession::connect()?;
        let current = session.channel_volumes(ChannelTarget::Capture(stream_id))?;
        let volumes = scale_channel_volumes(&current, volume_percent, ceiling_percent);
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let operation = session.context.introspect().set_source_output_volume(
            stream_id,
            &volumes,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected the level for capture stream {stream_id}")
        })
    }

    fn set_capture_mute(&mut self, stream_id: u32, muted: bool) -> Result<(), AudioError> {
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let mut session = PulseSession::connect()?;
        let operation = session.context.introspect().set_source_output_mute(
            stream_id,
            muted,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected mute for capture stream {stream_id}")
        })
    }

    fn set_input_mute(&mut self, input_id: u32, muted: bool) -> Result<(), AudioError> {
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let mut session = PulseSession::connect()?;
        let operation = session.context.introspect().set_source_mute_by_index(
            input_id,
            muted,
            Some(Box::new(move |success| result.set(Some(success)))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            format!("PulseAudio rejected mute for input {input_id}")
        })
    }

    fn set_default_input(&mut self, input_name: &str) -> Result<(), AudioError> {
        let succeeded = Rc::new(Cell::new(None));
        let result = Rc::clone(&succeeded);
        let mut session = PulseSession::connect()?;
        let operation = session.context.set_default_source(
            input_name,
            Box::new(move |success| result.set(Some(success))),
        );
        session.drive_operation(&operation)?;
        accepted(succeeded.get(), || {
            // Keep the source name out of user-visible errors.
            "PulseAudio rejected the default input change".to_string()
        })
    }
}

impl CapabilityProbe for MicrophoneProbe {
    fn probe(&self) -> CapabilityReport {
        let discovery = PulseAudioBackend::new().discover_inputs();
        microphone_capability_for_discovery(&discovery)
    }
}

pub fn microphone_capability_for(discovery: &InputDiscovery) -> CapabilityReport {
    let input_count = discovery.inputs.len();
    let muted_input_count = discovery.inputs.iter().filter(|input| input.muted).count();
    let status = if input_count == 0 {
        CapabilityStatus::Limited {
            reason: "No microphone or other input device is connected.".to_string(),
        }
    } else {
        CapabilityStatus::Supported
    };
    let mut report = CapabilityReport::new(
        MICROPHONE_FEATURE_ID,
        status,
        if input_count == 0 {
            "No microphone or other input device is connected."
        } else {
            "PulseAudio-compatible server exposes capture inputs."
        },
    )
    .with_selected_backend("PulseAudio-compatible protocol via libpulse")
    .with_alternative("Native PipeWire/WirePlumber graph adapter")
    .with_evidence(CapabilityEvidence::new(
        "input_count",
        input_count.to_string(),
    ))
    .with_evidence(CapabilityEvidence::new(
        "muted_input_count",
        muted_input_count.to_string(),
    ));
    if input_count == 0 {
        report = report.with_remediation("Connect or enable a microphone or other input device.");
    }
    report
}

pub fn microphone_capability_for_error(error: &AudioError) -> CapabilityReport {
    CapabilityReport::new(
        MICROPHONE_FEATURE_ID,
        CapabilityStatus::Unsupported {
            reason: error.message.clone(),
        },
        "PulseAudio-compatible microphone service is unavailable.",
    )
    .with_selected_backend("PulseAudio-compatible protocol via libpulse")
    .with_alternative("Native PipeWire/WirePlumber graph adapter")
    .with_remediation(
        "Start PulseAudio or PipeWire's PulseAudio compatibility service for this user session.",
    )
    .with_evidence(CapabilityEvidence::new(
        "error_kind",
        format!("{:?}", error.kind),
    ))
}

pub fn microphone_capability_for_discovery(
    discovery: &Result<InputDiscovery, AudioError>,
) -> CapabilityReport {
    match discovery {
        Ok(discovery) => microphone_capability_for(discovery),
        Err(error) => microphone_capability_for_error(error),
    }
}

impl CapabilityProbe for PulseAudioBackend {
    fn probe(&self) -> CapabilityReport {
        let discovery = self.discover_inner();
        capability_for_discovery(&discovery)
    }
}

struct PulseSession {
    mainloop: Mainloop,
    context: pulse::context::Context,
}

impl PulseSession {
    fn connect() -> Result<Self, AudioError> {
        let mainloop = Mainloop::new().ok_or_else(|| {
            AudioError::new(
                AudioErrorKind::Unavailable,
                "failed to create a PulseAudio main loop",
            )
        })?;
        let mut context = pulse::context::Context::new(&mainloop, "Kestrel").ok_or_else(|| {
            AudioError::new(
                AudioErrorKind::Unavailable,
                "failed to create a PulseAudio client context",
            )
        })?;
        context
            .connect(None, ContextFlagSet::NOAUTOSPAWN, None)
            .map_err(|error| {
                AudioError::new(
                    AudioErrorKind::Unavailable,
                    format!("failed to connect to the PulseAudio-compatible server: {error}"),
                )
            })?;
        let mut session = Self { mainloop, context };
        session.drive_until(|session| {
            matches!(
                session.context.get_state(),
                ContextState::Ready | ContextState::Failed | ContextState::Terminated
            )
        })?;
        match session.context.get_state() {
            ContextState::Ready => Ok(session),
            _ => Err(AudioError::new(
                AudioErrorKind::Unavailable,
                format!(
                    "PulseAudio-compatible server is unavailable: {}",
                    session.context.errno()
                ),
            )),
        }
    }

    fn iterate(&mut self) -> Result<(), AudioError> {
        match self.mainloop.iterate(false) {
            IterateResult::Success(_) => {
                thread::sleep(IDLE_SLEEP);
                Ok(())
            }
            IterateResult::Quit(_) => Err(AudioError::new(
                AudioErrorKind::Protocol,
                "PulseAudio main loop quit unexpectedly",
            )),
            IterateResult::Err(error) => Err(AudioError::new(
                AudioErrorKind::Protocol,
                format!("PulseAudio main loop failed: {error}"),
            )),
        }
    }

    fn drive_until(&mut self, mut complete: impl FnMut(&Self) -> bool) -> Result<(), AudioError> {
        let deadline = Instant::now() + OPERATION_TIMEOUT;
        while !complete(self) {
            if Instant::now() >= deadline {
                return Err(AudioError::new(
                    AudioErrorKind::TimedOut,
                    "PulseAudio operation timed out",
                ));
            }
            self.iterate()?;
            if matches!(
                self.context.get_state(),
                ContextState::Failed | ContextState::Terminated
            ) {
                return Err(AudioError::new(
                    AudioErrorKind::Unavailable,
                    format!("PulseAudio connection was lost: {}", self.context.errno()),
                ));
            }
        }
        Ok(())
    }

    fn drive_operation<T: ?Sized>(
        &mut self,
        operation: &pulse::operation::Operation<T>,
    ) -> Result<(), AudioError> {
        self.drive_until(|_| operation.get_state() != operation::State::Running)
    }

    fn server_info(&mut self) -> Result<AudioServer, AudioError> {
        let result = Rc::new(RefCell::new(None));
        let callback_result = Rc::clone(&result);
        let operation = self.context.introspect().get_server_info(move |info| {
            *callback_result.borrow_mut() = Some(AudioServer {
                server_name: info.server_name.as_deref().map(str::to_owned),
                default_output_name: info.default_sink_name.as_deref().map(str::to_owned),
            });
        });
        self.drive_operation(&operation)?;
        let server = result.borrow_mut().take();
        server.ok_or_else(|| {
            AudioError::new(
                AudioErrorKind::Protocol,
                "PulseAudio server information was missing",
            )
        })
    }

    fn cards(&mut self) -> Result<Vec<(u32, String)>, AudioError> {
        let result = Rc::new(RefCell::new(Vec::new()));
        let failed = Rc::new(Cell::new(false));
        let callback_result = Rc::clone(&result);
        let callback_failed = Rc::clone(&failed);
        let operation = self
            .context
            .introspect()
            .get_card_info_list(move |item| match item {
                ListResult::Item(info) => {
                    let label = info
                        .proplist
                        .get_str(properties::DEVICE_DESCRIPTION)
                        .or_else(|| info.name.as_deref().map(str::to_owned))
                        .unwrap_or_else(|| format!("Card {}", info.index));
                    callback_result.borrow_mut().push((info.index, label));
                }
                ListResult::Error => callback_failed.set(true),
                ListResult::End => {}
            });
        self.drive_operation(&operation)?;
        if failed.get() {
            Err(AudioError::new(
                AudioErrorKind::Protocol,
                "PulseAudio card discovery failed",
            ))
        } else {
            Ok(result.borrow().clone())
        }
    }

    fn outputs(
        &mut self,
        default_output_name: Option<&str>,
        cards: &[(u32, String)],
    ) -> Result<Vec<OutputDevice>, AudioError> {
        let result = Rc::new(RefCell::new(Vec::new()));
        let failed = Rc::new(Cell::new(false));
        let callback_result = Rc::clone(&result);
        let callback_failed = Rc::clone(&failed);
        let callback_default = default_output_name.map(str::to_owned);
        let callback_cards = cards.to_vec();
        let operation = self
            .context
            .introspect()
            .get_sink_info_list(move |item| match item {
                ListResult::Item(info) => {
                    let name = info
                        .name
                        .as_deref()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("output-{}", info.index));
                    let card_name = info.card.and_then(|card| {
                        callback_cards
                            .iter()
                            .find(|(index, _)| *index == card)
                            .map(|(_, label)| label.clone())
                    });
                    let port_description = info
                        .active_port
                        .as_ref()
                        .and_then(|port| port.description.as_deref().map(str::to_owned));
                    let ports = info
                        .ports
                        .iter()
                        .filter_map(|port| {
                            let name = port.name.as_deref()?;
                            Some(OutputPort {
                                name: name.to_owned(),
                                description: port.description.as_deref().unwrap_or(name).to_owned(),
                                availability: port_availability(port.available),
                            })
                        })
                        .collect::<Vec<_>>();
                    let active_port = info
                        .active_port
                        .as_ref()
                        .and_then(|port| port.name.as_deref().map(str::to_owned));
                    let form_factor = info.proplist.get_str(properties::DEVICE_FORM_FACTOR);
                    let bus = info.proplist.get_str(properties::DEVICE_BUS);
                    let kind = output_kind(
                        form_factor.as_deref(),
                        bus.as_deref(),
                        info.active_port
                            .as_ref()
                            .and_then(|port| port.name.as_deref()),
                    );
                    let is_default = callback_default.as_deref() == Some(name.as_str());
                    callback_result.borrow_mut().push(OutputDevice {
                        id: info.index,
                        name,
                        description: info
                            .description
                            .as_deref()
                            .map(str::to_owned)
                            .or_else(|| info.name.as_deref().map(str::to_owned))
                            .unwrap_or_else(|| format!("Output {}", info.index)),
                        volume_percent: volume_percent(info.volume.avg()),
                        muted: info.mute,
                        is_default,
                        card_name,
                        port_description,
                        ports,
                        active_port,
                        kind,
                    });
                }
                ListResult::Error => callback_failed.set(true),
                ListResult::End => {}
            });
        self.drive_operation(&operation)?;
        if failed.get() {
            Err(AudioError::new(
                AudioErrorKind::Protocol,
                "PulseAudio output discovery failed",
            ))
        } else {
            Ok(result.borrow_mut().drain(..).collect())
        }
    }

    fn streams(&mut self) -> Result<Vec<PlaybackStream>, AudioError> {
        let result = Rc::new(RefCell::new(Vec::new()));
        let failed = Rc::new(Cell::new(false));
        let callback_result = Rc::clone(&result);
        let callback_failed = Rc::clone(&failed);
        let operation =
            self.context
                .introspect()
                .get_sink_input_info_list(move |item| match item {
                    ListResult::Item(info) => {
                        callback_result.borrow_mut().push(PlaybackStream {
                            id: info.index,
                            name: info
                                .name
                                .as_deref()
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("Stream {}", info.index)),
                            application_name: info.proplist.get_str(properties::APPLICATION_NAME),
                            application_id: application_identity(&info.proplist),
                            media_name: info.proplist.get_str(properties::MEDIA_NAME),
                            output_id: info.sink,
                            volume_percent: info
                                .has_volume
                                .then(|| volume_percent(info.volume.avg())),
                            volume_writable: info.has_volume && info.volume_writable,
                            muted: info.mute,
                            corked: info.corked,
                        });
                    }
                    ListResult::Error => callback_failed.set(true),
                    ListResult::End => {}
                });
        self.drive_operation(&operation)?;
        if failed.get() {
            Err(AudioError::new(
                AudioErrorKind::Protocol,
                "PulseAudio stream discovery failed",
            ))
        } else {
            Ok(result.borrow_mut().drain(..).collect())
        }
    }
    fn default_source_name(&mut self) -> Result<Option<String>, AudioError> {
        let result = Rc::new(RefCell::new(None));
        let callback_result = Rc::clone(&result);
        let operation = self.context.introspect().get_server_info(move |info| {
            *callback_result.borrow_mut() =
                Some(info.default_source_name.as_deref().map(str::to_owned));
        });
        self.drive_operation(&operation)?;
        let server = result.borrow_mut().take();
        server.ok_or_else(|| {
            AudioError::new(
                AudioErrorKind::Protocol,
                "PulseAudio server information was missing",
            )
        })
    }

    /// Inputs (monitors excluded) and the monitor source IDs.
    fn sources(
        &mut self,
        default_input_name: Option<&str>,
    ) -> Result<(Vec<InputDevice>, Vec<u32>), AudioError> {
        let result = Rc::new(RefCell::new(Vec::new()));
        let monitors = Rc::new(RefCell::new(Vec::new()));
        let failed = Rc::new(Cell::new(false));
        let callback_result = Rc::clone(&result);
        let callback_monitors = Rc::clone(&monitors);
        let callback_failed = Rc::clone(&failed);
        let callback_default = default_input_name.map(str::to_owned);
        let operation = self
            .context
            .introspect()
            .get_source_info_list(move |item| match item {
                ListResult::Item(info) if info.monitor_of_sink.is_none() => {
                    let name = info
                        .name
                        .as_deref()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("input-{}", info.index));
                    callback_result.borrow_mut().push(InputDevice {
                        id: info.index,
                        name: name.clone(),
                        description: info
                            .description
                            .as_deref()
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("Input {}", info.index)),
                        volume_percent: volume_percent(info.volume.avg()),
                        muted: info.mute,
                        is_default: callback_default.as_deref() == Some(name.as_str()),
                    });
                }
                ListResult::Item(info) => callback_monitors.borrow_mut().push(info.index),
                ListResult::Error => callback_failed.set(true),
                ListResult::End => {}
            });
        self.drive_operation(&operation)?;
        if failed.get() {
            return Err(AudioError::new(
                AudioErrorKind::Protocol,
                "PulseAudio input discovery failed",
            ));
        }
        let inputs = result.borrow_mut().drain(..).collect();
        let monitors = monitors.borrow_mut().drain(..).collect();
        Ok((inputs, monitors))
    }

    /// Applications reading from sources; `monitors` marks system-audio capture.
    fn capture_streams(&mut self, monitors: &[u32]) -> Result<Vec<CaptureStream>, AudioError> {
        let result = Rc::new(RefCell::new(Vec::new()));
        let failed = Rc::new(Cell::new(false));
        let callback_result = Rc::clone(&result);
        let callback_failed = Rc::clone(&failed);
        let monitors = monitors.to_vec();
        let operation =
            self.context
                .introspect()
                .get_source_output_info_list(move |item| match item {
                    ListResult::Item(info) => {
                        callback_result.borrow_mut().push(CaptureStream {
                            id: info.index,
                            application_name: info
                                .proplist
                                .get_str(properties::APPLICATION_NAME)
                                .map(bounded_label),
                            application_id: application_identity(&info.proplist),
                            input_id: info.source,
                            from_monitor: monitors.contains(&info.source),
                            volume_percent: info
                                .has_volume
                                .then(|| volume_percent(info.volume.avg())),
                            volume_writable: info.has_volume && info.volume_writable,
                            muted: info.mute,
                            corked: info.corked,
                        });
                    }
                    ListResult::Error => callback_failed.set(true),
                    ListResult::End => {}
                });
        self.drive_operation(&operation)?;
        if failed.get() {
            Err(AudioError::new(
                AudioErrorKind::Protocol,
                "PulseAudio capture stream discovery failed",
            ))
        } else {
            Ok(result.borrow_mut().drain(..).collect())
        }
    }

    /// Reads the target's current channel volumes. Reading fresh before each
    /// write follows a channel count that changed since the last discovery.
    fn channel_volumes(&mut self, target: ChannelTarget) -> Result<ChannelVolumes, AudioError> {
        let volumes = Rc::new(RefCell::new(None));
        let failed = Rc::new(Cell::new(false));
        let (found, list_failed) = (Rc::clone(&volumes), Rc::clone(&failed));
        match target {
            ChannelTarget::Input(id) => {
                let operation =
                    self.context
                        .introspect()
                        .get_source_info_by_index(id, move |result| match result {
                            ListResult::Item(info) => *found.borrow_mut() = Some(info.volume),
                            ListResult::Error => list_failed.set(true),
                            ListResult::End => {}
                        });
                self.drive_operation(&operation)?;
            }
            ChannelTarget::Capture(id) => {
                let operation = self.context.introspect().get_source_output_info(
                    id,
                    move |result| match result {
                        ListResult::Item(info) => *found.borrow_mut() = Some(info.volume),
                        ListResult::Error => list_failed.set(true),
                        ListResult::End => {}
                    },
                );
                self.drive_operation(&operation)?;
            }
            ChannelTarget::Stream(id) => {
                let operation = self
                    .context
                    .introspect()
                    .get_sink_input_info(id, move |result| match result {
                        ListResult::Item(info) => *found.borrow_mut() = Some(info.volume),
                        ListResult::Error => list_failed.set(true),
                        ListResult::End => {}
                    });
                self.drive_operation(&operation)?;
            }
            ChannelTarget::Output(id) => {
                let operation = self.context.introspect().get_sink_info_by_index(
                    id,
                    move |result| match result {
                        ListResult::Item(info) => *found.borrow_mut() = Some(info.volume),
                        ListResult::Error => list_failed.set(true),
                        ListResult::End => {}
                    },
                );
                self.drive_operation(&operation)?;
            }
        }
        if failed.get() {
            return Err(AudioError::new(
                AudioErrorKind::Protocol,
                format!("failed to inspect {target}"),
            ));
        }
        let current = volumes.borrow_mut().take();
        current.filter(|volumes| volumes.len() > 0).ok_or_else(|| {
            AudioError::new(
                AudioErrorKind::Rejected,
                format!("{target} has no writable volume channels"),
            )
        })
    }
}

enum ChannelTarget {
    Input(u32),
    Capture(u32),
    Stream(u32),
    Output(u32),
}

impl fmt::Display for ChannelTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(id) => write!(formatter, "input {id}"),
            Self::Capture(id) => write!(formatter, "capture stream {id}"),
            Self::Stream(id) => write!(formatter, "stream {id}"),
            Self::Output(id) => write!(formatter, "output {id}"),
        }
    }
}

fn accepted(success: Option<bool>, message: impl FnOnce() -> String) -> Result<(), AudioError> {
    if success == Some(true) {
        Ok(())
    } else {
        Err(AudioError::new(AudioErrorKind::Rejected, message()))
    }
}

/// Indices of playback streams playing with `identity`.
pub fn application_streams(identity: &str) -> Result<Vec<u32>, AudioError> {
    if identity.is_empty() {
        return Ok(Vec::new());
    }
    let mut session = PulseSession::connect()?;
    Ok(session
        .streams()?
        .into_iter()
        .filter(|stream| stream.application_id.as_deref() == Some(identity))
        .map(|stream| stream.id)
        .collect())
}

/// `application.id`, else the process binary, else the application name; the
/// first value valid as a pinned-application key.
fn application_identity(proplist: &pulse::proplist::Proplist) -> Option<String> {
    [
        properties::APPLICATION_ID,
        properties::APPLICATION_PROCESS_BINARY,
        properties::APPLICATION_NAME,
    ]
    .into_iter()
    .filter_map(|key| proplist.get_str(key))
    .map(|value| value.trim().to_owned())
    .find(|value| kestrel_core::valid_audio_identity_list(std::slice::from_ref(value), 1))
}

/// Truncates a display label to the identity bound at a character boundary.
fn bounded_label(mut label: String) -> String {
    let mut end = label.len().min(kestrel_core::MAX_AUDIO_IDENTITY_BYTES);
    while !label.is_char_boundary(end) {
        end -= 1;
    }
    label.truncate(end);
    label
}

impl Drop for PulseSession {
    fn drop(&mut self) {
        self.context.disconnect();
    }
}

/// Converts server volume to a percentage while preserving amplification.
///
/// Values above the cap remain readable; rounding preserves set/read values.
fn volume_percent(volume: Volume) -> u8 {
    let percent = (u64::from(volume.0).saturating_mul(100) + u64::from(Volume::NORMAL.0) / 2)
        / u64::from(Volume::NORMAL.0);
    percent.min(u64::from(u8::MAX)) as u8
}

/// The raw server volume for a percentage, rounded as the server reads it back.
fn raw_volume(volume_percent: u8) -> u64 {
    (u64::from(Volume::NORMAL.0).saturating_mul(u64::from(volume_percent)) + 50) / 100
}

/// Builds channel volumes for a percentage, including amplification.
fn channel_volumes(channels: u8, volume_percent: u8) -> ChannelVolumes {
    let mut volumes = ChannelVolumes::default();
    volumes.set(
        channels,
        Volume(raw_volume(volume_percent).min(u64::from(u32::MAX)) as u32),
    );
    volumes
}

/// Scales a target's existing channel levels by one ratio, so their mean
/// becomes `volume_percent` and their relative balance survives a level change.
///
/// All-zero channels have no balance to keep and fall back to equal levels.
/// When the scale would push the loudest channel above the effective ceiling,
/// the whole ratio is clamped so that channel sits exactly on the ceiling and
/// the others keep their relative levels, which can leave the mean below the
/// request.
fn scale_channel_volumes(
    current: &ChannelVolumes,
    volume_percent: u8,
    ceiling_percent: u8,
) -> ChannelVolumes {
    let channels = current.len();
    let values = current.get();
    let total = values
        .iter()
        .fold(0u64, |sum, volume| sum.saturating_add(u64::from(volume.0)));
    if channels == 0 || total == 0 {
        return channel_volumes(channels, volume_percent);
    }

    let target = raw_volume(volume_percent);
    let capped = raw_volume(ceiling_percent.min(MAX_AUDIO_BOOST_PERCENT));
    let loudest = values
        .iter()
        .map(|volume| u64::from(volume.0))
        .max()
        .unwrap_or(0);
    let channel_count = u64::from(channels);
    // The ceiling binds when the loudest channel scaled to `target` over the
    // mean would pass it; clamp that channel's ratio to the ceiling and keep
    // the rest, which leaves the requested mean below the ceiling unreachable.
    let (numerator, denominator) = if loudest.saturating_mul(target).saturating_mul(channel_count)
        > capped.saturating_mul(total)
    {
        (capped, loudest)
    } else {
        (target.saturating_mul(channel_count), total)
    };

    let mut volumes = ChannelVolumes::default();
    volumes.set_len(channels);
    for (slot, volume) in volumes.get_mut().iter_mut().zip(values) {
        let scaled = (u64::from(volume.0)
            .saturating_mul(numerator)
            .saturating_add(denominator / 2))
            / denominator;
        *slot = Volume(scaled.min(capped).min(u64::from(u32::MAX)) as u32);
    }
    volumes
}

pub fn capability_for(discovery: &AudioDiscovery) -> CapabilityReport {
    let stream_count = discovery.streams.len();
    let output_count = discovery.outputs.len();
    let status = if output_count == 0 {
        CapabilityStatus::Limited {
            reason: "The audio server has no output devices.".to_string(),
        }
    } else if stream_count == 0 {
        CapabilityStatus::Limited {
            reason: "There are no active playback streams.".to_string(),
        }
    } else {
        CapabilityStatus::Supported
    };
    let mut report = CapabilityReport::new(
        FEATURE_ID,
        status,
        format!(
            "PulseAudio-compatible server exposes {output_count} outputs and {stream_count} active streams."
        ),
    )
    .with_selected_backend("PulseAudio-compatible protocol via libpulse")
    .with_alternative("Native PipeWire/WirePlumber graph adapter")
    .with_evidence(CapabilityEvidence::new(
        "output_count",
        output_count.to_string(),
    ))
    .with_evidence(CapabilityEvidence::new(
        "active_stream_count",
        stream_count.to_string(),
    ));
    if output_count == 0 || stream_count == 0 {
        report = report.with_remediation(if output_count == 0 {
            "Connect or enable an audio output device."
        } else {
            "Start playback in an application to expose a controllable stream."
        });
    }
    report
}

pub fn capability_for_discovery(
    discovery: &Result<AudioDiscovery, AudioError>,
) -> CapabilityReport {
    match discovery {
        Ok(discovery) => capability_for(discovery),
        Err(error) => capability_for_error(error),
    }
}

pub fn capability_for_error(error: &AudioError) -> CapabilityReport {
    CapabilityReport::new(
        FEATURE_ID,
        CapabilityStatus::Unsupported {
            reason: error.message.clone(),
        },
        "PulseAudio-compatible audio service is unavailable.",
    )
    .with_selected_backend("PulseAudio-compatible protocol via libpulse")
    .with_alternative("Native PipeWire/WirePlumber graph adapter")
    .with_remediation(
        "Start PulseAudio or PipeWire's PulseAudio compatibility service for this user session.",
    )
    .with_evidence(CapabilityEvidence::new(
        "error_kind",
        format!("{:?}", error.kind),
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        AudioBackend, AudioDiscovery, AudioErrorKind, AudioServer, InputDevice, InputDiscovery,
        OutputDevice, OutputKind, OutputPort, PortAvailability, PulseAudioBackend,
        capability_for_discovery, channel_volumes, microphone_capability_for,
        microphone_capability_for_error, output_kind, port_availability, raw_volume,
        scale_channel_volumes, volume_percent,
    };
    use kestrel_core::{CapabilityStatus, MAX_AUDIO_BOOST_PERCENT};
    use libpulse_binding::{
        def::PortAvailable,
        volume::{ChannelVolumes, Volume},
    };

    fn output(output_id: u32) -> OutputDevice {
        OutputDevice {
            id: output_id,
            name: format!("output-{output_id}"),
            description: format!("Output {output_id}"),
            volume_percent: 50,
            muted: false,
            is_default: output_id == 1,
            card_name: Some("Built-in Audio".to_string()),
            port_description: Some("Headphones".to_string()),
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

    #[test]
    fn port_availability_maps_the_server_jack_detection() {
        for (available, expected) in [
            (PortAvailable::Unknown, PortAvailability::Unknown),
            (PortAvailable::Yes, PortAvailability::Available),
            (PortAvailable::No, PortAvailability::Unavailable),
        ] {
            assert_eq!(port_availability(available), expected, "{available:?}");
        }
    }

    #[test]
    fn output_kind_classifies_bus_form_factor_and_port() {
        for (form_factor, bus, port, expected) in [
            (
                Some("headphones"),
                Some("bluetooth"),
                Some("analog-output"),
                OutputKind::Bluetooth,
            ),
            (None, Some("BLUETOOTH"), None, OutputKind::Bluetooth),
            (
                Some("speaker"),
                None,
                Some("hdmi-output-0"),
                OutputKind::Display,
            ),
            (
                Some("speaker"),
                None,
                Some("DisplayPort-1"),
                OutputKind::Display,
            ),
            (Some("headphone"), None, None, OutputKind::Headphones),
            (Some("HEADSET"), None, None, OutputKind::Headphones),
            (None, None, Some("front-headphone"), OutputKind::Headphones),
            (Some("tv"), None, None, OutputKind::Display),
            (Some("speaker"), None, None, OutputKind::Speakers),
            (Some("internal"), None, None, OutputKind::Speakers),
            (None, None, Some("analog-speaker"), OutputKind::Speakers),
            (None, None, None, OutputKind::Unknown),
            (Some("car"), Some("usb"), Some("aux"), OutputKind::Unknown),
        ] {
            assert_eq!(
                output_kind(form_factor, bus, port),
                expected,
                "form_factor {form_factor:?} bus {bus:?} port {port:?}"
            );
        }
    }

    #[test]
    fn volume_conversion_preserves_amplification_up_to_the_type_bound() {
        for (volume, expected) in [
            (Volume::MUTED.0, 0),
            (Volume::NORMAL.0, 100),
            (Volume::NORMAL.0 / 2, 50),
            (Volume::NORMAL.0 + Volume::NORMAL.0 / 2, 150),
            (u32::MAX, u8::MAX),
        ] {
            assert_eq!(volume_percent(Volume(volume)), expected, "volume {volume}");
        }
    }

    /// Builds per-channel volumes from the percentage each channel carries.
    fn channels(percentages: &[u8]) -> ChannelVolumes {
        let mut volumes = ChannelVolumes::default();
        volumes.set_len(percentages.len() as u8);
        for (slot, percent) in volumes.get_mut().iter_mut().zip(percentages) {
            *slot = Volume(raw_volume(*percent) as u32);
        }
        volumes
    }

    #[test]
    fn channel_volumes_carry_amplification_and_respect_the_hard_cap() {
        let boosted = channel_volumes(2, MAX_AUDIO_BOOST_PERCENT);
        assert!(boosted.avg().0 > Volume::NORMAL.0);

        let unamplified = channel_volumes(2, 100);
        assert_eq!(unamplified.avg().0, Volume::NORMAL.0);
        assert_eq!(unamplified.len(), 2);

        // A balanced 150% channel clipped at the cap still matches the equal
        // volumes the hard cap allows.
        let clamped = scale_channel_volumes(
            &channels(&[150, 50]),
            MAX_AUDIO_BOOST_PERCENT,
            MAX_AUDIO_BOOST_PERCENT,
        );
        assert_eq!(clamped.max().0, boosted.get()[0].0);
    }

    #[test]
    fn scaled_channel_volumes_keep_balance_and_show_the_target_mean() {
        let current = channels(&[100, 50]);
        let scaled = scale_channel_volumes(&current, 80, MAX_AUDIO_BOOST_PERCENT);
        let [louder, quieter] = scaled.get() else {
            panic!("both channels survive the change");
        };

        assert!(louder.0 > quieter.0, "the louder channel stays louder");
        assert!(
            quieter.0 * 2 + quieter.0 / 2 > louder.0,
            "the two-to-one balance is roughly kept"
        );
        assert_eq!(
            volume_percent(scaled.avg()),
            80,
            "the shown level is the mean of the scaled channels"
        );
    }

    #[test]
    fn scaling_each_level_settles_on_the_target_mean() {
        for target in [0, 25, 50, 80, 100, 110] {
            let scaled =
                scale_channel_volumes(&channels(&[100, 50]), target, MAX_AUDIO_BOOST_PERCENT);
            assert!(
                volume_percent(scaled.avg()).abs_diff(target) <= 1,
                "a {target}% request shows {}%",
                volume_percent(scaled.avg())
            );
        }
    }

    #[test]
    fn the_configured_ceiling_bounds_the_loudest_channel() {
        let scaled = scale_channel_volumes(&channels(&[100, 50]), 100, 100);

        assert_eq!(
            volume_percent(scaled.get()[0]),
            100,
            "the loud channel sits on the configured ceiling"
        );
        assert_eq!(
            volume_percent(scaled.get()[1]),
            50,
            "the quiet channel keeps its balance"
        );
        assert_eq!(
            volume_percent(scaled.avg()),
            75,
            "the mean falls below the request rather than amplifying"
        );
    }

    #[test]
    fn amplification_up_to_the_ceiling_keeps_balance() {
        let scaled = scale_channel_volumes(&channels(&[100, 50]), 100, MAX_AUDIO_BOOST_PERCENT);

        assert_eq!(volume_percent(scaled.get()[0]), 133);
        assert_eq!(volume_percent(scaled.get()[1]), 67);
        assert_eq!(volume_percent(scaled.avg()), 100);
    }

    #[test]
    fn a_balanced_stream_reaches_the_request_within_the_ceiling() {
        for (ceiling, target) in [(100, 100), (150, 120), (150, 150)] {
            let scaled = scale_channel_volumes(&channels(&[80, 80]), target, ceiling);
            let [left, right] = scaled.get() else {
                panic!("both channels survive the change");
            };

            assert_eq!(
                (volume_percent(*left), volume_percent(*right)),
                (target, target),
                "a balanced stream reaches {target}% under a {ceiling}% ceiling"
            );
        }
    }

    #[test]
    fn a_scaled_channel_never_passes_the_hard_cap() {
        let scaled = scale_channel_volumes(
            &channels(&[150, 50]),
            MAX_AUDIO_BOOST_PERCENT,
            MAX_AUDIO_BOOST_PERCENT,
        );

        assert_eq!(
            volume_percent(scaled.max()),
            MAX_AUDIO_BOOST_PERCENT,
            "the loudest channel lands exactly on the cap"
        );
        assert_eq!(
            volume_percent(scaled.get()[1]),
            50,
            "the quiet channel keeps its relative level"
        );
        assert_eq!(volume_percent(scaled.avg()), 100);
    }

    #[test]
    fn zeroed_channels_fall_back_to_equal_levels() {
        let scaled = scale_channel_volumes(&channels(&[0, 0]), 40, MAX_AUDIO_BOOST_PERCENT);

        assert_eq!(volume_percent(scaled.get()[0]), 40);
        assert_eq!(volume_percent(scaled.get()[1]), 40);
    }

    #[test]
    fn a_single_channel_scales_to_the_requested_level() {
        let scaled = scale_channel_volumes(&channels(&[30]), 70, MAX_AUDIO_BOOST_PERCENT);

        assert_eq!(scaled.len(), 1);
        assert_eq!(volume_percent(scaled.get()[0]), 70);
    }

    #[test]
    fn scaling_follows_the_channel_count_it_reads() {
        for count in [1usize, 2, 6] {
            let current = channels(&[50; 6][..count]);
            assert_eq!(
                usize::from(scale_channel_volumes(&current, 75, MAX_AUDIO_BOOST_PERCENT).len()),
                count
            );
        }
    }

    #[test]
    fn every_percentage_round_trips_through_server_volumes() {
        for percent in 0..=MAX_AUDIO_BOOST_PERCENT {
            let volumes = channel_volumes(2, percent);
            assert_eq!(
                volume_percent(volumes.avg()),
                percent,
                "{percent}% must survive a set/read round trip"
            );
        }
    }

    #[test]
    fn adapter_rejects_volume_above_the_amplification_cap_before_connecting() {
        let error = PulseAudioBackend::new()
            .set_stream_volume(1, MAX_AUDIO_BOOST_PERCENT + 1, MAX_AUDIO_BOOST_PERCENT)
            .expect_err("volume above the amplification cap is rejected");

        assert_eq!(error.kind, AudioErrorKind::Rejected);
    }

    #[test]
    fn adapter_rejects_volume_above_the_configured_ceiling_before_connecting() {
        let error = PulseAudioBackend::new()
            .set_stream_volume(1, 120, 100)
            .expect_err("volume above the configured ceiling is rejected");

        assert_eq!(error.kind, AudioErrorKind::Rejected);
        assert!(
            error.message.contains("100%"),
            "the error names the effective maximum: {}",
            error.message
        );
    }

    #[test]
    fn reachable_server_without_streams_is_limited_not_unavailable() {
        let report = capability_for_discovery(&Ok(AudioDiscovery {
            server: AudioServer {
                server_name: Some("PulseAudio".to_string()),
                default_output_name: Some("output-1".to_string()),
            },
            outputs: vec![output(1)],
            streams: Vec::new(),
        }));

        assert!(matches!(report.status, CapabilityStatus::Limited { .. }));
        assert_eq!(report.evidence[1].value, "0");
    }
    fn input(id: u32, muted: bool) -> InputDevice {
        InputDevice {
            id,
            name: format!("private-source-{id}"),
            description: format!("Private source {id}"),
            volume_percent: 100,
            muted,
            is_default: id == 1,
        }
    }

    #[test]
    fn microphone_capability_reports_supported_and_sanitized_evidence() {
        let report = microphone_capability_for(&InputDiscovery {
            default_input_name: Some("private-source-1".to_string()),
            inputs: vec![input(1, true), input(2, false)],
            streams: Vec::new(),
        });
        assert!(matches!(report.status, CapabilityStatus::Supported));
        assert_eq!(report.evidence[0].key, "input_count");
        assert_eq!(report.evidence[0].value, "2");
        assert_eq!(report.evidence[1].key, "muted_input_count");
        assert_eq!(report.evidence[1].value, "1");
        let evidence = report
            .evidence
            .iter()
            .map(|item| format!("{}{}", item.key, item.value))
            .collect::<String>();
        assert!(!evidence.contains("private-source"));
        assert!(!evidence.contains("Private source"));
    }

    #[test]
    fn microphone_capability_reports_limited_without_inputs() {
        let report = microphone_capability_for(&InputDiscovery {
            default_input_name: None,
            inputs: Vec::new(),
            streams: Vec::new(),
        });
        assert!(matches!(report.status, CapabilityStatus::Limited { .. }));
        assert!(report.remediation.is_some());
    }

    #[test]
    fn microphone_capability_reports_unsupported_errors() {
        let report = microphone_capability_for_error(&super::AudioError {
            kind: AudioErrorKind::Unavailable,
            message: "backend unavailable".to_string(),
        });
        assert!(matches!(
            report.status,
            CapabilityStatus::Unsupported { .. }
        ));
        assert_eq!(report.evidence[0].key, "error_kind");
        assert!(!report.evidence[0].value.contains("private-source"));
    }
}
