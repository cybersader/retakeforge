use super::save_wire::{self, SourceMode, MAX_DURATION_MS};
use super::wire::{self, Digest, Ms};
use serde::{de::Error, Deserialize, Deserializer, Serialize, Serializer};

pub const MAX_STATION_LABEL_BYTES: usize = 32;

fn hex32<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if s.len() != 32
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(D::Error::custom("invalid hex identifier"));
    }
    Ok(s)
}

fn nullable_digest<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Digest>, D::Error> {
    match Option::<String>::deserialize(d)? {
        None => Ok(None),
        Some(s) => {
            if s.len() != 64
                || !s
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            {
                return Err(D::Error::custom("invalid digest"));
            }
            Ok(Some(s))
        }
    }
}

fn station_label<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if s.is_empty()
        || s.len() > MAX_STATION_LABEL_BYTES
        || !s.bytes().all(|b| (0x20..=0x7e).contains(&b))
    {
        return Err(D::Error::custom("invalid station label"));
    }
    Ok(s)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteSpeed {
    One,
    Half,
    Quarter,
}

impl Serialize for RemoteSpeed {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::One => s.serialize_u8(1),
            Self::Half => s.serialize_f64(0.5),
            Self::Quarter => s.serialize_f64(0.25),
        }
    }
}

