//! Camera selection and preflight only. The existing RTMP server owns the listener
//! and publisher lease; a usable adapter is not evidence that video is arriving.
use super::ExtraFields;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IngestSourceKind {
    #[default]
    ObsRtmp,
    UvcUsb,
    HdmiCapture,
    RtspIp,
    #[serde(rename = "phone-webrtc")]
    PhoneWebRtc,
}

/// Keep adapter settings when the coach switches inputs. Only the selected
/// adapter interprets its fields; future adapter settings survive a JSON save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IngestSourceSpec {
    pub kind: IngestSourceKind,
    pub obs_host: String,
    pub obs_port: u16,
    pub obs_stream_key: String,
    #[serde(flatten)]
    pub extra: ExtraFields,
}

impl Default for IngestSourceSpec {
    fn default() -> Self {
        Self {
            kind: IngestSourceKind::ObsRtmp,
            obs_host: "127.0.0.1".into(),
            obs_port: 1935,
            obs_stream_key: "retake".into(),
            extra: ExtraFields::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IngestAvailability {
    Available,
    Unimplemented,
    MissingDependency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyframeControl {
    ObsEncoder,
    DeviceDependent,
    RemoteEncoder,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestDescriptor {
    pub kind: IngestSourceKind,
    pub availability: IngestAvailability,
    pub keyframe_control: KeyframeControl,
    /// Host-local connection, not merely capable of working without internet.
    pub local_only: bool,
    /// Design targets, not a hardware qualification list.
    pub target_platforms: &'static [&'static str],
}

pub trait CameraIngestBackend: Sync {
    fn kind(&self) -> IngestSourceKind {
        self.descriptor().kind
    }
    fn descriptor(&self) -> IngestDescriptor;
    fn validate_spec(&self, spec: &IngestSourceSpec) -> Result<(), &'static str>;
    fn health_summary(&self) -> &'static str;
}

pub struct ObsRtmpIngestBackend;

impl CameraIngestBackend for ObsRtmpIngestBackend {
    fn descriptor(&self) -> IngestDescriptor {
        IngestDescriptor {
            kind: IngestSourceKind::ObsRtmp,
            availability: IngestAvailability::Available,
            keyframe_control: KeyframeControl::ObsEncoder,
            local_only: true,
            target_platforms: &["N100", "Linux", "Windows", "macOS"],
        }
    }

    fn validate_spec(&self, spec: &IngestSourceSpec) -> Result<(), &'static str> {
        if spec.kind != self.kind() {
            return Err("Expected an OBS RTMP source");
        }
        // rtmp/server.rs binds exactly 127.0.0.1, not all loopback addresses.
        if spec.obs_host != "127.0.0.1" && !spec.obs_host.eq_ignore_ascii_case("localhost") {
            return Err("OBS must stream to localhost or 127.0.0.1");
        }
        if spec.obs_port == 0 {
            return Err("Use the nonzero port shown by the local RTMP listener");
        }
        let key = &spec.obs_stream_key;
        if key.is_empty() || key.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("Enter an OBS stream key without whitespace or control characters");
        }
        Ok(())
    }

    fn health_summary(&self) -> &'static str {
        "Local RTMP receiver included. Check the bound port and incoming video separately."
    }
}

struct PlannedIngest(IngestSourceKind);

impl CameraIngestBackend for PlannedIngest {
    fn descriptor(&self) -> IngestDescriptor {
        let local_only = matches!(
            self.0,
            IngestSourceKind::UvcUsb | IngestSourceKind::HdmiCapture
        );
        IngestDescriptor {
            kind: self.0,
            availability: IngestAvailability::Unimplemented,
            keyframe_control: if local_only {
                KeyframeControl::DeviceDependent
            } else {
                KeyframeControl::RemoteEncoder
            },
            local_only,
            target_platforms: &["Pi 5", "N100", "Linux", "Windows", "macOS"],
        }
    }

