//! Typed time-axis primitives and pure conversion helpers.
//!
//! `TakeMs` is the canonical gap-free project axis. Raw stream and normalized
//! PCM coordinates cross into that axis only through the explicit maps here.
//! Cross-axis subtraction is unrepresentable in the public surface: raw and
//! output deltas have their own span types that `TakeMs` cannot consume, and
//! `PcmMs` exposes no arithmetic at all.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Global GOP identity within the media revision that owns it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Seq(pub u64);

impl Seq {
    pub fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

/// Raw OBS or RTMP encoder-clock instant in milliseconds.
///
/// The only arithmetic is a diagnostic raw-axis delta. A raw delta can never
/// be added to `TakeMs`; the sanctioned conversion is `stream_pts_to_take_ms`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct StreamPts(pub u64);

impl StreamPts {
    /// Diagnostic raw-axis span. Not a logical duration.
    pub fn raw_span_since(self, earlier: Self) -> Option<RawSpanMs> {
        self.0.checked_sub(earlier.0).map(RawSpanMs)
    }
}

/// Diagnostic span on the raw encoder clock. Cannot combine with `TakeMs`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct RawSpanMs(pub u64);

/// Gap-free instant measured from the start of one take.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct TakeMs(pub u64);

impl TakeMs {
    pub fn checked_add(self, duration: DurationMs) -> Option<Self> {
        self.0.checked_add(duration.0).map(Self)
    }

    pub fn span_since(self, earlier: Self) -> Option<DurationMs> {
        self.0.checked_sub(earlier.0).map(DurationMs)
    }
}

/// Instant on the normalized-audio timeline supplied to an analysis engine.
///
/// No arithmetic: PCM time reaches `TakeMs` only through `PcmTimingMap`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct PcmMs(pub u64);

/// Nonnegative span on the gap-free take axis, never a coordinate instant.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct DurationMs(pub u64);

impl DurationMs {
    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    pub fn abs_diff(self, other: Self) -> Self {
        Self(self.0.abs_diff(other.0))
    }
}

/// Instant on one derived assembled-output timeline.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct OutputMs(pub u64);

impl OutputMs {
    pub fn checked_add(self, span: OutputSpanMs) -> Option<Self> {
        self.0.checked_add(span.0).map(Self)
    }

    pub fn span_since(self, earlier: Self) -> Option<OutputSpanMs> {
        self.0.checked_sub(earlier.0).map(OutputSpanMs)
    }
}

/// Span on one assembled-output timeline. Cannot combine with `TakeMs`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct OutputSpanMs(pub u64);

/// Validated nonempty half-open range on one take's gap-free axis.
///
/// Fields are private: every value satisfies `start < end`. Wire
/// deserialization enforces the same ordering invariant; the upper bound
/// against a take duration is context-dependent and is enforced by `new` and
/// by the owning command layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeRange {
    start: TakeMs,
    end: TakeMs,
}

impl<'de> Deserialize<'de> for TakeRange {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            start: TakeMs,
            end: TakeMs,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.start >= wire.end {
            return Err(serde::de::Error::custom(format!(
                "invalid takeRange: start {} must be below end {}",
                wire.start.0, wire.end.0
            )));
        }
        Ok(Self {
            start: wire.start,
            end: wire.end,
        })
    }
}

impl TakeRange {
    pub fn new(start: TakeMs, end: TakeMs, duration: DurationMs) -> Result<Self, TimeAxisError> {
        if duration.0 == 0 {
            return Err(TimeAxisError::EmptyTake);
        }
        if start >= end || end.0 > duration.0 {
            return Err(TimeAxisError::InvalidTakeRange {
                start,
                end,
                duration,
            });
        }
        Ok(Self { start, end })
    }

    pub fn start(self) -> TakeMs {
        self.start
    }

    pub fn end(self) -> TakeMs {
        self.end
    }

    /// Half-open point containment: `start <= point < end`.
    pub fn contains_point(self, point: TakeMs) -> bool {
        self.start <= point && point < self.end
    }

    /// Half-open intersection. Touching boundaries do not intersect.
    pub fn intersects(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }

    pub fn length(self) -> DurationMs {
        DurationMs(self.end.0.saturating_sub(self.start.0))
    }
}

/// Canonical cheap identity for the take-owned logical media revision.
///
/// Equality is exact field-for-field equality. No field is normalized, ignored,
/// or inferred during revision comparison. For an empty revision, sequence
/// endpoints are non-owning sentinels and `gop_count` is zero.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeMediaRevision {
    pub project_id: String,
    pub take_id: String,
    pub media_generation: u64,
    pub first_seq: Seq,
    pub last_seq: Seq,
    pub gop_count: u64,
    pub duration_ms: DurationMs,
}

/// Independently measured half-open raw coverage for one GOP.
///
/// `first` is the first measured raw instant and `last` is the exclusive
/// measured raw end. A valid raw conversion additionally requires this span to
/// start at `stream_start` and match the stored logical GOP duration. This
/// prevents a distinct physical-media span from silently becoming `TakeMs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawCoverage {
    pub first: StreamPts,
    pub last: StreamPts,
}

/// Raw-axis usability, in precedence order when several conditions hold:
/// `NonMonotonic` over `Overlapping` over `InsufficientEvidence`. Overlap is
/// reported only between measured raw starts and trusted measured raw ends;
/// fallback-inferred occupancy never asserts an overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RawMappingStatus {
    Valid,
    NonMonotonic,
    Overlapping,
    InsufficientEvidence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedGopTiming {
    pub seq: Seq,
    pub stream_start: StreamPts,
    pub duration: DurationMs,
    pub raw_coverage: Option<RawCoverage>,
}

/// One GOP mapped onto the gap-free axis. All fields are builder-proven
/// invariants and therefore private; construction happens only inside
/// `build_take_time_map`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappedGopTiming {
    seq: Seq,
    stream_start: StreamPts,
    duration: DurationMs,
    take_start: TakeMs,
    take_end: TakeMs,
    raw_start: StreamPts,
    raw_end: StreamPts,
}

impl MappedGopTiming {
    pub fn seq(&self) -> Seq {
        self.seq
    }

    pub fn stream_start(&self) -> StreamPts {
        self.stream_start
    }

    pub fn duration(&self) -> DurationMs {
        self.duration
    }

    pub fn take_start(&self) -> TakeMs {
        self.take_start
    }

    pub fn take_end(&self) -> TakeMs {
        self.take_end
    }
}

/// Complete validated prefix map for one frozen take revision. Fields are
/// private so the builder's invariants (completeness, ordering, exact total,
/// derived raw status) cannot be forged or mutated after construction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakeTimeMap {
    revision: TakeMediaRevision,
    gops: Vec<MappedGopTiming>,
    total: DurationMs,
    raw_mapping_status: RawMappingStatus,
}

impl TakeTimeMap {
    pub fn revision(&self) -> &TakeMediaRevision {
        &self.revision
    }

    pub fn gops(&self) -> &[MappedGopTiming] {
        &self.gops
    }

    pub fn total(&self) -> DurationMs {
        self.total
    }

    pub fn raw_mapping_status(&self) -> RawMappingStatus {
        self.raw_mapping_status
    }

    pub fn is_empty(&self) -> bool {
        self.gops.is_empty()
    }
}

/// Deterministic digest over the exact ordered timing table (sequence,
/// logical bounds, stored duration per GOP, plus the total). Two maps with
/// equal cheap revisions but different prefix tables produce different
/// digests. FNV-1a, stable across runs; not a cryptographic hash.
pub fn timing_table_digest(map: &TakeTimeMap) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    let mut eat = |value: u64| {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    eat(map.total.0);
    eat(map.gops.len() as u64);
    for gop in &map.gops {
        eat(gop.seq.0);
        eat(gop.take_start.0);
        eat(gop.take_end.0);
        eat(gop.duration.0);
    }
    hash
}

/// Validated inclusive sequence range. Fields are private: every value
/// satisfies `first <= last`, including values arriving over the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InclusiveSeqRange {
    first: Seq,
    last: Seq,
}

impl<'de> Deserialize<'de> for InclusiveSeqRange {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            first: Seq,
            last: Seq,
        }
        let wire = Wire::deserialize(deserializer)?;
        if wire.first > wire.last {
            return Err(serde::de::Error::custom(format!(
                "invalid inclusiveSeqRange: first {} exceeds last {}",
                wire.first.0, wire.last.0
            )));
        }
        Ok(Self {
            first: wire.first,
            last: wire.last,
        })
    }
}

impl InclusiveSeqRange {
    pub fn new(first: Seq, last: Seq) -> Result<Self, TimeMapError> {
        if first > last {
            return Err(TimeMapError::InvalidInclusiveSeqRange { first, last });
        }
        Ok(Self { first, last })
    }

    pub fn first(self) -> Seq {
        self.first
    }

