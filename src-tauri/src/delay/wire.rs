//! Delay wire v1. Counters are decimal strings; only bounded times cross as numbers.
use super::fenced::{StreamAxis, StreamRange};
use super::playhead::{PlayheadId, Target};
use crate::buffer::SourceId;
pub use crate::rtmp::dvr::ReadError;
use serde::{de::Error, Deserialize, Deserializer, Serialize, Serializer};

pub type U64 = u64;
pub type Ms = u64;
pub type Count = u32;
pub type Digest = String;
pub type Hex = SourceId;
const MAX_SAFE: u64 = (1 << 53) - 1;

// Serde's normal struct visitor also accepts positional arrays. Require an object
// first, then use the generated field/tag visitor without losing duplicate keys.
macro_rules! object_only {
    ($ty:ident) => {
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                $ty::serialize(self, s)
            }
        }
        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct Object;
                impl<'de> serde::de::Visitor<'de> for Object {
                    type Value = $ty;
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("a delay wire object")
                    }
                    fn visit_map<M: serde::de::MapAccess<'de>>(
                        self,
                        map: M,
                    ) -> Result<$ty, M::Error> {
                        $ty::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    }
                }
                d.deserialize_map(Object)
            }
        }
    };
}
pub(super) use object_only;

pub mod decimal {
    use super::*;
    pub fn parse<E: Error>(s: &str) -> Result<u64, E> {
        let n = s.parse::<u64>().map_err(E::custom)?;
        if n.to_string() != s {
            return Err(E::custom("noncanonical counter"));
        }
        Ok(n)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        parse(&String::deserialize(d)?)
    }
    pub fn serialize<S: Serializer>(value: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(value)
    }
}
/// For a field that may be missing but is never null.
pub mod some_decimal {
    use super::*;
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
        decimal::deserialize(d).map(Some)
    }
    pub fn serialize<S: Serializer>(n: &Option<u64>, s: S) -> Result<S::Ok, S::Error> {
        n.map(|v| v.to_string()).serialize(s)
    }
}

mod nullable_decimal {
    use super::*;
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<U64>, D::Error> {
        Option::<String>::deserialize(d)?
            .as_deref()
            .map(decimal::parse)
            .transpose()
    }
    pub fn serialize<S: Serializer>(n: &Option<U64>, s: S) -> Result<S::Ok, S::Error> {
        n.map(|v| v.to_string()).serialize(s)
    }
}

pub fn hex<E: Error>(s: &str) -> Result<Hex, E> {
    let id = SourceId::parse_hex(s).map_err(E::custom)?;
    if id.to_hex() != s {
        return Err(E::custom("noncanonical identity"));
    }
    Ok(id)
}
pub fn source<'de, D: Deserializer<'de>>(d: D) -> Result<Hex, D::Error> {
    hex(&String::deserialize(d)?)
}
pub fn session<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(source(d)?.to_hex())
}
pub fn station<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if s != "local-program" {
        return Err(D::Error::custom("unknown station"));
    }
    Ok(s)
}
pub(super) fn digest<'de, D: Deserializer<'de>>(d: D) -> Result<Digest, D::Error> {
    let s = String::deserialize(d)?;
    if s.len() != 64
        || !s
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(D::Error::custom("invalid digest"));
    }
    Ok(s)
}
pub fn ms<'de, D: Deserializer<'de>>(d: D) -> Result<Ms, D::Error> {
    let n = u64::deserialize(d)?;
    if n > MAX_SAFE {
        return Err(D::Error::custom("unsafe time"));
    }
    Ok(n)
}
pub(super) fn nullable_ms<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Ms>, D::Error> {
    let n = Option::<Ms>::deserialize(d)?;
    if n.is_some_and(|v| v > MAX_SAFE) {
        return Err(D::Error::custom("unsafe time"));
    }
    Ok(n)
}
// deserialize_with makes the field mandatory even though null is legal.
pub fn nullable<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}
impl Serialize for PlayheadId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{}-{}", self.boot, self.serial))
    }
}
impl<'de> Deserialize<'de> for PlayheadId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let (boot, serial) = s
            .split_once('-')
            .ok_or_else(|| D::Error::custom("invalid reader"))?;
        Ok(Self {
            boot: hex(boot)?,
            serial: decimal::parse(serial)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Probe,
    Stage,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    #[default]
    Buffered,
    Held,
}
impl Anchor {
    fn buffered(&self) -> bool {
        *self == Self::Buffered
    }
}
/// A moment that was held before. It can go on only while exactly that video is still in the buffer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Moment {
    pub axis: StreamAxis,
    #[serde(with = "decimal")]
    pub seq: U64,
    /// It played already, with `delay_ms`. Otherwise it is still held.
    pub play: bool,
}
object_only!(Moment);
/// For a field that may be missing but is never null.
fn some<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reject {
    Denied,
    StaleView,
    StalePlan,
    InvalidDelay,
    InvalidMode,
    Busy,
    Unavailable,
}

