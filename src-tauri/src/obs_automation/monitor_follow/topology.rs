use super::controller::{LogicalRect, TopologyFingerprint, TopologyRevision};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const PLATFORM_TOPOLOGY_PROTOCOL_VERSION: u32 = 1;
const MAX_OUTPUTS: usize = 32;
const MAX_ID_CHARS: usize = 256;
const MAX_LABEL_CHARS: usize = 80;
const MAX_LOGICAL_COORDINATE: i64 = 1_000_000;
const MAX_LOGICAL_SIZE: i64 = 1_000_000;
const MAX_DEVICE_PIXEL_RATIO: f64 = 16.0;
const MAX_TOPOLOGY_JSON_BYTES: usize = 64 * 1024;

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PlatformOutputFact {
    pub output_id: String,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub serial_number: Option<String>,
    pub logical_bounds: LogicalRect,
    pub device_pixel_ratio: f64,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PlatformTopologyReport {
    pub protocol_version: u32,
    pub outputs: Vec<PlatformOutputFact>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub(crate) struct OpaqueOutputKey(pub String);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CanonicalOutput {
    pub key: OpaqueOutputKey,
    pub label: String,
    pub logical_bounds: LogicalRect,
    pub device_pixel_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CanonicalTopology {
    pub fingerprint: TopologyFingerprint,
    pub outputs: BTreeMap<OpaqueOutputKey, CanonicalOutput>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VersionedTopology {
    pub revision: TopologyRevision,
    pub topology: CanonicalTopology,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TopologyError {
    #[error("The platform sensor topology payload is too large.")]
    PayloadTooLarge,
    #[error("The platform sensor topology payload is malformed.")]
    MalformedPayload,
    #[error("The platform sensor protocol version is not supported.")]
    UnsupportedProtocol,
    #[error("The platform sensor must report at least one output.")]
    NoOutputs,
    #[error("The platform sensor reported too many outputs.")]
    TooManyOutputs,
    #[error("A platform output has an invalid local identifier.")]
    InvalidOutputId,
    #[error("Platform output identifiers must be unique.")]
    DuplicateOutputId,
    #[error("A platform output is missing complete local identity evidence.")]
    IncompleteIdentity,
    #[error("A platform output contains invalid local identity evidence.")]
    InvalidIdentity,
    #[error("A platform output has invalid logical geometry.")]
    InvalidGeometry,
    #[error("A platform output has an invalid device pixel ratio.")]
    InvalidDevicePixelRatio,
    #[error("Platform output rectangles overlap or mirror each other.")]
    AmbiguousGeometry,
    #[error("The topology revision counter is exhausted.")]
    RevisionExhausted,
}

#[derive(Default)]
pub(crate) struct TopologyTracker {
    current: Option<VersionedTopology>,
    last_revision: TopologyRevision,
}

impl TopologyTracker {
    pub(crate) fn apply(
        &mut self,
        report: PlatformTopologyReport,
    ) -> Result<VersionedTopology, TopologyError> {
        let topology = canonicalize(report)?;
        if let Some(current) = &self.current {
            if current.topology.fingerprint == topology.fingerprint {
                return Ok(current.clone());
            }
        }

        let revision = TopologyRevision(
            self.last_revision
                .0
                .checked_add(1)
                .ok_or(TopologyError::RevisionExhausted)?,
        );
        let next = VersionedTopology { revision, topology };
        self.last_revision = revision;
        self.current = Some(next.clone());
        Ok(next)
    }

    pub(crate) fn current(&self) -> Option<&VersionedTopology> {
        self.current.as_ref()
    }

    pub(crate) fn clear(&mut self) {
        self.current = None;
    }
}

pub(crate) fn parse_report_json(payload: &str) -> Result<PlatformTopologyReport, TopologyError> {
    if payload.len() > MAX_TOPOLOGY_JSON_BYTES {
        return Err(TopologyError::PayloadTooLarge);
    }
    serde_json::from_str(payload).map_err(|_| TopologyError::MalformedPayload)
}

pub(crate) fn canonicalize(
    report: PlatformTopologyReport,
) -> Result<CanonicalTopology, TopologyError> {
    if report.protocol_version != PLATFORM_TOPOLOGY_PROTOCOL_VERSION {
        return Err(TopologyError::UnsupportedProtocol);
    }
    if report.outputs.is_empty() {
        return Err(TopologyError::NoOutputs);
    }
    if report.outputs.len() > MAX_OUTPUTS {
        return Err(TopologyError::TooManyOutputs);
    }

    let mut local_ids = BTreeSet::new();
    let mut outputs = BTreeMap::new();
    for fact in report.outputs {
        let output_id = validate_local_text(&fact.output_id, TopologyError::InvalidOutputId)?;
        if !local_ids.insert(output_id.clone()) {
            return Err(TopologyError::DuplicateOutputId);
        }
        let manufacturer = require_identity(fact.manufacturer)?;
        let model = require_identity(fact.model)?;
        let serial_number = require_identity(fact.serial_number)?;
        validate_geometry(fact.logical_bounds)?;
        validate_device_pixel_ratio(fact.device_pixel_ratio)?;

        let key = OpaqueOutputKey(format!(
            "rf-output-{}",
            digest_hex(&encode_fields(&[
                b"retakeforge-output-identity-v1",
                output_id.as_bytes(),
                manufacturer.as_bytes(),
                model.as_bytes(),
                serial_number.as_bytes(),
            ]))
        ));
        let output = CanonicalOutput {
            key: key.clone(),
            label: sanitize_label(&output_id),
            logical_bounds: fact.logical_bounds,
            device_pixel_ratio: fact.device_pixel_ratio,
        };
        if outputs.insert(key, output).is_some() {
            return Err(TopologyError::InvalidIdentity);
        }
    }

    let ordered: Vec<_> = outputs.values().collect();
    for (index, output) in ordered.iter().enumerate() {
        if ordered
            .iter()
            .skip(index + 1)
            .any(|other| overlaps(output.logical_bounds, other.logical_bounds))
        {
            return Err(TopologyError::AmbiguousGeometry);
        }
    }

    let mut canonical = Vec::new();
    append_field(&mut canonical, b"retakeforge-platform-topology-v1");
    append_field(
        &mut canonical,
        &PLATFORM_TOPOLOGY_PROTOCOL_VERSION.to_be_bytes(),
    );
    for output in outputs.values() {
        append_field(&mut canonical, output.key.0.as_bytes());
        append_field(&mut canonical, &output.logical_bounds.x.to_be_bytes());
        append_field(&mut canonical, &output.logical_bounds.y.to_be_bytes());
        append_field(&mut canonical, &output.logical_bounds.width.to_be_bytes());
        append_field(&mut canonical, &output.logical_bounds.height.to_be_bytes());
        append_field(
            &mut canonical,
            &output.device_pixel_ratio.to_bits().to_be_bytes(),
        );
    }

    Ok(CanonicalTopology {
        fingerprint: TopologyFingerprint(format!("sha256:{}", digest_hex(&canonical))),
        outputs,
    })
}

fn require_identity(value: Option<String>) -> Result<String, TopologyError> {
    let value = value.ok_or(TopologyError::IncompleteIdentity)?;
    validate_local_text(&value, TopologyError::InvalidIdentity)
}

fn validate_local_text(value: &str, error: TopologyError) -> Result<String, TopologyError> {
    let value = value.trim();
    if value.is_empty()
        || value.chars().count() > MAX_ID_CHARS
        || value
            .chars()
            .any(|character| character.is_control() || is_bidi_control(character))
    {
        return Err(error);
    }
    Ok(value.to_string())
}

fn validate_geometry(rect: LogicalRect) -> Result<(), TopologyError> {
    let x = i64::from(rect.x);
    let y = i64::from(rect.y);
    let width = i64::from(rect.width);
    let height = i64::from(rect.height);
    if width <= 0
        || height <= 0
        || x.abs() > MAX_LOGICAL_COORDINATE
        || y.abs() > MAX_LOGICAL_COORDINATE
        || width > MAX_LOGICAL_SIZE
        || height > MAX_LOGICAL_SIZE
        || (x + width).abs() > MAX_LOGICAL_COORDINATE + MAX_LOGICAL_SIZE
        || (y + height).abs() > MAX_LOGICAL_COORDINATE + MAX_LOGICAL_SIZE
    {
        return Err(TopologyError::InvalidGeometry);
    }
    Ok(())
}

fn validate_device_pixel_ratio(value: f64) -> Result<(), TopologyError> {
    if !value.is_finite() || value <= 0.0 || value > MAX_DEVICE_PIXEL_RATIO {
        return Err(TopologyError::InvalidDevicePixelRatio);
    }
    Ok(())
}

fn overlaps(left: LogicalRect, right: LogicalRect) -> bool {
    let left_right = i64::from(left.x) + i64::from(left.width);
    let left_bottom = i64::from(left.y) + i64::from(left.height);
    let right_right = i64::from(right.x) + i64::from(right.width);
    let right_bottom = i64::from(right.y) + i64::from(right.height);
    i64::from(left.x) < right_right
        && i64::from(right.x) < left_right
        && i64::from(left.y) < right_bottom
        && i64::from(right.y) < left_bottom
}

fn sanitize_label(value: &str) -> String {
    let mut label = String::new();
    let mut previous_space = false;
    for character in value.chars() {
        let character = match character {
            '\u{2013}' | '\u{2014}' => '-',
            value if value.is_control() || is_bidi_control(value) => ' ',
            value => value,
        };
        if character.is_whitespace() {
            if !previous_space && !label.is_empty() {
                label.push(' ');
            }
            previous_space = true;
        } else {
            label.push(character);
            previous_space = false;
        }
        if label.chars().count() >= MAX_LABEL_CHARS {
            break;
        }
    }
    label.trim().to_string()
}

fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

fn encode_fields(fields: &[&[u8]]) -> Vec<u8> {
    let mut encoded = Vec::new();
    for field in fields {
        append_field(&mut encoded, field);
    }
    encoded
}

fn append_field(encoded: &mut Vec<u8>, field: &[u8]) {
    encoded.extend_from_slice(&(field.len() as u64).to_be_bytes());
    encoded.extend_from_slice(field);
}

fn digest_hex(value: &[u8]) -> String {
    let digest = Sha256::digest(value);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(
        id: &str,
        serial: &str,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> PlatformOutputFact {
        PlatformOutputFact {
            output_id: id.to_string(),
            manufacturer: Some("Synthetic Vendor".to_string()),
            model: Some("Synthetic Panel".to_string()),
            serial_number: Some(serial.to_string()),
            logical_bounds: LogicalRect {
                x,
                y,
                width,
                height,
            },
            device_pixel_ratio: 1.0,
        }
    }

    fn report(outputs: Vec<PlatformOutputFact>) -> PlatformTopologyReport {
        PlatformTopologyReport {
            protocol_version: PLATFORM_TOPOLOGY_PROTOCOL_VERSION,
            outputs,
        }
    }

    #[test]
    fn fingerprint_is_order_independent_and_uses_opaque_output_keys() {
        let first = output("LEFT", "synthetic-a", -1920, 0, 1920, 1080);
        let second = output("RIGHT", "synthetic-b", 0, 0, 2560, 1440);
        let a = canonicalize(report(vec![first.clone(), second.clone()])).unwrap();
        let b = canonicalize(report(vec![second, first])).unwrap();
        assert_eq!(a.fingerprint, b.fingerprint);
        assert_eq!(a.outputs, b.outputs);
        assert!(a
            .outputs
            .keys()
            .all(|key| key.0.starts_with("rf-output-") && key.0.len() == 74));
        assert!(a.outputs.keys().all(|key| !key.0.contains("synthetic")));
    }

    #[test]
    fn negative_origins_and_half_open_adjacent_rectangles_are_valid() {
        let topology = canonicalize(report(vec![
            output("LEFT", "synthetic-a", -1440, -200, 1440, 3440),
            output("RIGHT", "synthetic-b", 0, 0, 1920, 1080),
        ]))
        .unwrap();
        assert_eq!(topology.outputs.len(), 2);
        assert!(topology
            .outputs
            .values()
            .any(|output| output.logical_bounds.x == -1440));
    }

    #[test]
    fn geometry_pixel_ratio_and_identity_changes_change_the_fingerprint() {
        let base = output("DISPLAY", "synthetic-a", 0, 0, 1920, 1080);
        let fingerprint = canonicalize(report(vec![base.clone()]))
            .unwrap()
            .fingerprint;

        let mut changed_geometry = base.clone();
        changed_geometry.logical_bounds.width = 2560;
        assert_ne!(
            fingerprint,
            canonicalize(report(vec![changed_geometry]))
                .unwrap()
                .fingerprint
        );

        let mut changed_ratio = base.clone();
        changed_ratio.device_pixel_ratio = 1.25;
        assert_ne!(
            fingerprint,
            canonicalize(report(vec![changed_ratio]))
                .unwrap()
                .fingerprint
        );

        let mut changed_identity = base;
        changed_identity.serial_number = Some("synthetic-b".to_string());
        assert_ne!(
            fingerprint,
            canonicalize(report(vec![changed_identity]))
                .unwrap()
                .fingerprint
        );
    }

    #[test]
    fn duplicate_ids_overlap_and_mirroring_fail_closed() {
        let duplicate = canonicalize(report(vec![
            output("DISPLAY", "synthetic-a", 0, 0, 1920, 1080),
            output("DISPLAY", "synthetic-b", 1920, 0, 1920, 1080),
        ]));
        assert_eq!(duplicate.unwrap_err(), TopologyError::DuplicateOutputId);

        let overlap = canonicalize(report(vec![
            output("A", "synthetic-a", 0, 0, 1920, 1080),
            output("B", "synthetic-b", 1000, 0, 1920, 1080),
        ]));
        assert_eq!(overlap.unwrap_err(), TopologyError::AmbiguousGeometry);

        let mirror = canonicalize(report(vec![
            output("A", "synthetic-a", 0, 0, 1920, 1080),
            output("B", "synthetic-b", 0, 0, 1920, 1080),
        ]));
        assert_eq!(mirror.unwrap_err(), TopologyError::AmbiguousGeometry);
    }

    #[test]
    fn missing_blank_or_control_identity_evidence_fails_closed() {
        let mut missing = output("DISPLAY", "synthetic-a", 0, 0, 1920, 1080);
        missing.serial_number = None;
        assert_eq!(
            canonicalize(report(vec![missing])).unwrap_err(),
            TopologyError::IncompleteIdentity
        );

        let mut blank = output("DISPLAY", "synthetic-a", 0, 0, 1920, 1080);
        blank.model = Some("  ".to_string());
        assert_eq!(
            canonicalize(report(vec![blank])).unwrap_err(),
            TopologyError::InvalidIdentity
        );

        let mut control = output("DISPLAY", "synthetic-a", 0, 0, 1920, 1080);
        control.manufacturer = Some("Vendor\nName".to_string());
        assert_eq!(
            canonicalize(report(vec![control])).unwrap_err(),
            TopologyError::InvalidIdentity
        );
    }

    #[test]
    fn malformed_non_finite_and_oversized_values_fail_closed() {
        let invalid_rect = output("DISPLAY", "synthetic-a", 0, 0, 0, 1080);
        assert_eq!(
            canonicalize(report(vec![invalid_rect])).unwrap_err(),
            TopologyError::InvalidGeometry
        );

        let mut non_finite = output("DISPLAY", "synthetic-a", 0, 0, 1920, 1080);
        non_finite.device_pixel_ratio = f64::NAN;
        assert_eq!(
            canonicalize(report(vec![non_finite])).unwrap_err(),
            TopologyError::InvalidDevicePixelRatio
        );

        let huge = output("DISPLAY", "synthetic-a", 0, 0, 1_000_001, 1080);
        assert_eq!(
            canonicalize(report(vec![huge])).unwrap_err(),
            TopologyError::InvalidGeometry
        );

        let too_many = (0..=MAX_OUTPUTS)
            .map(|index| {
                output(
                    &format!("DISPLAY-{index}"),
                    &format!("synthetic-{index}"),
                    (index as i32) * 100,
                    0,
                    100,
                    100,
                )
            })
            .collect();
        assert_eq!(
            canonicalize(report(too_many)).unwrap_err(),
            TopologyError::TooManyOutputs
        );
    }

    #[test]
    fn tracker_reuses_revision_until_canonical_facts_change() {
        let base = report(vec![output("DISPLAY", "synthetic-a", 0, 0, 1920, 1080)]);
        let mut tracker = TopologyTracker::default();
        let first = tracker.apply(base.clone()).unwrap();
        let repeated = tracker.apply(base).unwrap();
        assert_eq!(first.revision, TopologyRevision(1));
        assert_eq!(repeated.revision, first.revision);

        let changed = tracker
            .apply(report(vec![output(
                "DISPLAY",
                "synthetic-a",
                0,
                0,
                2560,
                1440,
            )]))
            .unwrap();
        assert_eq!(changed.revision, TopologyRevision(2));
        assert_ne!(changed.topology.fingerprint, first.topology.fingerprint);
        assert_eq!(tracker.current(), Some(&changed));

        tracker.clear();
        assert!(tracker.current().is_none());
        let after_clear = tracker
            .apply(report(vec![output(
                "DISPLAY",
                "synthetic-a",
                0,
                0,
                2560,
                1440,
            )]))
            .unwrap();
        assert_eq!(after_clear.revision, TopologyRevision(3));
    }

    #[test]
    fn topology_json_is_bounded_strict_and_never_echoed_in_errors() {
        let valid = serde_json::json!({
            "protocolVersion": PLATFORM_TOPOLOGY_PROTOCOL_VERSION,
            "outputs": [{
                "outputId": "SYNTHETIC-1",
                "manufacturer": "Synthetic Vendor",
                "model": "Synthetic Panel",
                "serialNumber": "synthetic-serial",
                "logicalBounds": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
                "devicePixelRatio": 1.0
            }]
        })
        .to_string();
        assert_eq!(parse_report_json(&valid).unwrap().outputs.len(), 1);

        let malformed = "{ private-synthetic-serial";
        let error = parse_report_json(malformed).err().unwrap();
        assert_eq!(error, TopologyError::MalformedPayload);
        assert!(!error.to_string().contains("private-synthetic-serial"));

        let unknown_field = valid.replacen(
            "\"protocolVersion\":1",
            "\"protocolVersion\":1,\"unexpected\":true",
            1,
        );
        assert_eq!(
            parse_report_json(&unknown_field).err().unwrap(),
            TopologyError::MalformedPayload
        );

        let oversized = "x".repeat(MAX_TOPOLOGY_JSON_BYTES + 1);
        assert_eq!(
            parse_report_json(&oversized).err().unwrap(),
            TopologyError::PayloadTooLarge
        );
    }

    #[test]
    fn canonical_state_does_not_retain_raw_identity_evidence() {
        let topology = canonicalize(report(vec![output(
            "DISPLAY",
            "private-synthetic-serial",
            0,
            0,
            1920,
            1080,
        )]))
        .unwrap();
        let serialized = serde_json::to_string(&topology).unwrap();
        assert!(!serialized.contains("private-synthetic-serial"));
        assert!(!serialized.contains("Synthetic Vendor"));
        assert!(!serialized.contains("Synthetic Panel"));
        assert!(serialized.contains("DISPLAY"));
    }
}
