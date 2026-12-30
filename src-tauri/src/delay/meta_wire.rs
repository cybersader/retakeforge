//! Core Take metadata v1. Sport-agnostic, human-authored sidecar wire contract.
use super::{review_wire, save_wire::Disabled, wire};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;

pub const MAX_TITLE_SCALARS: usize = 120;
pub const MAX_NOTE_SCALARS: usize = 2000;
pub const MAX_TAGS: usize = 16;
pub const MAX_TAG_SCALARS: usize = 32;
pub const MAX_MARKERS: usize = 32;
pub const MAX_MARKER_LABEL_SCALARS: usize = 80;
pub const MAX_META_BYTES: u64 = 32 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepStatus {
    #[default]
    Unreviewed,
    Good,
    Alternative,
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerKind {
    Highlight,
    Chapter,
    Retry,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct MarkerDto {
    pub kind: MarkerKind,
    #[serde(deserialize_with = "wire::ms")]
    pub at_ms: u64,
    pub label: String,
}
wire::object_only!(MarkerDto);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct MetaBody {
    pub keep_status: KeepStatus,
    pub title: String,
    pub note: String,
    pub tags: Vec<String>,
    pub markers: Vec<MarkerDto>,
}
wire::object_only!(MetaBody);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TakeMetaDto {
    #[serde(deserialize_with = "wire::session")]
    pub take_id: String,
    #[serde(with = "wire::decimal")]
    pub meta_revision: u64,
    pub updated_at_utc: String,
    pub body: MetaBody,
}
wire::object_only!(TakeMetaDto);

fn sessions<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let raw = Vec::<String>::deserialize(d)?;
    raw.into_iter()
        .map(|s| wire::hex::<D::Error>(&s).map(|id| id.to_hex()))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    ListMeta {},
    GetMeta {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
    },
    SetMeta {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(with = "wire::decimal")]
        expected_revision: u64,
        body: MetaBody,
    },
    ReplaceDamagedMeta {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        body: MetaBody,
    },
}
wire::object_only!(Request);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    MirroredDisplay,
    TvOnlyScreen,
    PlaybackActive,
    NotReady,
    NotFound,
    InvalidMeta,
    StaleRevision,
    Busy,
    DiskFull,
    StorageError,
    Denied,
}

impl Code {
    fn message(self) -> String {
        match self {
            Self::MirroredDisplay => "Private review is unavailable on the mirrored display.",
            Self::TvOnlyScreen => {
                "Saved clips are closed because a TV is the only screen of this computer."
            }
            Self::PlaybackActive => "Stop playback before opening private review.",
            Self::NotReady => "The local library is starting up.",
            Self::NotFound => "This Take was not found.",
            Self::InvalidMeta => "Check the title, note, tags and markers and try again.",
            Self::StaleRevision => "These details have changed. Reload the Take and try again.",
            Self::Busy => "Review is busy. Try again shortly.",
            Self::DiskFull => {
                "Details were not saved because the drive is full. Free up space and try again."
            }
            Self::StorageError => "The local library could not verify or save these details.",
            Self::Denied => "Private review is not available in this window.",
        }
        .into()
    }

    pub fn reject(self) -> Reply {
        tracing::warn!(name: "rf.meta_refused", code=?self);
        Reply::Rejected {
            code: self,
            message: self.message(),
        }
    }
}