fn timestamps<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Ms>, D::Error> {
    let times = Vec::<Ms>::deserialize(d)?;
    if times.iter().any(|v| *v > MAX_SAFE) {
        return Err(D::Error::custom("unsafe time"));
    }
    Ok(times)
}
fn events<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<TraceEvent>, D::Error> {
    struct Batch;
    impl<'de> serde::de::Visitor<'de> for Batch {
        type Value = Vec<TraceEvent>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("up to 64 trace events")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut batch = Vec::new();
            while let Some(event) = seq.next_element()? {
                if batch.len() == 64 {
                    return Err(A::Error::custom("too many events"));
                }
                batch.push(event);
            }
            Ok(batch)
        }
    }
    d.deserialize_seq(Batch)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Fetched,
    Appended,
    Removed,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    V,
    A,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Presented {
    #[serde(with = "decimal")]
    pub plan_id: U64,
    #[serde(with = "decimal")]
    pub seq: U64,
    #[serde(deserialize_with = "ms")]
    pub sample_ms: Ms,
    #[serde(with = "decimal")]
    pub ordinal: U64,
    #[serde(deserialize_with = "ms")]
    pub submitted_node_ms: Ms,
}
object_only!(Presented);
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TraceEvent {
    pub kind: EventKind,
    #[serde(deserialize_with = "ms")]
    pub at_node_ms: Ms,
    #[serde(with = "decimal")]
    pub plan_id: U64,
    #[serde(with = "decimal")]
    pub seq: U64,
    pub track: Track,
    pub bytes: Count,
    #[serde(deserialize_with = "ms")]
    pub duration_ms: Ms,
}
object_only!(TraceEvent);
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct StageRow {
    #[serde(with = "decimal")]
    pub seq: U64,
    pub n: Count,
    #[serde(deserialize_with = "ms")]
    pub v_start_ms: Ms,
    #[serde(deserialize_with = "ms")]
    pub v_end_ms: Ms,
    #[serde(deserialize_with = "ms")]
    pub a_start_ms: Ms,
    #[serde(deserialize_with = "ms")]
    pub a_end_ms: Ms,
    #[serde(deserialize_with = "timestamps")]
    pub video_pts_ms: Vec<Ms>,
}
object_only!(StageRow);
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct StagePlan {
    #[serde(deserialize_with = "ms")]
    pub origin_ms: Ms,
    pub video_codec: String,
    pub audio_codec: String,
    pub rows: Vec<StageRow>,
}
object_only!(StagePlan);
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Plan {
    #[serde(with = "decimal")]
    pub plan_id: U64,
    pub range: StreamRange,
    #[serde(with = "decimal")]
    pub first_seq: U64,
    #[serde(with = "decimal")]
    pub target_seq: U64,
    #[serde(with = "decimal")]
    pub last_seq: U64,
    #[serde(deserialize_with = "ms")]
    pub planned_target_ms: Ms,
    #[serde(deserialize_with = "ms")]
    pub expires_node_ms: Ms,
    #[serde(deserialize_with = "digest")]
    pub avc_sha256: Digest,
    #[serde(deserialize_with = "digest")]
    pub aac_sha256: Digest,
    #[serde(deserialize_with = "digest")]
    pub pair_sha256: Digest,
    #[serde(deserialize_with = "nullable")]
    pub stage: Option<StagePlan>,
}
object_only!(Plan);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct HistoryKey {
    #[serde(with = "decimal")]
    pub seq: U64,
    #[serde(deserialize_with = "ms")]
    pub start_ms: Ms,
    #[serde(deserialize_with = "ms")]
    pub end_ms: Ms,
}
object_only!(HistoryKey);
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Bounds {
    pub axis: StreamAxis,
    #[serde(deserialize_with = "ms")]
    pub wall_ms: Ms,
    #[serde(deserialize_with = "ms")]
    pub oldest_ms: Ms,
    #[serde(deserialize_with = "ms")]
    pub safe_end_ms: Ms,
    #[serde(deserialize_with = "history_keys")]
    pub keys: Vec<HistoryKey>,
}
object_only!(Bounds);
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct SeqRef {
    #[serde(with = "decimal")]
    pub seq: U64,
}
object_only!(SeqRef);

