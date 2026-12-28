//! Saved-Take poster and strip thumbnail wire contract v1.
use super::{review_wire, save_wire::Disabled, thumb, wire};
use crate::rtmp::dvr::MAX_ROWS;
use serde::{de, Deserialize, Deserializer, Serialize};

pub const MAX_STRIP_TILES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThumbSize {
    Tile,
    Poster,
}

impl ThumbSize {
    pub fn dimensions(self) -> (usize, usize) {
        match self {
            Self::Tile => thumb::TILE,
            Self::Poster => thumb::POSTER,
        }
    }
}

fn gop_index<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = u32::deserialize(d)?;
    if (v as usize) >= MAX_ROWS {
        return Err(de::Error::custom("gop index out of range"));
    }
    Ok(v)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct FrameSpanDto {
    #[serde(deserialize_with = "gop_index")]
    pub gop: u32,
    #[serde(deserialize_with = "wire::ms")]
    pub start_ms: u64,
    #[serde(deserialize_with = "wire::ms")]
    pub end_ms: u64,
}
wire::object_only!(FrameSpanDto);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Index {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
    },
    Tile {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(deserialize_with = "gop_index")]
        gop: u32,
        size: ThumbSize,
    },
    Close {},
}
wire::object_only!(Request);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    MirroredDisplay,
    TvOnlyScreen,
    PlaybackActive,
    NotReady,
    NotFound,
    InvalidFrame,
    Unsupported,
    Undecodable,
    Busy,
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
            Self::InvalidFrame => "That thumbnail frame does not exist on this Take.",
            Self::Unsupported => "In-app thumbnail decoding is not enabled in this build.",
            Self::Undecodable => "Could not decode a thumbnail frame from this Take.",
            Self::Busy => "Thumbnails are busy. Try again shortly.",
            Self::StorageError => "The local library could not read this Take.",
            Self::Denied => "Private review is not available in this window.",
        }
        .into()
    }

    pub fn reject(self) -> Reply {
        tracing::warn!(name: "rf.take_thumb_refused", code=?self);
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
            review_wire::Code::NotReady => Self::NotReady,
            review_wire::Code::NotFound => Self::NotFound,
            review_wire::Code::Busy => Self::Busy,
            review_wire::Code::StorageError => Self::StorageError,
            review_wire::Code::Denied => Self::Denied,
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
    Indexed {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(deserialize_with = "wire::ms")]
        duration_ms: u64,
        frames: Vec<FrameSpanDto>,
        strip: Vec<u32>,
    },
    Tile {
        #[serde(deserialize_with = "wire::session")]
        take_id: String,
        #[serde(deserialize_with = "gop_index")]
        gop: u32,
        #[serde(deserialize_with = "wire::ms")]
        start_ms: u64,
        #[serde(deserialize_with = "wire::ms")]
        end_ms: u64,
        size: ThumbSize,
        width: u32,
        height: u32,
        jpeg_b64: String,
    },
    Closed {},
    Rejected {
        code: Code,
        message: String,
    },
}
wire::object_only!(Reply);

pub fn sample_strip(n: usize, max_tiles: usize) -> Vec<u32> {
    if n == 0 || max_tiles == 0 {
        return Vec::new();
    }
    let k = n.min(max_tiles);
    (0..k)
        .map(|j| (((2 * j + 1) * n) / (2 * k)) as u32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::collections::HashSet;

    #[test]
    fn golden_and_strict_wire() {
        let golden: Value =
            serde_json::from_str(include_str!("../../../scripts/fixtures/delay-thumb.json"))
                .unwrap();
        let reqs = golden["requests"].as_array().unwrap();
        let reps = golden["replies"].as_array().unwrap();
        assert_eq!(reqs.len(), 4);
        assert_eq!(reps.len(), 22);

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
                codes.insert(*code);
            }
        }
        assert_eq!(codes.len(), 11);

        assert!(serde_json::from_value::<Request>(json!({"op":"close","extra":1})).is_err());
        assert!(serde_json::from_value::<Request>(json!(["close"])).is_err());
        assert!(serde_json::from_value::<Request>(json!({
            "op":"tile",
            "take_id":"44444444444444444444444444444444",
            "gop": MAX_ROWS,
            "size": "tile"
        }))
        .is_err());
    }

    #[test]
    fn strip_sampler_is_strictly_increasing_and_matches_shared_vectors() {
        for n in 0..=MAX_ROWS {
            let s = sample_strip(n, MAX_STRIP_TILES);
            assert_eq!(s.len(), n.min(MAX_STRIP_TILES));
            for w in s.windows(2) {
                assert!(w[0] < w[1]);
            }
            if let Some(&last) = s.last() {
                assert!((last as usize) < n);
            }
        }
        assert_eq!(sample_strip(2, 12), vec![0, 1]);
        assert_eq!(
            sample_strip(13, 12),
            vec![0, 1, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12]
        );
        assert_eq!(
            sample_strip(17, 12),
            vec![0, 2, 3, 4, 6, 7, 9, 10, 12, 13, 14, 16]
        );
        assert_eq!(
            sample_strip(90, 12),
            vec![3, 11, 18, 26, 33, 41, 48, 56, 63, 71, 78, 86]
        );
    }
}