impl<'de> Deserialize<'de> for RemoteSpeed {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = f64::deserialize(d)?;
        if (v - 1.0).abs() < f64::EPSILON {
            Ok(Self::One)
        } else if (v - 0.5).abs() < f64::EPSILON {
            Ok(Self::Half)
        } else if (v - 0.25).abs() < f64::EPSILON {
            Ok(Self::Quarter)
        } else {
            Err(D::Error::custom("unsupported speed"))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemotePlaybackMode {
    Idle,
    Warming,
    LiveDelay,
    LookBack,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct SaveWindow {
    #[serde(deserialize_with = "wire::station")]
    pub station_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub session_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub source_id: String,
    #[serde(deserialize_with = "save_wire::run")]
    pub run: String,
    pub source_mode: SourceMode,
    #[serde(deserialize_with = "wire::ms")]
    pub start_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub end_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub available_ms: Ms,
    /// Which reader the TV follows. It changes with Look-Back, with Live and with the delay.
    #[serde(with = "wire::decimal")]
    pub revision: u64,
}
wire::object_only!(SaveWindow);

impl SaveWindow {
    pub fn valid(&self) -> bool {
        let span = self.end_ms.saturating_sub(self.start_ms);
        self.end_ms > self.start_ms
            && (1_000..=MAX_DURATION_MS).contains(&span)
            && self.available_ms == span
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct PublicRemoteState {
    #[serde(deserialize_with = "station_label")]
    pub station_label: String,
    pub mode: RemotePlaybackMode,
    #[serde(deserialize_with = "wire::ms")]
    pub configured_delay_ms: Ms,
    #[serde(deserialize_with = "wire::nullable_ms")]
    pub lookback_offset_ms: Option<Ms>,
    pub paused: bool,
    pub speed: RemoteSpeed,
    pub can_control: bool,
    pub can_save: bool,
    #[serde(deserialize_with = "wire::nullable")]
    pub save_window: Option<SaveWindow>,
    #[serde(deserialize_with = "nullable_digest")]
    pub active_save_op: Option<Digest>,
    pub signal_lost: bool,
    #[serde(with = "wire::decimal")]
    pub revocation_epoch: u64,
    #[serde(with = "wire::decimal")]
    pub state_seq: u64,
}
wire::object_only!(PublicRemoteState);

impl PublicRemoteState {
    pub fn initial(revocation_epoch: u64) -> Self {
        Self {
            station_label: "Display 1".into(),
            mode: RemotePlaybackMode::Idle,
            configured_delay_ms: 12_000,
            lookback_offset_ms: None,
            paused: false,
            speed: RemoteSpeed::One,
            can_control: false,
            can_save: false,
            save_window: None,
            active_save_op: None,
            signal_lost: false,
            revocation_epoch,
            state_seq: 0,
        }
    }

    pub fn valid(&self) -> bool {
        self.save_window.as_ref().is_none_or(SaveWindow::valid)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteSaveRejectReason {
    Busy,
    NotReady,
    InvalidRange,
    StaleSession,
    Unsupported,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum RemoteSaveStatus {
    Saving {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: Digest,
    },
    Saved {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: Digest,
        #[serde(deserialize_with = "wire::ms")]
        duration_ms: Ms,
        reused: bool,
    },
    Expired {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: Digest,
    },
    Unconfirmed {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: Digest,
    },
    Rejected {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: Digest,
        reason: RemoteSaveRejectReason,
    },
}
wire::object_only!(RemoteSaveStatus);

impl RemoteSaveStatus {
    pub fn operation_id(&self) -> &str {
        match self {
            Self::Saving { operation_id }
            | Self::Saved { operation_id, .. }
            | Self::Expired { operation_id }
            | Self::Unconfirmed { operation_id }
            | Self::Rejected { operation_id, .. } => operation_id,
        }
    }

    /// The station will not change its mind, so asking again must not start over.
    pub fn is_terminal(&self) -> bool {
        use RemoteSaveRejectReason::{Busy, NotReady};
        match self {
            Self::Saved { .. } | Self::Expired { .. } => true,
            Self::Rejected { reason, .. } => !matches!(reason, Busy | NotReady),
            Self::Saving { .. } | Self::Unconfirmed { .. } => false,
        }
    }
}

pub fn canonical_save_operation_id(
    nonce: &str,
    station_id: &str,
    session_id: &str,
    source_id: &str,
    start_ms: u64,
    end_ms: u64,
) -> String {
    save_wire::operation_id(
        nonce, station_id, session_id, source_id, None, start_ms, end_ms,
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum RemoteAction {
    TogglePause {},
    #[serde(rename = "rewind_10s")]
    Rewind10s {},
    SetSpeed {
        speed: RemoteSpeed,
    },
    ReturnLive {},
    /// What the button said. Two phones, or two quick presses, then never undo each other.
    SetPaused {
        paused: bool,
    },
    #[serde(rename = "save_6s")]
    Save6s {
        #[serde(deserialize_with = "wire::digest")]
        operation_id: Digest,
        #[serde(deserialize_with = "hex32")]
        nonce: String,
        #[serde(deserialize_with = "wire::station")]
        station_id: String,
        #[serde(deserialize_with = "wire::session")]
        session_id: String,
        #[serde(deserialize_with = "wire::session")]
        source_id: String,
        /// Missing from a page that is older than this version. The app then only looks for a finished
        /// clip, and never makes one.
        #[serde(
            default,
            deserialize_with = "save_wire::some_run",
            skip_serializing_if = "Option::is_none"
        )]
        run: Option<String>,
        #[serde(deserialize_with = "wire::ms")]
        start_ms: Ms,
        #[serde(deserialize_with = "wire::ms")]
        end_ms: Ms,
        source_mode: SourceMode,
        /// Set when the phone could not ask what the TV shows and took this for granted. The Save is
        /// refused if the TV has changed since then.
        #[serde(
            default,
            with = "wire::some_decimal",
            skip_serializing_if = "Option::is_none"
        )]
        revision: Option<u64>,
    },
}
wire::object_only!(RemoteAction);

impl RemoteAction {
    pub fn valid(&self) -> bool {
        match self {
            Self::TogglePause {}
            | Self::Rewind10s {}
            | Self::SetSpeed { .. }
            | Self::ReturnLive {}
            | Self::SetPaused { .. } => true,
            Self::Save6s {
                operation_id,
                nonce,
                station_id,
                session_id,
                source_id,
                run,
                start_ms,
                end_ms,
                ..
            } => {
                let span = end_ms.saturating_sub(*start_ms);
                *end_ms > *start_ms
                    && (1_000..=MAX_DURATION_MS).contains(&span)
                    && save_wire::operation_id(
                        nonce,
                        station_id,
                        session_id,
                        source_id,
                        run.as_deref(),
                        *start_ms,
                        *end_ms,
                    ) == *operation_id
            }
        }
    }

    pub fn save_operation_id(&self) -> Option<&str> {
        match self {
            Self::Save6s { operation_id, .. } => Some(operation_id.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteAckReject {
    Unavailable,
    StaleState,
    Busy,
    Invalid,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct RemoteAck {
    #[serde(with = "wire::decimal")]
    pub command_id: u64,
    pub accepted: bool,
    #[serde(deserialize_with = "wire::nullable")]
    pub reason: Option<RemoteAckReject>,
    #[serde(deserialize_with = "wire::nullable")]
    pub save_status: Option<RemoteSaveStatus>,
}
wire::object_only!(RemoteAck);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct RemoteCommandEnvelope {
    #[serde(with = "wire::decimal")]
    pub command_id: u64,
    #[serde(with = "wire::decimal")]
    pub session_epoch: u64,
    pub action: RemoteAction,
}
wire::object_only!(RemoteCommandEnvelope);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum RemoteControlRequest {
    Status {},
    Start {},
    Stop {},
    RotatePairing {},
    RevokeAll {},
}
wire::object_only!(RemoteControlRequest);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct RemotePairingInfo {
    pub url: String,
    pub base_url: String,
    pub manual_code: String,
    pub token_expires_in_secs: u64,
    pub code_expires_in_secs: u64,
    pub capabilities: Vec<String>,
}
wire::object_only!(RemotePairingInfo);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum RemoteControlReply {
    Disabled {
        reason: String,
    },
    Blocked {
        code: String,
    },
    Status {
        enabled: bool,
        connected_count: u32,
        #[serde(with = "wire::decimal")]
        revocation_epoch: u64,
        #[serde(deserialize_with = "wire::nullable")]
        pairing: Option<RemotePairingInfo>,
        #[serde(deserialize_with = "wire::nullable")]
        bind_error: Option<String>,
    },
}
wire::object_only!(RemoteControlReply);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "method",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum PairRequest {
    Token { token: String },
    Code { code: String },
}
wire::object_only!(PairRequest);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct SessionPayload {
    pub csrf_token: String,
    #[serde(with = "wire::decimal")]
    pub revocation_epoch: u64,
    pub capabilities: Vec<String>,
    pub state: PublicRemoteState,
    pub saves: Vec<RemoteSaveStatus>,
}
wire::object_only!(SessionPayload);