fn bounded<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    struct Items<T, const N: usize>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const N: usize> serde::de::Visitor<'de> for Items<T, N> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "at most {N} entries")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element()? {
                if items.len() == N {
                    return Err(A::Error::custom("too many entries"));
                }
                items.push(item);
            }
            Ok(items)
        }
    }
    d.deserialize_seq(Items::<T, N>(std::marker::PhantomData))
}
fn history_keys<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<HistoryKey>, D::Error> {
    bounded::<_, _, 90>(d)
}
fn visible_seqs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<SeqRef>, D::Error> {
    bounded::<_, _, 12>(d)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(
    remote = "Self",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum State {
    WaitingForSource {},
    Warming {
        #[serde(deserialize_with = "ms")]
        buffered_ms: Ms,
        #[serde(deserialize_with = "ms")]
        required_ms: Ms,
    },
    Ready {
        plan: Plan,
    },
    Discontinuity {
        reason: ReadError,
    },
}
object_only!(State);
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    ReplayBounds {
        target: Target,
    },
    LookBack {
        target: Target,
        #[serde(deserialize_with = "source")]
        switch_id: Hex,
        axis: StreamAxis,
        #[serde(deserialize_with = "ms")]
        cursor_ms: Ms,
    },
    ReplayWindow {
        target: Target,
        #[serde(deserialize_with = "ms")]
        cursor_ms: Ms,
        #[serde(deserialize_with = "nullable_ms")]
        visible_ms: Option<Ms>,
        seek: bool,
    },
    ReturnLive {
        target: Target,
        #[serde(deserialize_with = "source")]
        switch_id: Hex,
    },
    CancelSwitch {
        target: Target,
        #[serde(deserialize_with = "source")]
        switch_id: Hex,
    },
    Frames {
        target: Target,
        #[serde(with = "nullable_decimal")]
        basis_plan_id: Option<U64>,
        #[serde(with = "decimal")]
        generation: U64,
        #[serde(deserialize_with = "visible_seqs")]
        visible: Vec<SeqRef>,
    },
    Describe {},
    Clock {},
    Feedback {
        target: Target,
        #[serde(deserialize_with = "nullable")]
        presented: Option<Presented>,
        #[serde(deserialize_with = "events")]
        events: Vec<TraceEvent>,
    },
    Play {
        target: Target,
    },
    Start {
        target: Target,
        #[serde(default, skip_serializing_if = "Anchor::buffered")]
        anchor: Anchor,
        mode: Mode,
        #[serde(deserialize_with = "ms")]
        delay_ms: Ms,
        #[serde(
            default,
            deserialize_with = "some",
            skip_serializing_if = "Option::is_none"
        )]
        from: Option<Moment>,
    },
    Query {
        target: Target,
    },
    Read {
        target: Target,
        #[serde(with = "decimal")]
        plan_id: U64,
    },
    Stop {
        target: Target,
    },
}
object_only!(Request);
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(
    remote = "Self",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Reply {
    ReplayBounds {
        target: Target,
        #[serde(deserialize_with = "ms")]
        node_ms: Ms,
        bounds: Bounds,
    },
    ReplayWindow {
        target: Target,
        #[serde(deserialize_with = "ms")]
        node_ms: Ms,
        #[serde(deserialize_with = "ms")]
        configured_delay_ms: Ms,
        #[serde(deserialize_with = "ms")]
        cursor_ms: Ms,
        bounds: Bounds,
        #[serde(deserialize_with = "nullable")]
        plan: Option<Plan>,
    },
    ReplayLost {
        target: Target,
        reason: ReadError,
    },
    FramesSet {
        target: Target,
        #[serde(with = "decimal")]
        generation: U64,
    },
    Disabled {},
    Clocked {
        #[serde(deserialize_with = "ms")]
        node_ms: Ms,
    },
    Accepted {
        target: Target,
        #[serde(deserialize_with = "ms")]
        node_ms: Ms,
        #[serde(deserialize_with = "nullable")]
        drift_ms: Option<f64>,
    },
    Described {
        target: Target,
    },
    Snapshot {
        target: Target,
        #[serde(
            default,
            with = "nullable_decimal",
            skip_serializing_if = "Option::is_none"
        )]
        anchor_seq: Option<U64>,
        /// Which video the held moment belongs to.
        #[serde(
            default,
            deserialize_with = "some",
            skip_serializing_if = "Option::is_none"
        )]
        anchor_axis: Option<StreamAxis>,
        mode: Mode,
        #[serde(deserialize_with = "ms")]
        configured_delay_ms: Ms,
        buffer_sufficient: bool,
        #[serde(deserialize_with = "nullable_ms")]
        completed_start_ms: Option<Ms>,
        #[serde(deserialize_with = "nullable_ms")]
        edge_pts_ms: Option<Ms>,
        #[serde(deserialize_with = "nullable_ms")]
        edge_arrival_ms: Option<Ms>,
        #[serde(deserialize_with = "ms")]
        node_ms: Ms,
        state: State,
        consecutive_underruns: Count,
    },
    ReadOk {
        target: Target,
        #[serde(with = "decimal")]
        plan_id: U64,
        #[serde(with = "decimal")]
        seq: U64,
    },
    ReadFailed {
        target: Target,
        #[serde(with = "decimal")]
        plan_id: U64,
        reason: ReadError,
    },
    Stopped {
        target: Target,
    },
    Rejected {
        reason: Reject,
    },
}
object_only!(Reply);