    pub fn last(self) -> Seq {
        self.last
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TimeAxisError {
    #[error("an empty take has no nonempty range")]
    EmptyTake,
    #[error("invalid take range {start:?}..{end:?} for duration {duration:?}")]
    InvalidTakeRange {
        start: TakeMs,
        end: TakeMs,
        duration: DurationMs,
    },
    #[error("word selection is out of order: first {first:?}, last {last:?}")]
    WordSelectionOutOfOrder { first: TakeRange, last: TakeRange },
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TimeMapError {
    #[error("empty take revision declares {actual} GOPs instead of zero")]
    EmptyTakeGopCount { actual: u64 },
    #[error("empty take revision has {actual} timing rows")]
    EmptyTakeHasRows { actual: usize },
    #[error("nonempty take revision has no GOPs")]
    NonEmptyTakeHasNoGops,
    #[error("invalid sequence range {first:?}..={last:?}")]
    InvalidSequenceRange { first: Seq, last: Seq },
    #[error("revision GOP count {actual} does not match sequence count {expected}")]
    GopCountMismatch { expected: u64, actual: u64 },
    #[error("missing timing row for sequence {expected:?}")]
    MissingSequence { expected: Seq },
    #[error("duplicate timing row for sequence {seq:?}")]
    DuplicateSequence { seq: Seq },
    #[error("timing rows are reordered at {previous:?} then {current:?}")]
    ReorderedSequence { previous: Seq, current: Seq },
    #[error("unexpected timing row for sequence {actual:?}")]
    UnexpectedSequence { actual: Seq },
    #[error("GOP {seq:?} has zero stored duration")]
    ZeroGopDuration { seq: Seq },
    #[error("logical take prefix overflows at GOP {seq:?}")]
    PrefixOverflow { seq: Seq },
    #[error("logical prefix total {actual:?} does not match revision duration {expected:?}")]
    DurationMismatch {
        expected: DurationMs,
        actual: DurationMs,
    },
    #[error("raw stream mapping is unavailable: {0:?}")]
    RawMappingUnavailable(RawMappingStatus),
    #[error("an empty take has no GOP projection")]
    EmptyTakeProjection,
    #[error("projection range {range:?} is invalid for duration {duration:?}")]
    InvalidProjectionRange {
        range: TakeRange,
        duration: DurationMs,
    },
    #[error("range {range:?} intersects no logical GOP")]
    ProjectionHasNoGop { range: TakeRange },
    #[error("invalid inclusive sequence range {first:?}..={last:?}")]
    InvalidInclusiveSeqRange { first: Seq, last: Seq },
}

/// Builds the complete logical prefix map and separately classifies raw-time
/// usability. Missing raw coverage uses `stream_start + duration` only as an
/// internal fallback boundary; that fallback always leaves the raw status
/// below `Valid`, so raw conversion can never consume the inference.
pub fn build_take_time_map<I>(
    revision: TakeMediaRevision,
    timings: I,
) -> Result<TakeTimeMap, TimeMapError>
where
    I: IntoIterator<Item = ResolvedGopTiming>,
{
    let timings: Vec<_> = timings.into_iter().collect();

    if revision.duration_ms.0 == 0 {
        if revision.gop_count != 0 {
            return Err(TimeMapError::EmptyTakeGopCount {
                actual: revision.gop_count,
            });
        }
        if !timings.is_empty() {
            return Err(TimeMapError::EmptyTakeHasRows {
                actual: timings.len(),
            });
        }
        return Ok(TakeTimeMap {
            revision,
            gops: Vec::new(),
            total: DurationMs(0),
            raw_mapping_status: RawMappingStatus::InsufficientEvidence,
        });
    }

    if revision.gop_count == 0 {
        return Err(TimeMapError::NonEmptyTakeHasNoGops);
    }
    if revision.last_seq < revision.first_seq {
        return Err(TimeMapError::InvalidSequenceRange {
            first: revision.first_seq,
            last: revision.last_seq,
        });
    }

    let expected_count = revision
        .last_seq
        .0
        .checked_sub(revision.first_seq.0)
        .and_then(|span| span.checked_add(1))
        .ok_or(TimeMapError::InvalidSequenceRange {
            first: revision.first_seq,
            last: revision.last_seq,
        })?;
    if revision.gop_count != expected_count {
        return Err(TimeMapError::GopCountMismatch {
            expected: expected_count,
            actual: revision.gop_count,
        });
    }

    for pair in timings.windows(2) {
        let previous = pair[0].seq;
        let current = pair[1].seq;
        if current == previous {
            return Err(TimeMapError::DuplicateSequence { seq: current });
        }
        if current < previous {
            return Err(TimeMapError::ReorderedSequence { previous, current });
        }
    }

    for (index, timing) in timings.iter().enumerate() {
        let offset = u64::try_from(index).map_err(|_| TimeMapError::InvalidSequenceRange {
            first: revision.first_seq,
            last: revision.last_seq,
        })?;
        let expected = revision.first_seq.0.checked_add(offset).map(Seq).ok_or(
            TimeMapError::InvalidSequenceRange {
                first: revision.first_seq,
                last: revision.last_seq,
            },
        )?;
        if expected > revision.last_seq {
            return Err(TimeMapError::UnexpectedSequence { actual: timing.seq });
        }
        if timing.seq > expected {
            return Err(TimeMapError::MissingSequence { expected });
        }
        if timing.seq < expected {
            return Err(TimeMapError::UnexpectedSequence { actual: timing.seq });
        }
    }

    let actual_count = u64::try_from(timings.len()).unwrap_or(u64::MAX);
    if actual_count < expected_count {
        let missing = revision
            .first_seq
            .0
            .checked_add(actual_count)
            .map(Seq)
            .ok_or(TimeMapError::InvalidSequenceRange {
                first: revision.first_seq,
                last: revision.last_seq,
            })?;
        return Err(TimeMapError::MissingSequence { expected: missing });
    }
    if actual_count > expected_count {
        return Err(TimeMapError::UnexpectedSequence {
            actual: timings[expected_count as usize].seq,
        });
    }

    let mut gops = Vec::with_capacity(timings.len());
    let mut prefix = DurationMs(0);
    let mut raw_evidence_complete = true;
    let mut raw_non_monotonic = false;
    let mut raw_overlapping = false;
    let mut previous_stream_start: Option<StreamPts> = None;
    // Trusted raw end of the previous GOP: present only when its measured
    // coverage was exact, so fallback occupancy never asserts an overlap.
    let mut previous_trusted_raw_end: Option<StreamPts> = None;

    for timing in timings {
        if timing.duration.0 == 0 {
            return Err(TimeMapError::ZeroGopDuration { seq: timing.seq });
        }

        let take_start = TakeMs(prefix.0);
        prefix = prefix
            .checked_add(timing.duration)
            .ok_or(TimeMapError::PrefixOverflow { seq: timing.seq })?;
        let take_end = TakeMs(prefix.0);

        if let Some(previous) = previous_stream_start {
            if timing.stream_start <= previous {
                raw_non_monotonic = true;
            }
        }

        let fallback_end = timing.stream_start.0.checked_add(timing.duration.0);
        let (raw_start, raw_end, exact) = match timing.raw_coverage {
            Some(coverage) => {
                let span = coverage.last.0.checked_sub(coverage.first.0);
                let exact = coverage.first == timing.stream_start
                    && span == Some(timing.duration.0)
                    && coverage.first < coverage.last;
                if !exact {
                    raw_evidence_complete = false;
                }
                let end = if coverage.first < coverage.last {
                    coverage.last
                } else {
                    StreamPts(fallback_end.unwrap_or(timing.stream_start.0))
                };
                (coverage.first, end, exact)
            }
            None => {
                raw_evidence_complete = false;
                (
                    timing.stream_start,
                    StreamPts(fallback_end.unwrap_or(timing.stream_start.0)),
                    false,
                )
            }
        };

        // Overlap is asserted only between a trusted previous end and a
        // measured current start, so an inferred fallback boundary can lower
        // confidence but never manufacture an overlap claim.
        let current_start_measured = timing.raw_coverage.is_some();
        if let Some(previous_end) = previous_trusted_raw_end {
            if current_start_measured && previous_end > raw_start {
                raw_overlapping = true;
            }
        }

        gops.push(MappedGopTiming {
            seq: timing.seq,
            stream_start: timing.stream_start,
            duration: timing.duration,
            take_start,
            take_end,
            raw_start,
            raw_end,
        });
        previous_stream_start = Some(timing.stream_start);
        previous_trusted_raw_end = exact.then_some(raw_end);
    }

    if prefix != revision.duration_ms {
        return Err(TimeMapError::DurationMismatch {
            expected: revision.duration_ms,
            actual: prefix,
        });
    }

    let raw_mapping_status = if raw_non_monotonic {
        RawMappingStatus::NonMonotonic
    } else if raw_overlapping {
        RawMappingStatus::Overlapping
    } else if !raw_evidence_complete {
        RawMappingStatus::InsufficientEvidence
    } else {
        RawMappingStatus::Valid
    };

    Ok(TakeTimeMap {
        revision,
        gops,
        total: prefix,
        raw_mapping_status,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamPtsSource {
    WithinGop { seq: Seq, offset: DurationMs },
    CollapsedGap { before: Seq, after: Seq },
    TakeEnd { last: Seq },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappedTakeInstant {
    pub at: TakeMs,
    pub source: StreamPtsSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamPtsLocation {
    BeforeTake,
    Mapped(MappedTakeInstant),
    AfterTake,
}

pub fn stream_pts_to_take_ms(
    map: &TakeTimeMap,
    pts: StreamPts,
) -> Result<StreamPtsLocation, TimeMapError> {
    if map.raw_mapping_status != RawMappingStatus::Valid {
        return Err(TimeMapError::RawMappingUnavailable(map.raw_mapping_status));
    }

    let first = map.gops.first().ok_or(TimeMapError::RawMappingUnavailable(
        RawMappingStatus::InsufficientEvidence,
    ))?;
    if pts < first.raw_start {
        return Ok(StreamPtsLocation::BeforeTake);
    }

    for (index, gop) in map.gops.iter().enumerate() {
        if pts < gop.raw_start {
            let previous = &map.gops[index - 1];
            return Ok(StreamPtsLocation::Mapped(MappedTakeInstant {
                at: previous.take_end,
                source: StreamPtsSource::CollapsedGap {
                    before: previous.seq,
                    after: gop.seq,
                },
            }));
        }

        if pts < gop.raw_end {
            // Sanctioned conversion: a Valid status proves this GOP's raw
            // coverage is exact, so the raw offset equals the logical offset.
            let offset = pts
                .0
                .checked_sub(gop.raw_start.0)
                .map(DurationMs)
                .ok_or(TimeMapError::RawMappingUnavailable(map.raw_mapping_status))?;
            let at = gop
                .take_start
                .checked_add(offset)
                .ok_or(TimeMapError::PrefixOverflow { seq: gop.seq })?;
            return Ok(StreamPtsLocation::Mapped(MappedTakeInstant {
                at,
                source: StreamPtsSource::WithinGop {
                    seq: gop.seq,
                    offset,
                },
            }));
        }

        if index + 1 == map.gops.len() && pts == gop.raw_end {
            return Ok(StreamPtsLocation::Mapped(MappedTakeInstant {
                at: TakeMs(map.total.0),
                source: StreamPtsSource::TakeEnd { last: gop.seq },
            }));
        }
    }

    Ok(StreamPtsLocation::AfterTake)
}

pub fn project_take_range_to_gops(
    map: &TakeTimeMap,
    range: TakeRange,
) -> Result<InclusiveSeqRange, TimeMapError> {
    if map.is_empty() {
        return Err(TimeMapError::EmptyTakeProjection);
    }
    if range.end.0 > map.total.0 {
        return Err(TimeMapError::InvalidProjectionRange {
            range,
            duration: map.total,
        });
    }

    let mut first = None;
    let mut last = None;
    for gop in &map.gops {
        if gop.take_start < range.end && gop.take_end > range.start {
            first.get_or_insert(gop.seq);
            last = Some(gop.seq);
        }
    }

    match (first, last) {
        (Some(first), Some(last)) => Ok(InclusiveSeqRange { first, last }),
        _ => Err(TimeMapError::ProjectionHasNoGop { range }),
    }
}

pub fn coalesce_seq_ranges(mut ranges: Vec<InclusiveSeqRange>) -> Vec<InclusiveSeqRange> {
    ranges.sort_by_key(|range| (range.first, range.last));
    let mut merged: Vec<InclusiveSeqRange> = Vec::with_capacity(ranges.len());

    for range in ranges {
        if let Some(current) = merged.last_mut() {
            let adjacent_or_overlapping =
                current.last.0 == u64::MAX || range.first.0 <= current.last.0.saturating_add(1);
            if adjacent_or_overlapping {
                if range.last > current.last {
                    current.last = range.last;
                }
                continue;
            }
        }
        merged.push(range);
    }

    merged
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PressTrimError {
    #[error("an empty take cannot produce a press trim")]
    EmptyTake,
    #[error("press evidence belongs to a different media revision")]
    RevisionMismatch,
    #[error(transparent)]
    TimeMap(#[from] TimeMapError),
    #[error("start press is after the take")]
    StartAfterTake,
    #[error("end press is before the take")]
    EndBeforeTake,
    #[error("press trim is reversed: start {start:?}, end {end:?}")]
    Reversed { start: TakeMs, end: TakeMs },
    #[error("press trim is degenerate at {at:?}")]
    Degenerate { at: TakeMs },
    #[error(transparent)]
    InvalidRange(#[from] TimeAxisError),
}

/// Role-sensitive press-trim derivation, bound to one exact media revision.
///
/// The caller supplies the revision the press stamps belong to; a map built
/// for any other revision is rejected before either stamp is mapped, so a
/// plausible-but-wrong trim from a foreign take cannot be produced.
pub fn derive_press_trim(
    expected: &TakeMediaRevision,
    press_start: Option<StreamPts>,
    press_end: Option<StreamPts>,
    map: &TakeTimeMap,
) -> Result<TakeRange, PressTrimError> {
    if expected != &map.revision {
        return Err(PressTrimError::RevisionMismatch);
    }
    if map.is_empty() {
        return Err(PressTrimError::EmptyTake);
    }

    let start = match press_start {
        None => TakeMs(0),
        Some(pts) => match stream_pts_to_take_ms(map, pts)? {
            StreamPtsLocation::BeforeTake => TakeMs(0),
            StreamPtsLocation::Mapped(mapped) => mapped.at,
            StreamPtsLocation::AfterTake => return Err(PressTrimError::StartAfterTake),
        },
    };

    let end = match press_end {
        None => TakeMs(map.total.0),
        Some(pts) => match stream_pts_to_take_ms(map, pts)? {
            StreamPtsLocation::BeforeTake => return Err(PressTrimError::EndBeforeTake),
            StreamPtsLocation::Mapped(mapped) => mapped.at,
            StreamPtsLocation::AfterTake => TakeMs(map.total.0),
        },
    };

    if end < start {
        return Err(PressTrimError::Reversed { start, end });
    }
    if end == start {
        return Err(PressTrimError::Degenerate { at: start });
    }

    Ok(TakeRange::new(start, end, map.total)?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GopPcmSpan {
    pub seq: Seq,
    pub pcm_start_sample: u64,
    pub pcm_sample_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MappedPcmSpan {
    seq: Seq,
    pcm_start_sample: u64,
    pcm_sample_count: u64,
    take_start: TakeMs,
    take_end: TakeMs,
}

/// How well the PCM-to-take coordinate of one piece of evidence is qualified.
///
/// This is the TIMING axis and it is deliberately separate from the ASR engine's own precision
/// gate: an engine may be perfectly qualified and still sit on a time coordinate that is only
/// approximate, and the weaker of the two always wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimingQualificationKind {
    /// Good enough to navigate to, never exact. The codec priming folded into the map is an
    /// ASSUMPTION whose end-to-end behaviour a fixture measured for this source configuration;
    /// the stream carries no encoder identity, so it is never proven for this take.
    ApproximateNavigation,
    /// No qualification travelled with this evidence (for example, legacy artifacts).
    /// Never upgraded retroactively.
    Unknown,
}

/// The one approximate-navigation profile qualified by extraction fixtures. These constants are the
/// validator allowlist AND the extraction source of truth; passing the profile says nothing about
/// which encoder produced a particular take.
pub const APPROXIMATE_NAVIGATION_SOURCE_RATE_HZ: u32 = 48_000;
pub const APPROXIMATE_NAVIGATION_ASSUMED_PRIMING_SOURCE_SAMPLES: u64 = 1024;
pub const APPROXIMATE_NAVIGATION_MEASURED_CONFIGURATION_ENCODER: &str = "ffmpeg-aac";
pub const APPROXIMATE_NAVIGATION_CITED_DELAYS: [(&str, u64); 2] =
    [("libfdk_aac", 2048), ("common-hardware", 2112)];

/// One published AAC-LC encoder delay that differs from the assumption, kept as an ILLUSTRATION
/// of the kind of shift a different encoder would cause.
///
/// These are cited examples, not a survey and not a maximum: an encoder outside this list can
/// shift further. Nothing may read `shift_normalized_samples` as an error bound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CitedDelayExample {
    /// The encoder the delay is published for (documentation, not a detection result).
    pub encoder: String,
    /// That encoder's delay at the source rate.
    pub delay_source_samples: u64,
    /// How far this evidence's positions would shift if the take had actually been encoded that
    /// way: `|delay - assumed|` converted to normalized samples.
    pub shift_normalized_samples: u64,
}

/// What an `ApproximateNavigation` qualification actually rests on.
///
/// Every number here is either an assumption or a fixture measurement of a CONFIGURATION. None
/// of it is a measurement of the take being described.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssumedPrimingBasis {
    /// Codec priming ASSUMED at the source rate and folded into the map's first span.
    pub assumed_priming_source_samples: u64,
    /// The same assumption in normalized samples: exactly what the map shifted by.
    pub assumed_priming_normalized_samples: u64,
    /// Source sample rate a fixture measured this configuration at end to end.
    pub measured_configuration_source_rate_hz: u32,
    /// The encoder the fixtures used. Recording which encoder was MEASURED, not which encoder
    /// produced this take, which the retained evidence cannot tell.
    pub measured_configuration_encoder: String,
    /// Cited alternate delays. Examples only; see `CitedDelayExample`.
    pub cited_delay_examples: Vec<CitedDelayExample>,
}

/// The canonical qualification shape. One type is used by the live timing map and by persisted
/// transcript evidence so the two can never disagree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingQualification {
    pub kind: TimingQualificationKind,
    /// Present exactly when `kind` is `ApproximateNavigation`; validators reject any other pairing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<AssumedPrimingBasis>,
}

impl TimingQualification {
    /// Evidence carrying no qualification. Older artifacts without this field read back as this,
    /// and it is never turned into a stronger claim afterwards.
    pub fn unknown() -> Self {
        Self {
            kind: TimingQualificationKind::Unknown,
            basis: None,
        }
    }

    pub fn approximate_navigation(basis: AssumedPrimingBasis) -> Self {
        Self {
            kind: TimingQualificationKind::ApproximateNavigation,
            basis: Some(basis),
        }
    }

    /// Construct the only approximate-navigation profile currently qualified by extraction fixtures.
    /// The profile records a fixture configuration and an assumption, never per-take encoder proof.
    pub fn current_approximate_navigation(
        normalized_rate_hz: u32,
    ) -> Result<Self, TimingQualificationError> {
        let qualification =
            Self::approximate_navigation(canonical_approximate_basis(normalized_rate_hz)?);
        qualification.check_shape(normalized_rate_hz)?;
        Ok(qualification)
    }

    /// Typed policy, matched exhaustively on purpose: a new variant cannot be added without
    /// deciding what it authorizes. No variant that exists today authorizes precision edits,
    /// because no evidence produced today measures the take's own encoder delay.
    pub fn authorizes_precision_edits(&self) -> bool {
        match self.kind {
            TimingQualificationKind::ApproximateNavigation => false,
            TimingQualificationKind::Unknown => false,
        }
    }

    /// Whether positions may be used to seek, scrub, and highlight words.
    pub fn authorizes_navigation(&self) -> bool {
        match self.kind {
            TimingQualificationKind::ApproximateNavigation => true,
            TimingQualificationKind::Unknown => false,
        }
    }

    /// Structural self-consistency plus an explicit allowlist: `Unknown` carries no basis, while
    /// `ApproximateNavigation` must be the exact 48 kHz AAC-LC profile qualified by extraction fixtures.
    /// Every count is positive and all conversions use checked arithmetic. Future profiles require
    /// a deliberate new validator branch and tests; arbitrary self-consistent JSON is not enough.
    pub fn check_shape(&self, normalized_rate_hz: u32) -> Result<(), TimingQualificationError> {
        match (self.kind, &self.basis) {
            (TimingQualificationKind::Unknown, None) => Ok(()),
            (TimingQualificationKind::Unknown, Some(_)) => {
                Err(TimingQualificationError::UnknownCarriesBasis)
            }
            (TimingQualificationKind::ApproximateNavigation, None) => {
                Err(TimingQualificationError::MissingBasis)
            }
            (TimingQualificationKind::ApproximateNavigation, Some(basis)) => {
                for (value, field) in [
                    (u64::from(normalized_rate_hz), "normalizedRateHz"),
                    (
                        basis.assumed_priming_source_samples,
                        "assumedPrimingSourceSamples",
                    ),
                    (
                        basis.assumed_priming_normalized_samples,
                        "assumedPrimingNormalizedSamples",
                    ),
                    (
                        u64::from(basis.measured_configuration_source_rate_hz),
                        "measuredConfigurationSourceRateHz",
                    ),
                ] {
                    if value == 0 {
                        return Err(TimingQualificationError::InvalidCount { field });
                    }
                }
                if basis.measured_configuration_encoder.trim().is_empty() {
                    return Err(TimingQualificationError::EmptyIdentity {
                        field: "measuredConfigurationEncoder",
                    });
                }

                let expected = normalized_of(
                    basis.assumed_priming_source_samples,
                    basis.measured_configuration_source_rate_hz,
                    normalized_rate_hz,
                )?;
                if basis.assumed_priming_normalized_samples != expected {
                    return Err(TimingQualificationError::InconsistentNormalizedPriming {
                        declared: basis.assumed_priming_normalized_samples,
                        expected,
                    });
                }
                for example in &basis.cited_delay_examples {
                    if example.encoder.trim().is_empty() {
                        return Err(TimingQualificationError::EmptyIdentity {
                            field: "citedDelayExamples[].encoder",
                        });
                    }
                    if example.delay_source_samples == 0 {
                        return Err(TimingQualificationError::InvalidCount {
                            field: "citedDelayExamples[].delaySourceSamples",
                        });
                    }
                    if example.shift_normalized_samples == 0 {
                        return Err(TimingQualificationError::InvalidCount {
                            field: "citedDelayExamples[].shiftNormalizedSamples",
                        });
                    }
                    if example.delay_source_samples == basis.assumed_priming_source_samples {
                        return Err(TimingQualificationError::CitedExampleMatchesAssumption {
                            delay_source_samples: example.delay_source_samples,
                        });
                    }
                    let shift = normalized_of(
                        example
                            .delay_source_samples
                            .abs_diff(basis.assumed_priming_source_samples),
                        basis.measured_configuration_source_rate_hz,
                        normalized_rate_hz,
                    )?;
                    if example.shift_normalized_samples != shift {
                        return Err(TimingQualificationError::InconsistentCitedShift {
                            declared: example.shift_normalized_samples,
                            expected: shift,
                        });
                    }
                }

                let canonical = canonical_approximate_basis(normalized_rate_hz)?;
                if basis.assumed_priming_source_samples != canonical.assumed_priming_source_samples
                {
                    return Err(TimingQualificationError::UnsupportedApproximateProfile {
                        field: "assumedPrimingSourceSamples",
                    });
                }
                if basis.measured_configuration_source_rate_hz
                    != canonical.measured_configuration_source_rate_hz
                {
                    return Err(TimingQualificationError::UnsupportedApproximateProfile {
                        field: "measuredConfigurationSourceRateHz",
                    });
                }
                if basis.measured_configuration_encoder != canonical.measured_configuration_encoder
                {
                    return Err(TimingQualificationError::UnsupportedApproximateProfile {
                        field: "measuredConfigurationEncoder",
                    });
                }
                if basis.cited_delay_examples.len() != canonical.cited_delay_examples.len() {
                    return Err(TimingQualificationError::UnsupportedApproximateProfile {
                        field: "citedDelayExamples.length",
                    });
                }
                for (actual, expected) in basis
                    .cited_delay_examples
                    .iter()
                    .zip(&canonical.cited_delay_examples)
                {
                    if actual.encoder != expected.encoder {
                        return Err(TimingQualificationError::UnsupportedApproximateProfile {
                            field: "citedDelayExamples[].encoder",
                        });
                    }
                    if actual.delay_source_samples != expected.delay_source_samples {
                        return Err(TimingQualificationError::UnsupportedApproximateProfile {
                            field: "citedDelayExamples[].delaySourceSamples",
                        });
                    }
                }
                Ok(())
            }
        }
    }
}

fn canonical_approximate_basis(
    normalized_rate_hz: u32,
) -> Result<AssumedPrimingBasis, TimingQualificationError> {
    if normalized_rate_hz == 0 {
        return Err(TimingQualificationError::InvalidCount {
            field: "normalizedRateHz",
        });
    }
    let assumed_priming_normalized_samples = normalized_of(
        APPROXIMATE_NAVIGATION_ASSUMED_PRIMING_SOURCE_SAMPLES,
        APPROXIMATE_NAVIGATION_SOURCE_RATE_HZ,
        normalized_rate_hz,
    )?;
    if assumed_priming_normalized_samples == 0 {
        return Err(TimingQualificationError::InvalidCount {
            field: "assumedPrimingNormalizedSamples",
        });
    }
    let mut cited_delay_examples = Vec::with_capacity(APPROXIMATE_NAVIGATION_CITED_DELAYS.len());
    for (encoder, delay_source_samples) in APPROXIMATE_NAVIGATION_CITED_DELAYS {
        let shift_normalized_samples = normalized_of(
            delay_source_samples.abs_diff(APPROXIMATE_NAVIGATION_ASSUMED_PRIMING_SOURCE_SAMPLES),
            APPROXIMATE_NAVIGATION_SOURCE_RATE_HZ,
            normalized_rate_hz,
        )?;
        if delay_source_samples == 0 || shift_normalized_samples == 0 {
            return Err(TimingQualificationError::InvalidCount {
                field: "citedDelayExamples",
            });
        }
        cited_delay_examples.push(CitedDelayExample {
            encoder: encoder.to_string(),
            delay_source_samples,
            shift_normalized_samples,
        });
    }
    Ok(AssumedPrimingBasis {
        assumed_priming_source_samples: APPROXIMATE_NAVIGATION_ASSUMED_PRIMING_SOURCE_SAMPLES,
        assumed_priming_normalized_samples,
        measured_configuration_source_rate_hz: APPROXIMATE_NAVIGATION_SOURCE_RATE_HZ,
        measured_configuration_encoder: APPROXIMATE_NAVIGATION_MEASURED_CONFIGURATION_ENCODER
            .to_string(),
        cited_delay_examples,
    })
}

/// Exact rational `value * normalized_rate / source_rate`, floored once. Mirrors the extraction
/// service's own conversion so a declared assumption cannot drift from the arithmetic that used it.
fn normalized_of(
    value: u64,
    source_rate_hz: u32,
    normalized_rate_hz: u32,
) -> Result<u64, TimingQualificationError> {
    let scaled = u128::from(value)
        .checked_mul(u128::from(normalized_rate_hz))
        .ok_or(TimingQualificationError::Overflow)?
        / u128::from(source_rate_hz.max(1));
    u64::try_from(scaled).map_err(|_| TimingQualificationError::Overflow)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum TimingQualificationError {
    #[error("an unknown timing qualification must not carry a priming basis")]
    UnknownCarriesBasis,
    #[error("an approximate-navigation timing qualification requires a priming basis")]
    MissingBasis,
    #[error("timing qualification count {field} must be positive")]
    InvalidCount { field: &'static str },
    #[error("timing qualification identity {field} is empty")]
    EmptyIdentity { field: &'static str },
    #[error(
        "declared normalized priming {declared} does not match the exact conversion {expected}"
    )]
    InconsistentNormalizedPriming { declared: u64, expected: u64 },
    #[error("a cited delay example of {delay_source_samples} samples is the assumption itself")]
    CitedExampleMatchesAssumption { delay_source_samples: u64 },
    #[error("declared cited shift {declared} does not match the exact conversion {expected}")]
    InconsistentCitedShift { declared: u64, expected: u64 },
    #[error("the approximate-navigation profile field {field} is not currently qualified")]
    UnsupportedApproximateProfile { field: &'static str },
    #[error("timing qualification arithmetic overflows")]
    Overflow,
}

/// Piecewise PCM-to-take conversion, residual-validated at construction and
/// bound to the exact timing table it was built from.
///
/// Construction fails when any per-GOP residual between the exact rational
/// PCM span and the stored logical span exceeds the caller's bound, so a map
/// that converts is always a map that passed the gate.
///
/// The map also CARRIES its own `TimingQualification`: the residual gate proves the map covers
/// the samples that exist, and the qualification says how well the sample coordinate is tied to
/// real audio content. Both travel together so a consumer cannot pick up the positions and leave
/// the caveat behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcmTimingMap {
    revision: TakeMediaRevision,
    timing_digest: u64,
    sample_rate: u32,
    spans: Vec<MappedPcmSpan>,
    total_samples: u64,
    total_take: DurationMs,
    qualification: TimingQualification,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PcmMapError {
    #[error("PCM sample rate must be positive")]
    InvalidSampleRate,
    #[error("PCM span count {actual} does not match GOP count {expected}")]
    SpanCountMismatch { expected: usize, actual: usize },
    #[error("PCM span {index} has sequence {actual:?}, expected {expected:?}")]
    SequenceMismatch {
        index: usize,
        expected: Seq,
        actual: Seq,
    },
    #[error("PCM span {index} starts at sample {actual}, expected {expected}")]
    NonContiguousSamples {
        index: usize,
        expected: u64,
        actual: u64,
    },
    #[error("PCM span for GOP {seq:?} has zero samples")]
    ZeroSampleCount { seq: Seq },
    #[error("PCM sample range overflows at GOP {seq:?}")]
    SampleRangeOverflow { seq: Seq },
    #[error("an empty PCM map has no mappable instant")]
    EmptyMap,
    #[error("PCM instant {at:?} is beyond total sample coverage")]
    PcmOutOfBounds { at: PcmMs },
    #[error("PCM to take conversion overflows")]
    ConversionOverflow,
    #[error("PCM map revision or timing table does not match the take time map")]
    RevisionMismatch,
    #[error(
        "PCM residual for GOP {seq:?} exceeds the bound (samples {sample_count} at {sample_rate} Hz vs stored {stored_span:?}, bound {bound:?})"
    )]
    ResidualExceeded {
        seq: Seq,
        sample_count: u64,
        sample_rate: u32,
        stored_span: DurationMs,
        bound: DurationMs,
    },
    #[error("the timing qualification is malformed: {0}")]
    InvalidQualification(TimingQualificationError),
}

impl PcmTimingMap {
    /// Builds and residual-validates in one step. The per-GOP residual test is
    /// exact rational arithmetic: `|samples * 1000 - stored_ms * rate|` must
    /// not exceed `bound_ms * rate`. No truncation happens before comparison.
    pub fn build(
        take_map: &TakeTimeMap,
        spans: Vec<GopPcmSpan>,
        sample_rate: u32,
        per_gop_bound: DurationMs,
        qualification: TimingQualification,
    ) -> Result<Self, PcmMapError> {
        if sample_rate == 0 {
            return Err(PcmMapError::InvalidSampleRate);
        }
        qualification
            .check_shape(sample_rate)
            .map_err(PcmMapError::InvalidQualification)?;
        if spans.len() != take_map.gops.len() {
            return Err(PcmMapError::SpanCountMismatch {
                expected: take_map.gops.len(),
                actual: spans.len(),
            });
        }

        let rate = u128::from(sample_rate);
        let bound_scaled = u128::from(per_gop_bound.0)
            .checked_mul(rate)
            .ok_or(PcmMapError::ConversionOverflow)?;

        let mut mapped = Vec::with_capacity(spans.len());
        let mut next_sample = 0_u64;
        for (index, (span, gop)) in spans.into_iter().zip(&take_map.gops).enumerate() {
            if span.seq != gop.seq {
                return Err(PcmMapError::SequenceMismatch {
                    index,
                    expected: gop.seq,
                    actual: span.seq,
                });
            }
            if span.pcm_start_sample != next_sample {
                return Err(PcmMapError::NonContiguousSamples {
                    index,
                    expected: next_sample,
                    actual: span.pcm_start_sample,
                });
            }
            if span.pcm_sample_count == 0 {
                return Err(PcmMapError::ZeroSampleCount { seq: span.seq });
            }
            next_sample = span
                .pcm_start_sample
                .checked_add(span.pcm_sample_count)
                .ok_or(PcmMapError::SampleRangeOverflow { seq: span.seq })?;

            let pcm_scaled = u128::from(span.pcm_sample_count)
                .checked_mul(1000)
                .ok_or(PcmMapError::ConversionOverflow)?;
            let stored_scaled = u128::from(gop.duration.0)
                .checked_mul(rate)
                .ok_or(PcmMapError::ConversionOverflow)?;
            let residual_scaled = pcm_scaled.abs_diff(stored_scaled);
            if residual_scaled > bound_scaled {
                return Err(PcmMapError::ResidualExceeded {
                    seq: span.seq,
                    sample_count: span.pcm_sample_count,
                    sample_rate,
                    stored_span: gop.duration,
                    bound: per_gop_bound,
                });
            }

            mapped.push(MappedPcmSpan {
                seq: span.seq,
                pcm_start_sample: span.pcm_start_sample,
                pcm_sample_count: span.pcm_sample_count,
                take_start: gop.take_start,
                take_end: gop.take_end,
            });
        }

        Ok(Self {
            revision: take_map.revision.clone(),
            timing_digest: timing_table_digest(take_map),
            sample_rate,
            spans: mapped,
            total_samples: next_sample,
            total_take: take_map.total,
            qualification,
        })
    }

    /// The exact media revision this PCM map was built from.
    pub fn revision(&self) -> &TakeMediaRevision {
        &self.revision
    }

    /// Digest of the exact ordered logical timing table this PCM map was built from.
    pub fn timing_table_digest(&self) -> u64 {
        self.timing_digest
    }

    /// How well this map's sample coordinate is tied to real audio content. Read this before
    /// doing anything with a converted position other than navigating to it.
    pub fn qualification(&self) -> &TimingQualification {
        &self.qualification
    }

    /// Convenience for the precision-edit policy check. Always false for the
    /// qualifications extraction can produce; see `TimingQualification::authorizes_precision_edits`.
    pub fn authorizes_precision_edits(&self) -> bool {
        self.qualification.authorizes_precision_edits()
    }

    /// True only when the supplied map has the exact revision AND the exact
    /// ordered timing table this PCM map was built from.
    pub fn matches(&self, take_map: &TakeTimeMap) -> bool {
        self.revision == take_map.revision && self.timing_digest == timing_table_digest(take_map)
    }

    /// Converts normalized PCM time through the owning GOP's sample span.
    ///
    /// The rational PCM coordinate is carried through the piecewise scaling
    /// and floored exactly once at the end, so sub-sample precision is not
    /// discarded before scaling and sample rates below 1000 Hz remain exact.
    pub fn pcm_to_take_ms(&self, at: PcmMs) -> Result<TakeMs, PcmMapError> {
        if self.spans.is_empty() {
            return Err(PcmMapError::EmptyMap);
        }

        let rate = u128::from(self.sample_rate);
        // Position and boundaries share the unit "sample-thousandths":
        // pcm_ms * rate == sample_index * 1000 at exact sample instants.
        let position = u128::from(at.0)
            .checked_mul(rate)
            .ok_or(PcmMapError::ConversionOverflow)?;
        let total_position = u128::from(self.total_samples)
            .checked_mul(1000)
            .ok_or(PcmMapError::ConversionOverflow)?;
        if position > total_position {
            return Err(PcmMapError::PcmOutOfBounds { at });
        }
        if position == total_position {
            return Ok(TakeMs(self.total_take.0));
        }

        let span = self
            .spans
            .iter()
            .find(|span| {
                let lo = u128::from(span.pcm_start_sample) * 1000;
                let hi = u128::from(span.pcm_start_sample + span.pcm_sample_count) * 1000;
                lo <= position && position < hi
            })
            .ok_or(PcmMapError::PcmOutOfBounds { at })?;

        let lo = u128::from(span.pcm_start_sample) * 1000;
        let offset = position - lo;
        let logical_length = span
            .take_end
            .0
            .checked_sub(span.take_start.0)
            .ok_or(PcmMapError::ConversionOverflow)?;
        let denominator = u128::from(span.pcm_sample_count)
            .checked_mul(1000)
            .ok_or(PcmMapError::ConversionOverflow)?;
        let scaled = offset
            .checked_mul(u128::from(logical_length))
            .ok_or(PcmMapError::ConversionOverflow)?
            / denominator;
        let scaled = u64::try_from(scaled).map_err(|_| PcmMapError::ConversionOverflow)?;
        span.take_start
            .checked_add(DurationMs(scaled))
            .ok_or(PcmMapError::ConversionOverflow)
    }
}

pub fn build_pcm_timing_map(
    take_map: &TakeTimeMap,
    spans: Vec<GopPcmSpan>,
    sample_rate: u32,
    per_gop_bound: DurationMs,
    qualification: TimingQualification,
) -> Result<PcmTimingMap, PcmMapError> {
    PcmTimingMap::build(take_map, spans, sample_rate, per_gop_bound, qualification)
}

pub fn word_selection_to_exclusion(
    first: TakeRange,
    last: TakeRange,
    duration: DurationMs,
) -> Result<TakeRange, TimeAxisError> {
    let first = TakeRange::new(first.start, first.end, duration)?;
    let last = TakeRange::new(last.start, last.end, duration)?;
    if first.start > last.start || first.end > last.end {
        return Err(TimeAxisError::WordSelectionOutOfOrder { first, last });
    }
    TakeRange::new(first.start, last.end, duration)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn revision(first: u64, last: u64, count: u64, duration: u64) -> TakeMediaRevision {
        TakeMediaRevision {
            project_id: "project-a".to_string(),
            take_id: "take-a".to_string(),
            media_generation: 7,
            first_seq: Seq(first),
            last_seq: Seq(last),
            gop_count: count,
            duration_ms: DurationMs(duration),
        }
    }

    fn timing(seq: u64, start: u64, duration: u64) -> ResolvedGopTiming {
        ResolvedGopTiming {
            seq: Seq(seq),
            stream_start: StreamPts(start),
            duration: DurationMs(duration),
            raw_coverage: Some(RawCoverage {
                first: StreamPts(start),
                last: StreamPts(start + duration),
            }),
        }
    }

    fn p1_map() -> TakeTimeMap {
        build_take_time_map(
            revision(40, 43, 4, 4000),
            vec![
                timing(40, 10_000, 900),
                timing(41, 11_000, 1100),
                timing(42, 17_000, 800),
                timing(43, 18_000, 1200),
            ],
        )
        .unwrap()
    }

    fn range(start: u64, end: u64, duration: u64) -> TakeRange {
        TakeRange::new(TakeMs(start), TakeMs(end), DurationMs(duration)).unwrap()
    }

    fn seq_range(first: u64, last: u64) -> InclusiveSeqRange {
        InclusiveSeqRange::new(Seq(first), Seq(last)).unwrap()
    }

    fn mapped(at: u64, source: StreamPtsSource) -> StreamPtsLocation {
        StreamPtsLocation::Mapped(MappedTakeInstant {
            at: TakeMs(at),
            source,
        })
    }

    #[test]
    fn p1_pause_continued_map_and_projection() {
        let map = p1_map();
        assert_eq!(map.total(), DurationMs(4000));
        assert_eq!(map.raw_mapping_status(), RawMappingStatus::Valid);

        let cases = [
            (
                "within first GOP",
                10_500,
                mapped(
                    500,
                    StreamPtsSource::WithinGop {
                        seq: Seq(40),
                        offset: DurationMs(500),
                    },
                ),
            ),
            (
                "ordinary gap",
                10_950,
                mapped(
                    900,
                    StreamPtsSource::CollapsedGap {
                        before: Seq(40),
                        after: Seq(41),
                    },
                ),
            ),
            (
                "pause gap",
                14_000,
                mapped(
                    2000,
                    StreamPtsSource::CollapsedGap {
                        before: Seq(41),
                        after: Seq(42),
                    },
                ),
            ),
            (
                "within resumed GOP",
                17_450,
                mapped(
                    2450,
                    StreamPtsSource::WithinGop {
                        seq: Seq(42),
                        offset: DurationMs(450),
                    },
                ),
            ),
            (
                "take end",
                19_200,
                mapped(4000, StreamPtsSource::TakeEnd { last: Seq(43) }),
            ),
        ];

        for (name, pts, expected) in cases {
            assert_eq!(
                stream_pts_to_take_ms(&map, StreamPts(pts)).unwrap(),
                expected,
                "{name}"
            );
        }

        assert_eq!(
            project_take_range_to_gops(&map, range(850, 2450, 4000)).unwrap(),
            seq_range(40, 42)
        );
    }

    #[test]
    fn backward_resume_keeps_logical_map_but_refuses_raw_conversion() {
        let map = build_take_time_map(
            revision(40, 43, 4, 4000),
            vec![
                timing(40, 10_000, 1000),
                timing(41, 11_000, 1000),
                timing(42, 500, 1000),
                timing(43, 1500, 1000),
            ],
        )
        .unwrap();

        assert_eq!(map.total(), DurationMs(4000));
        assert_eq!(map.raw_mapping_status(), RawMappingStatus::NonMonotonic);
        assert_eq!(
            stream_pts_to_take_ms(&map, StreamPts(750)),
            Err(TimeMapError::RawMappingUnavailable(
                RawMappingStatus::NonMonotonic
            ))
        );
        assert_eq!(
            derive_press_trim(map.revision(), Some(StreamPts(750)), None, &map),
            Err(PressTrimError::TimeMap(
                TimeMapError::RawMappingUnavailable(RawMappingStatus::NonMonotonic)
            ))
        );
    }

    #[test]
    fn e1_half_open_boundaries_project_exactly() {
        let map = p1_map();
        let cases = [
            ("whole take", range(0, 4000, 4000), seq_range(40, 43)),
            (
                "end at first boundary",
                range(0, 900, 4000),
                seq_range(40, 40),
            ),
            (
                "start at first boundary",
                range(900, 2000, 4000),
                seq_range(41, 41),
            ),
        ];

        for (name, input, expected) in cases {
            assert_eq!(
                project_take_range_to_gops(&map, input).unwrap(),
                expected,
                "{name}"
            );
        }

        let whole = range(0, 4000, 4000);
        assert!(!whole.contains_point(TakeMs(4000)));
    }

    #[test]
    fn z1_empty_take_rejects_ranges_words_and_projection() {
        let map = build_take_time_map(revision(0, 0, 0, 0), Vec::new()).unwrap();
        assert!(map.is_empty());
        assert_eq!(map.total(), DurationMs(0));
        assert_eq!(
            TakeRange::new(TakeMs(0), TakeMs(0), DurationMs(0)),
            Err(TimeAxisError::EmptyTake)
        );

        let nonzero = range(0, 1, 1);
        assert_eq!(
            project_take_range_to_gops(&map, nonzero),
            Err(TimeMapError::EmptyTakeProjection)
        );
        assert_eq!(
            word_selection_to_exclusion(nonzero, nonzero, DurationMs(0)),
            Err(TimeAxisError::EmptyTake)
        );
    }

    #[test]
    fn press_trim_role_matrix_fails_closed() {
        let map = p1_map();
        let ok_cases = [
            (
                "start before",
                Some(StreamPts(9000)),
                Some(StreamPts(10_500)),
                range(0, 500, 4000),
            ),
            (
                "end after",
                Some(StreamPts(10_500)),
                Some(StreamPts(20_000)),
                range(500, 4000, 4000),
            ),
            ("both missing", None, None, range(0, 4000, 4000)),
            (
                "gap collapse",
                Some(StreamPts(10_950)),
                Some(StreamPts(17_450)),
                range(900, 2450, 4000),
            ),
        ];
        for (name, start, end, expected) in ok_cases {
            assert_eq!(
                derive_press_trim(map.revision(), start, end, &map).unwrap(),
                expected,
                "{name}"
            );
        }

        let error_cases = [
            (
                "start after",
                Some(StreamPts(20_000)),
                None,
                PressTrimError::StartAfterTake,
            ),
            (
                "end before",
                None,
                Some(StreamPts(9000)),
                PressTrimError::EndBeforeTake,
            ),
            (
                "reversed",
                Some(StreamPts(17_450)),
                Some(StreamPts(10_500)),
                PressTrimError::Reversed {
                    start: TakeMs(2450),
                    end: TakeMs(500),
                },
            ),
            (
                "degenerate",
                Some(StreamPts(14_000)),
                Some(StreamPts(14_000)),
                PressTrimError::Degenerate { at: TakeMs(2000) },
            ),
        ];
        for (name, start, end, expected) in error_cases {
            assert_eq!(
                derive_press_trim(map.revision(), start, end, &map),
                Err(expected),
                "{name}"
            );
        }
    }

    #[test]
    fn press_trim_rejects_a_map_from_another_revision() {
        let map = p1_map();
        let mut foreign = map.revision().clone();
        foreign.take_id = "take-b".to_string();
        assert_eq!(
            derive_press_trim(&foreign, Some(StreamPts(10_500)), None, &map),
            Err(PressTrimError::RevisionMismatch)
        );

        let mut regenerated = map.revision().clone();
        regenerated.media_generation += 1;
        assert_eq!(
            derive_press_trim(&regenerated, None, None, &map),
            Err(PressTrimError::RevisionMismatch)
        );
    }

    #[test]
    fn coalesces_overlapping_adjacent_and_disjoint_ranges() {
        let input = vec![
            seq_range(20, 22),
            seq_range(10, 12),
            seq_range(12, 14),
            seq_range(15, 16),
            seq_range(30, 30),
        ];
        assert_eq!(
            coalesce_seq_ranges(input),
            vec![seq_range(10, 16), seq_range(20, 22), seq_range(30, 30)]
        );
    }

    #[test]
    fn pcm_exact_spans_map_across_seams() {
        let take_map = p1_map();
        let exact_spans = vec![
            GopPcmSpan {
                seq: Seq(40),
                pcm_start_sample: 0,
                pcm_sample_count: 900,
            },
            GopPcmSpan {
                seq: Seq(41),
                pcm_start_sample: 900,
                pcm_sample_count: 1100,
            },
            GopPcmSpan {
                seq: Seq(42),
                pcm_start_sample: 2000,
                pcm_sample_count: 800,
            },
            GopPcmSpan {
                seq: Seq(43),
                pcm_start_sample: 2800,
                pcm_sample_count: 1200,
            },
        ];
        let pcm = build_pcm_timing_map(
            &take_map,
            exact_spans,
            1000,
            DurationMs(0),
            TimingQualification::unknown(),
        )
        .unwrap();
        let cases = [
            ("origin", 0, 0),
            ("before first seam", 899, 899),
            ("first seam", 900, 900),
            ("second seam", 2000, 2000),
            ("inside third GOP", 2450, 2450),
            ("take end", 4000, 4000),
        ];
        for (name, pcm_ms, take_ms) in cases {
            assert_eq!(
                pcm.pcm_to_take_ms(PcmMs(pcm_ms)).unwrap(),
                TakeMs(take_ms),
                "{name}"
            );
        }
        assert!(pcm.matches(&take_map));
        assert_eq!(
            pcm.pcm_to_take_ms(PcmMs(4001)),
            Err(PcmMapError::PcmOutOfBounds { at: PcmMs(4001) })
        );
    }

    #[test]
    fn pcm_single_rational_step_is_exact_at_real_and_extreme_rates() {
        // One 1000 ms logical GOP per case; the old double-floor lost a
        // millisecond at 44.1 kHz and everything below 1000 Hz.
        let cases: [(u32, u64, u64, u64); 6] = [
            (44_100, 44_100, 999, 999),
            (44_100, 44_100, 1, 1),
            (48_000, 48_000, 999, 999),
            (1, 1, 999, 999),
            (16_000, 16_000, 500, 500),
            (16_000, 16_000, 1000, 1000),
        ];
        for (rate, samples, pcm_ms, expected) in cases {
            let map =
                build_take_time_map(revision(1, 1, 1, 1000), vec![timing(1, 0, 1000)]).unwrap();
            let pcm = build_pcm_timing_map(
                &map,
                vec![GopPcmSpan {
                    seq: Seq(1),
                    pcm_start_sample: 0,
                    pcm_sample_count: samples,
                }],
                rate,
                DurationMs(0),
                TimingQualification::unknown(),
            )
            .unwrap();
            assert_eq!(
                pcm.pcm_to_take_ms(PcmMs(pcm_ms)).unwrap(),
                TakeMs(expected),
                "rate {rate}"
            );
        }
    }

    #[test]
    fn pcm_residual_gate_is_exact_and_mandatory_at_construction() {
        // 50,447 samples at 48 kHz is about 1050.979 ms against a 1000 ms
        // stored span: residual about 50.979 ms. A 50 ms bound must fail;
        // the old floored comparison wrongly accepted it.
        let map = build_take_time_map(revision(1, 1, 1, 1000), vec![timing(1, 0, 1000)]).unwrap();
        let spans = vec![GopPcmSpan {
            seq: Seq(1),
            pcm_start_sample: 0,
            pcm_sample_count: 50_447,
        }];
        assert!(matches!(
            build_pcm_timing_map(
                &map,
                spans.clone(),
                48_000,
                DurationMs(50),
                TimingQualification::unknown()
            ),
            Err(PcmMapError::ResidualExceeded { seq: Seq(1), .. })
        ));
        assert!(build_pcm_timing_map(
            &map,
            spans,
            48_000,
            DurationMs(51),
            TimingQualification::unknown()
        )
        .is_ok());
    }

    #[test]
    fn pcm_map_binds_to_the_exact_timing_table_not_just_the_revision() {
        // Same cheap revision, different prefix tables.
        let map_a = build_take_time_map(
            revision(1, 2, 2, 2000),
            vec![timing(1, 0, 1000), timing(2, 2000, 1000)],
        )
        .unwrap();
        let map_b = build_take_time_map(
            revision(1, 2, 2, 2000),
            vec![timing(1, 0, 500), timing(2, 2000, 1500)],
        )
        .unwrap();
        assert_eq!(map_a.revision(), map_b.revision());
        assert_ne!(timing_table_digest(&map_a), timing_table_digest(&map_b));

        let pcm = build_pcm_timing_map(
            &map_a,
            vec![
                GopPcmSpan {
                    seq: Seq(1),
                    pcm_start_sample: 0,
                    pcm_sample_count: 1000,
                },
                GopPcmSpan {
                    seq: Seq(2),
                    pcm_start_sample: 1000,
                    pcm_sample_count: 1000,
                },
            ],
            1000,
            DurationMs(0),
            TimingQualification::unknown(),
        )
        .unwrap();
        assert!(pcm.matches(&map_a));
        assert!(!pcm.matches(&map_b));
    }

    #[test]
    fn overflow_missing_duplicate_and_reordered_rows_fail_closed() {
        let overflow = build_take_time_map(
            revision(1, 2, 2, u64::MAX),
            vec![
                ResolvedGopTiming {
                    seq: Seq(1),
                    stream_start: StreamPts(10),
                    duration: DurationMs(u64::MAX),
                    raw_coverage: None,
                },
                ResolvedGopTiming {
                    seq: Seq(2),
                    stream_start: StreamPts(20),
                    duration: DurationMs(1),
                    raw_coverage: None,
                },
            ],
        );
        assert_eq!(overflow, Err(TimeMapError::PrefixOverflow { seq: Seq(2) }));

        let cases = [
            (
                "missing",
                vec![
                    timing(40, 10_000, 1000),
                    timing(42, 12_000, 1000),
                    timing(43, 13_000, 1000),
                ],
                TimeMapError::MissingSequence { expected: Seq(41) },
            ),
            (
                "duplicate",
                vec![
                    timing(40, 10_000, 1000),
                    timing(41, 11_000, 1000),
                    timing(41, 12_000, 1000),
                    timing(43, 13_000, 1000),
                ],
                TimeMapError::DuplicateSequence { seq: Seq(41) },
            ),
            (
                "reordered",
                vec![
                    timing(40, 10_000, 1000),
                    timing(42, 12_000, 1000),
                    timing(41, 11_000, 1000),
                    timing(43, 13_000, 1000),
                ],
                TimeMapError::ReorderedSequence {
                    previous: Seq(42),
                    current: Seq(41),
                },
            ),
        ];

        for (name, rows, expected) in cases {
            assert_eq!(
                build_take_time_map(revision(40, 43, 4, 4000), rows),
                Err(expected),
                "{name}"
            );
        }
    }

    #[test]
    fn raw_status_distinguishes_overlap_and_insufficient_evidence() {
        let insufficient = build_take_time_map(
            revision(1, 1, 1, 1000),
            vec![ResolvedGopTiming {
                seq: Seq(1),
                stream_start: StreamPts(1000),
                duration: DurationMs(1000),
                raw_coverage: None,
            }],
        )
        .unwrap();
        assert_eq!(
            insufficient.raw_mapping_status(),
            RawMappingStatus::InsufficientEvidence
        );
        assert_eq!(
            stream_pts_to_take_ms(&insufficient, StreamPts(1500)),
            Err(TimeMapError::RawMappingUnavailable(
                RawMappingStatus::InsufficientEvidence
            ))
        );

        let overlap = build_take_time_map(
            revision(1, 2, 2, 2000),
            vec![timing(1, 1000, 1000), timing(2, 1500, 1000)],
        )
        .unwrap();
        assert_eq!(overlap.raw_mapping_status(), RawMappingStatus::Overlapping);
    }

    #[test]
    fn measured_overlap_outranks_insufficient_evidence() {
        // GOP 2's coverage is inconsistent with its stored duration, but its
        // measured start still proves an overlap with GOP 1's trusted end.
        let map = build_take_time_map(
            revision(1, 2, 2, 2000),
            vec![
                timing(1, 1000, 1000),
                ResolvedGopTiming {
                    seq: Seq(2),
                    stream_start: StreamPts(1500),
                    duration: DurationMs(1000),
                    raw_coverage: Some(RawCoverage {
                        first: StreamPts(1500),
                        last: StreamPts(2600),
                    }),
                },
            ],
        )
        .unwrap();
        assert_eq!(map.raw_mapping_status(), RawMappingStatus::Overlapping);

        // A fallback-inferred boundary must not manufacture an overlap claim.
        let inferred = build_take_time_map(
            revision(1, 2, 2, 2000),
            vec![
                ResolvedGopTiming {
                    seq: Seq(1),
                    stream_start: StreamPts(1000),
                    duration: DurationMs(1000),
                    raw_coverage: None,
                },
                ResolvedGopTiming {
                    seq: Seq(2),
                    stream_start: StreamPts(1500),
                    duration: DurationMs(1000),
                    raw_coverage: None,
                },
            ],
        )
        .unwrap();
        assert_eq!(
            inferred.raw_mapping_status(),
            RawMappingStatus::InsufficientEvidence
        );
    }

    #[test]
    fn take_range_helpers_and_word_selection_are_half_open() {
        let first = range(100, 200, 1000);
        let last = range(250, 400, 1000);
        assert!(first.contains_point(TakeMs(100)));
        assert!(!first.contains_point(TakeMs(200)));
        assert!(!first.intersects(last));
        assert_eq!(first.length(), DurationMs(100));
        assert_eq!(
            word_selection_to_exclusion(first, last, DurationMs(1000)).unwrap(),
            range(100, 400, 1000)
        );
        assert!(matches!(
            word_selection_to_exclusion(last, first, DurationMs(1000)),
            Err(TimeAxisError::WordSelectionOutOfOrder { .. })
        ));
    }

    #[test]
    fn wire_deserialization_rejects_forged_invalid_ranges() {
        assert!(serde_json::from_str::<TakeRange>(r#"{"start":9,"end":3}"#).is_err());
        assert!(serde_json::from_str::<TakeRange>(r#"{"start":5,"end":5}"#).is_err());
        assert!(serde_json::from_str::<InclusiveSeqRange>(r#"{"first":5,"last":3}"#).is_err());

        let valid: TakeRange = serde_json::from_str(r#"{"start":3,"end":9}"#).unwrap();
        assert_eq!(valid, range(3, 9, 10));
        let valid_seq: InclusiveSeqRange = serde_json::from_str(r#"{"first":3,"last":5}"#).unwrap();
        assert_eq!(valid_seq, seq_range(3, 5));
    }

    #[test]
    fn serde_round_trips_exact_camel_case_shapes() {
        let range = range(850, 2450, 4000);
        let range_json = serde_json::to_string(&range).unwrap();
        assert_eq!(range_json, r#"{"start":850,"end":2450}"#);
        assert_eq!(
            serde_json::from_str::<TakeRange>(&range_json).unwrap(),
            range
        );

        let revision = revision(40, 43, 4, 4000);
        let revision_json = serde_json::to_string(&revision).unwrap();
        assert_eq!(
            revision_json,
            r#"{"projectId":"project-a","takeId":"take-a","mediaGeneration":7,"firstSeq":40,"lastSeq":43,"gopCount":4,"durationMs":4000}"#
        );
        assert_eq!(
            serde_json::from_str::<TakeMediaRevision>(&revision_json).unwrap(),
            revision
        );
    }

    #[test]
    fn current_approximate_profile_is_canonical_and_legacy_unknown_remains_valid() {
        let qualification = TimingQualification::current_approximate_navigation(16_000).unwrap();
        qualification.check_shape(16_000).unwrap();
        let basis = qualification.basis.as_ref().unwrap();
        assert_eq!(
            basis.assumed_priming_source_samples,
            APPROXIMATE_NAVIGATION_ASSUMED_PRIMING_SOURCE_SAMPLES
        );
        assert_eq!(basis.assumed_priming_normalized_samples, 341);
        assert_eq!(
            basis.measured_configuration_source_rate_hz,
            APPROXIMATE_NAVIGATION_SOURCE_RATE_HZ
        );
        assert_eq!(
            basis.measured_configuration_encoder,
            APPROXIMATE_NAVIGATION_MEASURED_CONFIGURATION_ENCODER
        );
        assert_eq!(basis.cited_delay_examples.len(), 2);
        TimingQualification::unknown().check_shape(16_000).unwrap();
    }

    #[test]
    fn approximate_profile_rejects_each_zero_count_independently() {
        let canonical = TimingQualification::current_approximate_navigation(16_000).unwrap();

        let mut zero_normalized = canonical.clone();
        zero_normalized
            .basis
            .as_mut()
            .unwrap()
            .assumed_priming_normalized_samples = 0;
        assert_eq!(
            zero_normalized.check_shape(16_000),
            Err(TimingQualificationError::InvalidCount {
                field: "assumedPrimingNormalizedSamples"
            })
        );

        let mut zero_delay = canonical.clone();
        zero_delay.basis.as_mut().unwrap().cited_delay_examples[0].delay_source_samples = 0;
        assert_eq!(
            zero_delay.check_shape(16_000),
            Err(TimingQualificationError::InvalidCount {
                field: "citedDelayExamples[].delaySourceSamples"
            })
        );

        let mut zero_shift = canonical;
        zero_shift.basis.as_mut().unwrap().cited_delay_examples[0].shift_normalized_samples = 0;
        assert_eq!(
            zero_shift.check_shape(16_000),
            Err(TimingQualificationError::InvalidCount {
                field: "citedDelayExamples[].shiftNormalizedSamples"
            })
        );
    }

    #[test]
    fn approximate_profile_rejects_wrong_literal_profile_and_example_count() {
        let canonical = TimingQualification::current_approximate_navigation(16_000).unwrap();

        let mut wrong_literal = canonical.clone();
        let basis = wrong_literal.basis.as_mut().unwrap();
        basis.assumed_priming_source_samples = 512;
        basis.assumed_priming_normalized_samples = normalized_of(512, 48_000, 16_000).unwrap();
        for example in &mut basis.cited_delay_examples {
            example.shift_normalized_samples =
                normalized_of(example.delay_source_samples.abs_diff(512), 48_000, 16_000).unwrap();
        }
        assert_eq!(
            wrong_literal.check_shape(16_000),
            Err(TimingQualificationError::UnsupportedApproximateProfile {
                field: "assumedPrimingSourceSamples"
            })
        );

        let mut wrong_rate = canonical.clone();
        let basis = wrong_rate.basis.as_mut().unwrap();
        basis.measured_configuration_source_rate_hz = 44_100;
        basis.assumed_priming_normalized_samples = normalized_of(1024, 44_100, 16_000).unwrap();
        for example in &mut basis.cited_delay_examples {
            example.shift_normalized_samples =
                normalized_of(example.delay_source_samples.abs_diff(1024), 44_100, 16_000).unwrap();
        }
        assert_eq!(
            wrong_rate.check_shape(16_000),
            Err(TimingQualificationError::UnsupportedApproximateProfile {
                field: "measuredConfigurationSourceRateHz"
            })
        );

        let mut wrong_profile = canonical.clone();
        wrong_profile
            .basis
            .as_mut()
            .unwrap()
            .measured_configuration_encoder = "not-the-fixture-profile".into();
        assert_eq!(
            wrong_profile.check_shape(16_000),
            Err(TimingQualificationError::UnsupportedApproximateProfile {
                field: "measuredConfigurationEncoder"
            })
        );

        let mut wrong_count = canonical;
        wrong_count
            .basis
            .as_mut()
            .unwrap()
            .cited_delay_examples
            .pop();
        assert_eq!(
            wrong_count.check_shape(16_000),
            Err(TimingQualificationError::UnsupportedApproximateProfile {
                field: "citedDelayExamples.length"
            })
        );
    }

    #[test]
    fn approximate_profile_rejects_checked_conversion_overflow() {
        let mut qualification =
            TimingQualification::current_approximate_navigation(16_000).unwrap();
        let basis = qualification.basis.as_mut().unwrap();
        basis.assumed_priming_source_samples = u64::MAX;
        basis.assumed_priming_normalized_samples = 1;
        basis.measured_configuration_source_rate_hz = 1;
        assert_eq!(
            qualification.check_shape(u32::MAX),
            Err(TimingQualificationError::Overflow)
        );
    }
}
