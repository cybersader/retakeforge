//! Capture wire v2. The picker supplies catalog keys, never paths, commands or options.
use super::ffmpeg::{Ffmpeg, System};
use crate::{
    delay::{playhead::VerifiedBinding, wire::decimal},
    AppState,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[derive(Deserialize, Debug)]
#[cfg_attr(test, derive(Serialize))]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(crate) enum CaptureRequest {
    List {},
    /// Cheap enough to ask every second. Opens no camera and waits for none.
    Look {},
    Start {
        #[serde(with = "decimal")]
        catalog_epoch: u64,
        device_id: String,
        mode_id: String,
        audio_mode: AudioMode,
        #[serde(default)]
        source_kind: SourceKind,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deinterlace: bool,
    },
    Status {},
    Stop {
        #[serde(with = "decimal")]
        run_id: u64,
    },
    ProbeStart {
        #[serde(with = "decimal")]
        catalog_epoch: u64,
        device_id: String,
        mode_id: String,
        duration_secs: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        deinterlace: bool,
    },
    ProbeStatus {},
    ProbeCancel {
        #[serde(with = "decimal")]
        probe_id: u64,
    },
}

#[cfg(test)]
impl Serialize for CaptureRequest {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        CaptureRequest::serialize(self, s)
    }
}

impl<'de> Deserialize<'de> for CaptureRequest {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> serde::de::Visitor<'de> for Object {
            type Value = CaptureRequest;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a capture request object")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                map: M,
            ) -> Result<Self::Value, M::Error> {
                CaptureRequest::deserialize(serde::de::value::MapAccessDeserializer::new(map))
            }
        }
        d.deserialize_map(Object)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub(crate) enum SourceKind {
    #[default]
    Direct,
}
impl TryFrom<String> for SourceKind {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "direct" => Ok(Self::Direct),
            _ => Err("invalid capture SourceKind"),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub(crate) enum AudioMode {
    SilentSynthetic,
    RealPaired,
}
impl TryFrom<String> for AudioMode {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "silent_synthetic" => Ok(Self::SilentSynthetic),
            "real_paired" => Ok(Self::RealPaired),
            _ => Err("invalid capture AudioMode"),
        }
    }
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    #[default]
    Idle,
    Opening,
    Warming,
    Streaming,
    Lost,
    Stopped,
}
#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reject {
    Denied,
    StaleCatalog,
    StaleRun,
    DeviceUnavailable,
    UnsupportedMode,
    UnsupportedPlatform,
    Busy,
    Unavailable,
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Serialize, Debug, Clone, Default)]
pub(crate) struct Status {
    pub run_id: Option<String>,
    pub state: Phase,
    pub source_kind: Option<SourceKind>,
    pub device_name: Option<String>,
    pub mode_label: Option<String>,
    #[serde(serialize_with = "audio_provenance")]
    #[cfg_attr(test, serde(deserialize_with = "parse_provenance"))]
    pub audio_provenance: Option<AudioMode>,
    pub encoder: Option<Cow<'static, str>>,
    pub detail: Option<Cow<'static, str>>,
}
#[cfg(test)]
fn parse_provenance<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<AudioMode>, D::Error> {
    let mode = String::deserialize(d)?;
    if mode == "none" {
        Ok(None)
    } else {
        AudioMode::try_from(mode)
            .map(Some)
            .map_err(serde::de::Error::custom)
    }
}
fn audio_provenance<S: serde::Serializer>(
    mode: &Option<AudioMode>,
    s: S,
) -> Result<S::Ok, S::Error> {
    match mode {
        Some(m) => m.serialize(s),
        None => s.serialize_str("none"),
    }
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Serialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum CaptureReply {
    Disabled {},
    Devices {
        #[serde(with = "decimal")]
        catalog_epoch: u64,
        devices: Vec<CaptureDeviceDto>,
        ffmpeg: Ffmpeg,
        system: System,
        deinterlace_available: bool,
    },
    Seen {
        obs: ObsVideo,
        /// Changes when a camera is plugged in or pulled out. Absent where nobody can tell cheaply.
        cameras: Option<String>,
    },
    Status(Status),
    Probe(ProbeStatusDto),
    Rejected {
        reason: Reject,
        detail: Option<Cow<'static, str>>,
    },
}
impl From<Reject> for CaptureReply {
    fn from(reason: Reject) -> Self {
        Self::Rejected {
            reason,
            detail: None,
        }
    }
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ObsVideo {
    None,
    Arriving,
    PortBusy,
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaptureDeviceDto {
    pub device_id: String,
    pub name: String,
    pub subtitle: String,
    pub modes: Vec<CaptureModeDto>,
}
#[cfg_attr(test, derive(Deserialize))]
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaptureModeDto {
    pub mode_id: String,
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub pixel_format: Cow<'static, str>,
    pub copy_eligible: bool,
    pub supported: bool,
    pub unsupported_reason: Option<Cow<'static, str>>,
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProbePhase {
    #[default]
    Idle,
    Running,
    Passed,
    Fallback,
    Failed,
    Cancelled,
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProbeVerdict {
    Pass,
    Fallback,
    Fail,
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AttemptOutcome {
    Passed,
    Failed,
    Skipped,
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProbeIssue {
    FrameRateDrop,
    GopTooShort,
    GopTooLong,
    StreamInterrupted,
    IncompatibleStream,
    EncoderUnavailable,
    HdmiNotMirrored,
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ProbeAttemptDto {
    pub encoder: Cow<'static, str>,
    pub outcome: AttemptOutcome,
    pub reason: Option<Cow<'static, str>>,
}

#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct ProbeStatusDto {
    pub probe_id: Option<String>,
    pub state: ProbePhase,
    pub device_name: Option<String>,
    pub mode_label: Option<String>,
    pub target_secs: u32,
    pub elapsed_secs: u32,
    pub verdict: Option<ProbeVerdict>,
    pub selected_encoder: Option<Cow<'static, str>>,
    pub fallback_used: bool,
    pub measured_fps_x100: Option<u32>,
    pub min_gop_ms: Option<u32>,
    pub max_gop_ms: Option<u32>,
    pub sealed_gops: u32,
    pub dropped_or_gap_events: u32,
    pub hdmi_mirror_ready: Option<bool>,
    pub attempts: Vec<ProbeAttemptDto>,
    pub issues: Vec<ProbeIssue>,
    pub summary: Option<Cow<'static, str>>,
    pub report_json: Option<String>,
}

#[tauri::command]
pub(crate) async fn capture_step(
    request: CaptureRequest,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, AppState>,
) -> Result<CaptureReply, String> {
    let Some(service) = state.capture.as_ref().cloned() else {
        return Ok(CaptureReply::Disabled {});
    };
    let Some(binding) = VerifiedBinding::verify(&window) else {
        tracing::warn!(name: "rf.capture_refused", code=?Reject::Denied);
        return Ok(Reject::Denied.into());
    };
    let mirror = match request {
        CaptureRequest::ProbeStart { .. } | CaptureRequest::ProbeStatus {} => {
            binding.hdmi_mirror_ready()
        }
        _ => None,
    };
    // Device discovery and bounded shutdown must not block the webview or an async worker.
    tauri::async_runtime::spawn_blocking(move || {
        service
            .step_with_mirror(request, mirror)
            .inspect_err(|reason| tracing::warn!(name: "rf.capture_refused", code=?reason))
            .unwrap_or_else(Into::into)
    })
    .await
    .map_err(|_| "Capture service unavailable".into())
}
