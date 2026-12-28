//! Private pack v1. Only registered packs interpret the payload and data objects.
use super::{review_wire::BlockCode, save_wire::Disabled, wire};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryFormat {
    Json,
    Csv,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Describe {},
    SetEnabled {
        pack_id: String,
        enabled: bool,
    },
    ListAnnotations {
        pack_id: String,
    },
    SetAnnotation {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        pack_id: String,
        #[serde(with = "wire::decimal")]
        expected_revision: u64,
        payload: Map<String, Value>,
    },
    ClearAnnotation {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        pack_id: String,
        #[serde(with = "wire::decimal")]
        expected_revision: u64,
    },
    PrepareSummaryExport {
        pack_id: String,
        format: SummaryFormat,
    },
    ConfirmSummaryExport {
        pack_id: String,
        #[serde(deserialize_with = "wire::session")]
        export_token: String,
        consent_confirmed: bool,
    },
    CancelSummaryExport {
        pack_id: String,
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
    UnknownPack,
    PackDisabled,
    NotFound,
    InvalidPayload,
    StaleRevision,
    Busy,
    StorageError,
    ConsentRequired,
    StaleExport,
    ExportUnavailable,
    NothingToExport,
    Denied,
}

impl Code {
    pub fn refusal(self, describe: bool) -> Reply {
        tracing::warn!(name: "rf.pack_refused", code=?self);
        let message = match self {
            Self::MirroredDisplay => "Private review is unavailable on the mirrored display.",
            Self::TvOnlyScreen => {
                "Saved clips are closed because a TV is the only screen of this computer."
            }
            Self::PlaybackActive => "Stop playback before opening private review.",
            Self::NotReady => "The local library is starting up.",
            Self::UnknownPack => "This pack is not available.",
            Self::PackDisabled => "Enable this pack before using its annotations.",
            Self::NotFound => "This Take was not found.",
            Self::InvalidPayload => "Check the annotation fields and try again.",
            Self::StaleRevision => "This annotation has changed. Reload the Take and try again.",
            Self::Busy => "Review is busy. Try again shortly.",
            Self::StorageError => "The local library could not verify or save the pack data.",
            Self::ConsentRequired => "Confirm that you want to export a copy of these notes.",
            Self::StaleExport => "This export confirmation expired or changed. Start export again.",
            Self::ExportUnavailable => "The local export folder is unavailable on this computer.",
            Self::NothingToExport => "There are no annotated clips to export.",
            Self::Denied => "Private review is not available in this window.",
        }
        .into();
        let code = match self {
            Self::MirroredDisplay if describe => BlockCode::MirroredDisplay,
            Self::TvOnlyScreen if describe => BlockCode::TvOnlyScreen,
            Self::PlaybackActive if describe => BlockCode::PlaybackActive,
            _ => {
                return Reply::Rejected {
                    code: self,
                    message,
                }
            }
        };
        Reply::Blocked { code, message }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct PackInfoDto {
    pub pack_id: String,
    pub name: String,
    pub summary: String,
    pub enabled: bool,
}
wire::object_only!(PackInfoDto);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct PackAnnotationDto {
    pub pack_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub take_id: String,
    #[serde(with = "wire::decimal")]
    pub revision: u64,
    pub updated_at_utc: String,
    pub data: Map<String, Value>,
}
wire::object_only!(PackAnnotationDto);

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
    Blocked {
        code: BlockCode,
        message: String,
    },
    Packs {
        packs: Vec<PackInfoDto>,
        library_ready: bool,
    },
    PackUpdated {
        pack: PackInfoDto,
    },
    Annotations {
        pack_id: String,
        annotations: Vec<PackAnnotationDto>,
    },
    AnnotationSaved {
        annotation: PackAnnotationDto,
    },
    AnnotationCleared {
        pack_id: String,
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
    },
    SummaryExportPrepared {
        pack_id: String,
        #[serde(deserialize_with = "wire::session")]
        export_token: String,
        format: SummaryFormat,
        clip_count: u32,
        suggested_filename: String,
        export_location: String,
    },
    SummaryExported {
        pack_id: String,
        #[serde(deserialize_with = "wire::session")]
        export_id: String,
        format: SummaryFormat,
        filename: String,
        clip_count: u32,
        #[serde(with = "wire::decimal")]
        exported_bytes: u64,
    },
    SummaryExportCancelled {
        pack_id: String,
    },
    Rejected {
        code: Code,
        message: String,
    },
}
wire::object_only!(Reply);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn golden_and_strict_wire() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../scripts/fixtures/delay-packs.json"))
                .unwrap();
        for v in fixture["requests"].as_array().unwrap() {
            let request: Request = serde_json::from_value(v.clone()).unwrap();
            assert_eq!(serde_json::to_value(request).unwrap(), *v);
            let mut extra = v.clone();
            extra["extra"] = json!(true);
            assert!(serde_json::from_value::<Request>(extra).is_err());
        }
        let mut codes = Vec::new();
        for v in fixture["replies"].as_array().unwrap() {
            let reply: Reply = serde_json::from_value(v.clone()).unwrap();
            if let Reply::Rejected { code, .. } = reply {
                assert_eq!(reply, code.refusal(false));
                assert!(!codes.contains(&code));
                codes.push(code);
            }
            assert_eq!(serde_json::to_value(reply).unwrap(), *v);
            let mut extra = v.clone();
            extra["path"] = json!("library");
            assert!(serde_json::from_value::<Reply>(extra).is_err());
        }
        assert_eq!(codes.len(), 16);
        for (i, key, bad) in [
            (6, "format", json!("mp4")),
            (7, "export_token", json!("0".repeat(32))),
            (7, "consent_confirmed", json!(1)),
        ] {
            let mut value = fixture["requests"][i].clone();
            value[key] = bad;
            assert!(serde_json::from_value::<Request>(value).is_err());
        }
        for (i, key, bad) in [
            (21, "export_token", json!("A".repeat(32))),
            (22, "export_id", json!("../bad")),
            (22, "exported_bytes", json!(123)),
            (22, "exported_bytes", json!("01")),
        ] {
            let mut value = fixture["replies"][i].clone();
            value[key] = bad;
            assert!(serde_json::from_value::<Reply>(value).is_err());
        }
        for (key, invalid) in [
            ("take_id", json!("0".repeat(32))),
            ("take_id", json!("A".repeat(32))),
            ("expected_revision", json!(0)),
            ("expected_revision", json!("00")),
            ("expected_revision", json!("18446744073709551616")),
            ("payload", json!([])),
        ] {
            let mut v = fixture["requests"][3].clone();
            v[key] = invalid;
            assert!(serde_json::from_value::<Request>(v).is_err(), "{key}");
        }
        for ptr in ["/replies/5/packs/0", "/replies/7/annotations/0"] {
            let mut dto = fixture.pointer(ptr).unwrap().clone();
            dto["path"] = json!("library");
            assert!(serde_json::from_value::<PackInfoDto>(dto.clone()).is_err());
            assert!(serde_json::from_value::<PackAnnotationDto>(dto).is_err());
        }
        assert!(serde_json::from_str::<Request>(r#"{"op":"describe","op":"describe"}"#).is_err());
        assert!(serde_json::from_value::<Request>(json!(["describe"])).is_err());
        assert!(serde_json::from_value::<Reply>(
            json!({"kind":"packs","packs":[[]],"library_ready":true})
        )
        .is_err());
    }
}