    fn validate_spec(&self, _: &IngestSourceSpec) -> Result<(), &'static str> {
        Err(self.health_summary())
    }

    fn health_summary(&self) -> &'static str {
        "Direct ingest for this camera is not implemented. Use OBS RTMP."
    }
}

pub struct IngestRegistry;

impl IngestRegistry {
    const ALL: [IngestSourceKind; 5] = [
        IngestSourceKind::ObsRtmp,
        IngestSourceKind::UvcUsb,
        IngestSourceKind::HdmiCapture,
        IngestSourceKind::RtspIp,
        IngestSourceKind::PhoneWebRtc,
    ];

    pub fn get(kind: IngestSourceKind) -> &'static dyn CameraIngestBackend {
        use IngestSourceKind::*;
        match kind {
            ObsRtmp => &ObsRtmpIngestBackend,
            UvcUsb => &PlannedIngest(UvcUsb),
            HdmiCapture => &PlannedIngest(HdmiCapture),
            RtspIp => &PlannedIngest(RtspIp),
            PhoneWebRtc => &PlannedIngest(PhoneWebRtc),
        }
    }

    pub fn descriptors() -> Vec<IngestDescriptor> {
        Self::ALL
            .into_iter()
            .map(|kind| Self::get(kind).descriptor())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_obs_is_available_and_planned_inputs_fail_preflight() {
        let descriptors = IngestRegistry::descriptors();
        assert_eq!(descriptors.len(), 5);
        for (index, descriptor) in descriptors.iter().enumerate() {
            let kind = descriptor.kind;
            assert!(!descriptors[..index].iter().any(|d| d.kind == kind));
            let backend = IngestRegistry::get(kind);
            assert_eq!(backend.kind(), kind);
            assert!(!backend.health_summary().is_empty());
            let spec = IngestSourceSpec {
                kind,
                ..Default::default()
            };
            if kind == IngestSourceKind::ObsRtmp {
                assert_eq!(descriptor.availability, IngestAvailability::Available);
                assert_eq!(descriptor.keyframe_control, KeyframeControl::ObsEncoder);
                assert!(descriptor.local_only);
                backend.validate_spec(&spec).unwrap();
            } else {
                assert_eq!(descriptor.availability, IngestAvailability::Unimplemented);
                assert_eq!(backend.validate_spec(&spec), Err(backend.health_summary()));
                assert!(descriptor.target_platforms.contains(&"Pi 5"));
                assert_eq!(
                    descriptor.local_only,
                    matches!(
                        kind,
                        IngestSourceKind::UvcUsb | IngestSourceKind::HdmiCapture
                    )
                );
            }
        }
    }

    #[test]
    fn obs_accepts_the_actual_listener_port_but_not_a_remote_host() {
        let mut spec = IngestSourceSpec {
            obs_host: "LOCALHOST".into(),
            obs_port: 1936,
            ..Default::default()
        };
        assert!(ObsRtmpIngestBackend.validate_spec(&spec).is_ok());
        for host in [
            "",
            "0.0.0.0",
            "::1",
            "127.0.0.2",
            "localhost.example",
            "192.168.0.2",
        ] {
            spec.obs_host = host.into();
            assert!(ObsRtmpIngestBackend.validate_spec(&spec).is_err());
        }
    }

    #[test]
    fn obs_rejects_wrong_kind_zero_port_and_invalid_keys() {
        let mut spec = IngestSourceSpec {
            kind: IngestSourceKind::RtspIp,
            ..Default::default()
        };
        assert!(ObsRtmpIngestBackend.validate_spec(&spec).is_err());
        spec.kind = IngestSourceKind::ObsRtmp;
        spec.obs_port = 0;
        assert!(ObsRtmpIngestBackend.validate_spec(&spec).is_err());
        spec.obs_port = 1935;
        for key in ["", "  ", "a\nb", "a\0b"] {
            spec.obs_stream_key = key.into();
            assert!(ObsRtmpIngestBackend.validate_spec(&spec).is_err());
        }
    }
}