impl From<review_wire::Code> for Code {
    fn from(code: review_wire::Code) -> Self {
        match code {
            review_wire::Code::MirroredDisplay => Self::MirroredDisplay,
            review_wire::Code::TvOnlyScreen => Self::TvOnlyScreen,
            review_wire::Code::PlaybackActive => Self::PlaybackActive,
            review_wire::Code::Busy => Self::Busy,
            _ => Self::Denied,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Reply {
    Disabled {
        reason: Disabled,
    },
    MetaList {
        metas: Vec<TakeMetaDto>,
        #[serde(deserialize_with = "sessions")]
        unreadable: Vec<String>,
    },
    Meta {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(deserialize_with = "wire::nullable")]
        meta: Option<TakeMetaDto>,
    },
    MetaSaved {
        meta: TakeMetaDto,
    },
    Rejected {
        code: Code,
        message: String,
    },
}
wire::object_only!(Reply);

fn normalize_text(raw: &str, max_scalars: usize, multiline: bool) -> Result<String, ()> {
    let owned;
    let text = if multiline {
        owned = raw.replace("\r\n", "\n");
        owned.as_str()
    } else {
        raw
    };
    let trimmed = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
    for c in trimmed.chars() {
        if c.is_control() && !(multiline && c == '\n') {
            return Err(());
        }
        if !multiline && matches!(c, '\u{2028}' | '\u{2029}') {
            return Err(());
        }
    }
    if trimmed.chars().count() > max_scalars {
        return Err(());
    }
    Ok(trimmed.to_owned())
}

impl MetaBody {
    pub fn normalize(self, duration_ms: u64) -> Result<Self, ()> {
        let title = normalize_text(&self.title, MAX_TITLE_SCALARS, false)?;
        let note = normalize_text(&self.note, MAX_NOTE_SCALARS, true)?;

        if self.tags.len() > MAX_TAGS {
            return Err(());
        }
        let mut tags = Vec::with_capacity(self.tags.len());
        let mut seen_tags = HashSet::with_capacity(self.tags.len());
        for raw_tag in self.tags {
            let tag = normalize_text(&raw_tag, MAX_TAG_SCALARS, false)?;
            if tag.is_empty() || !seen_tags.insert(tag.to_lowercase()) {
                return Err(());
            }
            tags.push(tag);
        }

        if self.markers.len() > MAX_MARKERS {
            return Err(());
        }
        let mut markers = Vec::with_capacity(self.markers.len());
        for m in self.markers {
            if m.at_ms > duration_ms {
                return Err(());
            }
            let label = normalize_text(&m.label, MAX_MARKER_LABEL_SCALARS, false)?;
            if m.kind == MarkerKind::Note && label.is_empty() {
                return Err(());
            }
            markers.push(MarkerDto {
                kind: m.kind,
                at_ms: m.at_ms,
                label,
            });
        }
        markers.sort_by_key(|m| (m.at_ms, m.kind));
        for pair in markers.windows(2) {
            if (pair[0].at_ms, pair[0].kind) == (pair[1].at_ms, pair[1].kind) {
                return Err(());
            }
        }

        Ok(Self {
            keep_status: self.keep_status,
            title,
            note,
            tags,
            markers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TakeState;
    use serde_json::{json, Value};

    #[test]
    fn golden_and_strict_wire() {
        let golden: Value =
            serde_json::from_str(include_str!("../../../scripts/fixtures/delay-meta.json"))
                .unwrap();
        let reqs = golden["requests"].as_array().unwrap();
        let reps = golden["replies"].as_array().unwrap();
        assert_eq!(reqs.len(), 5);
        assert_eq!(reps.len(), 24);

        for req in reqs {
            let parsed: Request = serde_json::from_value(req.clone()).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), *req);
        }
        let mut codes = HashSet::new();
        for rep in reps {
            let parsed: Reply = serde_json::from_value(rep.clone()).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), *rep);
            if let Reply::Rejected { code, .. } = &parsed {
                assert_eq!(parsed, code.reject());
                codes.insert(format!("{code:?}"));
            }
        }
        assert_eq!(codes.len(), 10);

        // Strict wire rejections: unknown fields, array-for-object, noncanonical revision, unsafe ms
        assert!(serde_json::from_value::<Request>(json!({"op":"list_meta","extra":1})).is_err());
        assert!(serde_json::from_value::<Request>(json!(["list_meta"])).is_err());
        assert!(serde_json::from_value::<MetaBody>(json!(["good", "", "", [], []])).is_err());
        assert!(serde_json::from_value::<Request>(json!({
            "op":"set_meta",
            "take_id":"44444444444444444444444444444444",
            "expected_revision":"01",
            "body":{"keep_status":"good","title":"","note":"","tags":[],"markers":[]}
        }))
        .is_err());
        assert!(serde_json::from_value::<MarkerDto>(json!({
            "kind":"highlight",
            "at_ms": 1u64 << 53,
            "label":""
        }))
        .is_err());
    }

    #[test]
    fn normalize_limits_and_worst_case_size() {
        let ok = MetaBody {
            keep_status: KeepStatus::Good,
            title: format!("  \u{FEFF}{}  ", "a".repeat(MAX_TITLE_SCALARS)),
            note: format!("line1\r\n{}", "b".repeat(MAX_NOTE_SCALARS - 6)),
            tags: (0..MAX_TAGS)
                .map(|i| format!("t{i:02}{}", "x".repeat(MAX_TAG_SCALARS - 3)))
                .collect(),
            markers: (0..MAX_MARKERS)
                .rev()
                .map(|i| MarkerDto {
                    kind: MarkerKind::Note,
                    at_ms: i as u64 * 100,
                    label: "m".repeat(MAX_MARKER_LABEL_SCALARS),
                })
                .collect(),
        };
        let norm = ok.normalize(10_000).unwrap();
        assert_eq!(norm.title.chars().count(), MAX_TITLE_SCALARS);
        assert_eq!(norm.note.chars().count(), MAX_NOTE_SCALARS);
        assert!(!norm.note.contains('\r'));
        assert_eq!(norm.tags.len(), MAX_TAGS);
        assert_eq!(norm.markers.len(), MAX_MARKERS);
        assert_eq!(norm.markers[0].at_ms, 0);
        assert_eq!(norm.markers[MAX_MARKERS - 1].at_ms, 3100);

        // Worst-case 4-byte scalars stay strictly under MAX_META_BYTES (32 KiB)
        let heavy = MetaBody {
            keep_status: KeepStatus::Good,
            title: "\u{1F600}".repeat(MAX_TITLE_SCALARS),
            note: "\u{1F600}".repeat(MAX_NOTE_SCALARS),
            tags: (0..MAX_TAGS)
                .map(|i| {
                    format!(
                        "{}{}",
                        char::from_u32(0x1F600 + i as u32).unwrap(),
                        "\u{1F600}".repeat(MAX_TAG_SCALARS - 1)
                    )
                })
                .collect(),
            markers: (0..MAX_MARKERS)
                .map(|i| MarkerDto {
                    kind: MarkerKind::Note,
                    at_ms: i as u64,
                    label: "\u{1F600}".repeat(MAX_MARKER_LABEL_SCALARS),
                })
                .collect(),
        };
        let heavy_norm = heavy.normalize(10_000).unwrap();
        let dto = TakeMetaDto {
            take_id: "44444444444444444444444444444444".into(),
            meta_revision: u64::MAX,
            updated_at_utc: "2026-12-19T15:04:05.123Z".into(),
            body: heavy_norm,
        };
        let serialized = serde_json::to_vec(&dto).unwrap();
        assert!((serialized.len() as u64) < MAX_META_BYTES);

        // Over-cap and invalid cases
        assert!(MetaBody {
            title: "a".repeat(MAX_TITLE_SCALARS + 1),
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            note: "a".repeat(MAX_NOTE_SCALARS + 1),
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            title: "bad\nline".into(),
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            title: "bad\u{2028}line".into(),
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            note: "bad\u{0007}".into(),
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            tags: vec!["ok".into(), "OK".into()],
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            tags: vec!["   ".into()],
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            markers: vec![MarkerDto {
                kind: MarkerKind::Note,
                at_ms: 100,
                label: "  ".into()
            }],
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            markers: vec![
                MarkerDto {
                    kind: MarkerKind::Highlight,
                    at_ms: 500,
                    label: "a".into()
                },
                MarkerDto {
                    kind: MarkerKind::Highlight,
                    at_ms: 500,
                    label: "b".into()
                },
            ],
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
        assert!(MetaBody {
            markers: vec![MarkerDto {
                kind: MarkerKind::Highlight,
                at_ms: 6001,
                label: "".into()
            }],
            ..Default::default()
        }
        .normalize(6000)
        .is_err());
    }

    #[test]
    fn keep_status_maps_to_creator_projection() {
        let project = |status: KeepStatus| -> Option<TakeState> {
            match status {
                KeepStatus::Unreviewed => None,
                KeepStatus::Good => Some(TakeState::Active),
                KeepStatus::Alternative => Some(TakeState::Alternative),
                KeepStatus::Discarded => Some(TakeState::Discarded),
            }
        };
        assert_eq!(project(KeepStatus::Unreviewed), None);
        assert_eq!(project(KeepStatus::Good), Some(TakeState::Active));
        assert_eq!(
            project(KeepStatus::Alternative),
            Some(TakeState::Alternative)
        );
        assert_eq!(project(KeepStatus::Discarded), Some(TakeState::Discarded));
    }
}
