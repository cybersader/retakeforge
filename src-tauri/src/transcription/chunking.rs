//! Deterministic Parakeet chunk planning, token-to-word grouping, and fail-closed seam selection.
//!
//! This module is native-free so grid alignment, coherent hypothesis selection, and ambiguity
//! refusal remain covered in ordinary CI.

use super::protocol::{
    CHUNK_CONTEXT_SAMPLES, CHUNK_OWNED_SAMPLES, CHUNK_POLICY_ID, CHUNK_POLICY_VERSION, HOP_SAMPLES,
    MAX_CHUNK_SAMPLES, MAX_RESULT_WORDS, MAX_SEAM_ANCHOR_TOKENS, MAX_WORD_TEXT_BYTES,
    TOKEN_GRID_QUANTUM_SAMPLES,
};
use thiserror::Error;

/// Retained only for the bounded qualification trace. Policy v2 does not use this token guard for
/// acceptance; its acceptance unit is a grouped whole word.
#[cfg(any(test, feature = "native-transcription-diagnostics"))]
const DIAGNOSTIC_GUARD_SAMPLES: u64 = 16_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkPlan {
    pub index: usize,
    pub window_start: u64,
    pub window_end: u64,
    pub core_start: u64,
    pub core_end: u64,
}

impl ChunkPlan {
    pub fn window_len(self) -> u64 {
        self.window_end - self.window_start
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NativeToken {
    pub id: i32,
    pub piece: String,
    pub is_word_start: bool,
    /// Relative to the chunk window, in exact 10 ms / 160-sample units.
    pub t0: i64,
    pub t1: i64,
    pub probability: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AbsoluteToken {
    pub id: i32,
    pub start_sample: u64,
    pub end_sample: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidateWord {
    pub start_sample: u64,
    pub end_sample: u64,
    pub text: String,
    pub confidence: f32,
    pub tokens: Vec<AbsoluteToken>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChunkCandidate {
    pub plan: ChunkPlan,
    pub words: Vec<CandidateWord>,
    pub tokens: Vec<AbsoluteToken>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalHypothesis {
    Left,
    Right,
    NoWords,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeamAnchorProvenance {
    pub left_word_index: usize,
    pub right_word_index: usize,
    pub token_ids: Vec<i32>,
    pub token_ids_clipped: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeamSelection {
    pub policy_id: &'static str,
    pub policy_version: u32,
    pub left_chunk_index: usize,
    pub right_chunk_index: usize,
    pub left_window_start: u64,
    pub left_window_end: u64,
    pub right_window_start: u64,
    pub right_window_end: u64,
    pub nominal_boundary: u64,
    pub compatible_start: u64,
    pub compatible_end: u64,
    pub selected_cut: u64,
    pub left_retained_words: usize,
    pub right_suffix_word_index: usize,
    pub selected_local_hypothesis: LocalHypothesis,
    pub anchor: Option<SeamAnchorProvenance>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReconciledChunks {
    pub words: Vec<CandidateWord>,
    pub seams: Vec<SeamSelection>,
}

#[cfg(any(test, feature = "native-transcription-diagnostics"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeamFailureDiagnostic {
    pub side: &'static str,
    pub token_index: usize,
    pub candidate_indices: Vec<usize>,
    pub reciprocal_candidate_counts: Vec<usize>,
    pub reason: &'static str,
}

#[cfg(any(test, feature = "native-transcription-diagnostics"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeamMatchDiagnostic {
    pub boundary: u64,
    pub guard_start: u64,
    pub guard_end: u64,
    pub required_left: Vec<usize>,
    pub required_right: Vec<usize>,
    pub left_matches: Vec<Vec<usize>>,
    pub right_matches: Vec<Vec<usize>>,
    pub first_failure: Option<SeamFailureDiagnostic>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ChunkingError {
    #[error("PCM sample count is zero or exceeds the bounded job limit")]
    InvalidSampleCount,
    #[error("chunk arithmetic overflowed")]
    ArithmeticOverflow,
    #[error("chunk {chunk} exceeds the pinned model context")]
    ChunkTooLarge { chunk: usize },
    #[error("chunk {chunk} is not aligned to the selected token grid")]
    ChunkGridMisaligned { chunk: usize },
    #[error("native token {token} in chunk {chunk} has invalid evidence: {reason}")]
    InvalidToken {
        chunk: usize,
        token: usize,
        reason: &'static str,
    },
    #[error("chunk {chunk} grouped words are invalid: {reason}")]
    InvalidChunkWords { chunk: usize, reason: &'static str },
    #[error("word text exceeds the bounded per-word budget")]
    WordTextTooLarge,
    #[error("word count exceeds the bounded result budget")]
    TooManyWords,
    #[error("adjacent chunk seam {left}->{right} is ambiguous: {reason}")]
    AmbiguousSeam {
        left: usize,
        right: usize,
        reason: &'static str,
    },
    #[error("owned words are not globally ordered and non-overlapping")]
    InvalidOwnedOutput,
}

pub fn plan_chunks(total_samples: u64) -> Result<Vec<ChunkPlan>, ChunkingError> {
    if total_samples == 0 {
        return Err(ChunkingError::InvalidSampleCount);
    }
    let mut plans = Vec::new();
    let mut core_start = 0_u64;
    while core_start < total_samples {
        let core_end = core_start
            .checked_add(CHUNK_OWNED_SAMPLES)
            .ok_or(ChunkingError::ArithmeticOverflow)?
            .min(total_samples);
        let window_start = core_start.saturating_sub(CHUNK_CONTEXT_SAMPLES);
        let window_end = core_end
            .checked_add(CHUNK_CONTEXT_SAMPLES)
            .ok_or(ChunkingError::ArithmeticOverflow)?
            .min(total_samples);
        let plan = ChunkPlan {
            index: plans.len(),
            window_start,
            window_end,
            core_start,
            core_end,
        };
        if plan.window_len() > MAX_CHUNK_SAMPLES {
            return Err(ChunkingError::ChunkTooLarge { chunk: plan.index });
        }
        let nonterminal_core_end = plan.core_end < total_samples;
        let nonterminal_window_end = plan.window_end < total_samples;
        if plan.window_start % TOKEN_GRID_QUANTUM_SAMPLES != 0
            || plan.core_start % TOKEN_GRID_QUANTUM_SAMPLES != 0
            || (nonterminal_core_end && plan.core_end % TOKEN_GRID_QUANTUM_SAMPLES != 0)
            || (nonterminal_window_end && plan.window_end % TOKEN_GRID_QUANTUM_SAMPLES != 0)
        {
            return Err(ChunkingError::ChunkGridMisaligned { chunk: plan.index });
        }
        plans.push(plan);
        core_start = core_end;
    }
    Ok(plans)
}

pub fn group_chunk_tokens(
    plan: ChunkPlan,
    native: Vec<NativeToken>,
) -> Result<ChunkCandidate, ChunkingError> {
    let mut absolute = Vec::with_capacity(native.len());
    for (index, token) in native.iter().enumerate() {
        if token.t0 < 0 || token.t1 < token.t0 {
            return Err(ChunkingError::InvalidToken {
                chunk: plan.index,
                token: index,
                reason: "negative or inverted timestamp",
            });
        }
        if !token.probability.is_finite() || !(0.0..=1.0).contains(&token.probability) {
            return Err(ChunkingError::InvalidToken {
                chunk: plan.index,
                token: index,
                reason: "non-finite or out-of-range probability",
            });
        }
        let relative_start = u64::try_from(token.t0)
            .ok()
            .and_then(|value| value.checked_mul(HOP_SAMPLES))
            .ok_or(ChunkingError::ArithmeticOverflow)?;
        let relative_end = u64::try_from(token.t1)
            .ok()
            .and_then(|value| value.checked_mul(HOP_SAMPLES))
            .ok_or(ChunkingError::ArithmeticOverflow)?;
        // The final PCM chunk need not be grid- or hop-aligned. Native evidence beyond its exact
        // endpoint is invalid rather than truncated, snapped, or padded.
        if relative_start > plan.window_len() || relative_end > plan.window_len() {
            return Err(ChunkingError::InvalidToken {
                chunk: plan.index,
                token: index,
                reason: "timestamp exceeds exact chunk endpoint",
            });
        }
        absolute.push(AbsoluteToken {
            id: token.id,
            start_sample: plan
                .window_start
                .checked_add(relative_start)
                .ok_or(ChunkingError::ArithmeticOverflow)?,
            end_sample: plan
                .window_start
                .checked_add(relative_end)
                .ok_or(ChunkingError::ArithmeticOverflow)?,
        });
    }

    let mut words = Vec::new();
    let mut current: Option<CandidateWord> = None;
    let mut probability_sum = 0.0_f64;
    let mut probability_count = 0_u64;

    for (index, (token, evidence)) in native.iter().zip(absolute.iter()).enumerate() {
        let starts_word = token.is_word_start && current.is_some();
        if starts_word {
            finish_word(
                &mut words,
                current.take().expect("checked current"),
                probability_sum,
                probability_count,
                plan.index,
            )?;
            probability_sum = 0.0;
            probability_count = 0;
        }

        let piece = decode_sentencepiece_piece(&token.piece, current.is_none());
        if current.is_none() {
            current = Some(CandidateWord {
                start_sample: evidence.start_sample,
                end_sample: evidence.end_sample,
                text: String::new(),
                confidence: 0.0,
                tokens: Vec::new(),
            });
        }
        let word = current.as_mut().expect("created above");
        word.start_sample = word.start_sample.min(evidence.start_sample);
        word.end_sample = word.end_sample.max(evidence.end_sample);
        if word.text.len().saturating_add(piece.len()) > MAX_WORD_TEXT_BYTES {
            return Err(ChunkingError::WordTextTooLarge);
        }
        word.text.push_str(&piece);
        word.tokens.push(evidence.clone());
        probability_sum += f64::from(token.probability);
        probability_count += 1;

        if index + 1 == native.len() {
            finish_word(
                &mut words,
                current.take().expect("current token has a word"),
                probability_sum,
                probability_count,
                plan.index,
            )?;
        }
    }

    Ok(ChunkCandidate {
        plan,
        words,
        tokens: absolute,
    })
}

fn decode_sentencepiece_piece(piece: &str, first_piece: bool) -> String {
    let stripped = piece
        .strip_prefix('▁')
        .or_else(|| piece.strip_prefix('_'))
        .unwrap_or(piece);
    if first_piece {
        stripped.trim_start().to_string()
    } else {
        stripped.to_string()
    }
}

fn finish_word(
    words: &mut Vec<CandidateWord>,
    mut word: CandidateWord,
    probability_sum: f64,
    probability_count: u64,
    chunk: usize,
) -> Result<(), ChunkingError> {
    if word.text.is_empty() {
        return Ok(());
    }
    if word.start_sample >= word.end_sample {
        return Err(ChunkingError::InvalidChunkWords {
            chunk,
            reason: "grouped word has an empty or inverted interval",
        });
    }
    if words.len() >= MAX_RESULT_WORDS {
        return Err(ChunkingError::TooManyWords);
    }
    word.confidence = (probability_sum / probability_count.max(1) as f64) as f32;
    words.push(word);
    Ok(())
}

/// Select all adjacent seams first, then emit one contiguous slice per chunk. This prevents a middle
/// chunk's provenance from being emitted through both pairwise joins.
pub fn reconcile_chunks(chunks: &[ChunkCandidate]) -> Result<ReconciledChunks, ChunkingError> {
    if chunks.is_empty() {
        return Err(ChunkingError::InvalidSampleCount);
    }
    for (position, chunk) in chunks.iter().enumerate() {
        validate_chunk_candidate(chunk, position)?;
    }

    let mut seams = Vec::with_capacity(chunks.len().saturating_sub(1));
    for pair in chunks.windows(2) {
        seams.push(select_seam(&pair[0], &pair[1])?);
    }
    if seams
        .windows(2)
        .any(|pair| pair[0].selected_cut >= pair[1].selected_cut)
    {
        return Err(ChunkingError::InvalidOwnedOutput);
    }

    let mut output = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let start = if index == 0 {
            0
        } else {
            seams[index - 1].right_suffix_word_index
        };
        let end = if index == chunks.len() - 1 {
            chunk.words.len()
        } else {
            seams[index].left_retained_words
        };
        if start > end || end > chunk.words.len() {
            return Err(ChunkingError::AmbiguousSeam {
                left: index.saturating_sub(1),
                right: index,
                reason: "adjacent selections invert the middle-chunk word slice",
            });
        }
        for word in &chunk.words[start..end] {
            if output.len() >= MAX_RESULT_WORDS {
                return Err(ChunkingError::TooManyWords);
            }
            if output
                .last()
                .is_some_and(|previous: &CandidateWord| previous.end_sample > word.start_sample)
            {
                return Err(ChunkingError::InvalidOwnedOutput);
            }
            output.push(word.clone());
        }
    }

    Ok(ReconciledChunks {
        words: output,
        seams,
    })
}

fn validate_chunk_candidate(
    chunk: &ChunkCandidate,
    expected_index: usize,
) -> Result<(), ChunkingError> {
    if chunk.plan.index != expected_index
        || chunk.plan.window_start > chunk.plan.core_start
        || chunk.plan.core_start >= chunk.plan.core_end
        || chunk.plan.core_end > chunk.plan.window_end
        || chunk.plan.window_len() > MAX_CHUNK_SAMPLES
    {
        return Err(ChunkingError::InvalidChunkWords {
            chunk: chunk.plan.index,
            reason: "chunk plan is malformed or out of sequence",
        });
    }
    let mut previous_start = 0_u64;
    for (index, word) in chunk.words.iter().enumerate() {
        if word.text.is_empty()
            || word.text.len() > MAX_WORD_TEXT_BYTES
            || word.start_sample >= word.end_sample
            || word.start_sample < chunk.plan.window_start
            || word.end_sample > chunk.plan.window_end
            || word.tokens.is_empty()
            || (index > 0 && word.start_sample < previous_start)
        {
            return Err(ChunkingError::InvalidChunkWords {
                chunk: chunk.plan.index,
                reason: "word text, span, provenance, or order is invalid",
            });
        }
        if word.tokens.iter().any(|token| {
            token.start_sample < word.start_sample
                || token.end_sample > word.end_sample
                || token.start_sample > token.end_sample
        }) {
            return Err(ChunkingError::InvalidChunkWords {
                chunk: chunk.plan.index,
                reason: "token provenance leaves its grouped word",
            });
        }
        previous_start = word.start_sample;
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct StableAnchor {
    left_word_index: usize,
    right_word_index: usize,
}

#[derive(Clone, Debug)]
struct RankedCandidate {
    selection: SeamSelection,
    distance: u64,
    side_preference: u8,
}

fn select_seam(
    left: &ChunkCandidate,
    right: &ChunkCandidate,
) -> Result<SeamSelection, ChunkingError> {
    if left.plan.index.checked_add(1) != Some(right.plan.index)
        || left.plan.core_end != right.plan.core_start
    {
        return Err(ChunkingError::AmbiguousSeam {
            left: left.plan.index,
            right: right.plan.index,
            reason: "owned cores are not contiguous and sequential",
        });
    }
    let overlap_start = left.plan.window_start.max(right.plan.window_start);
    let overlap_end = left.plan.window_end.min(right.plan.window_end);
    if overlap_start >= overlap_end {
        return Err(ChunkingError::AmbiguousSeam {
            left: left.plan.index,
            right: right.plan.index,
            reason: "adjacent chunks have no shared inference interval",
        });
    }
    let boundary = left.plan.core_end;
    let left_overlap = overlap_word_indices(&left.words, overlap_start, overlap_end);
    let right_overlap = overlap_word_indices(&right.words, overlap_start, overlap_end);

    if left_overlap.is_empty() && right_overlap.is_empty() {
        let left_retained_words = left
            .words
            .iter()
            .take_while(|word| word.end_sample <= boundary)
            .count();
        let right_suffix_word_index = right
            .words
            .iter()
            .position(|word| word.start_sample >= boundary)
            .unwrap_or(right.words.len());
        return Ok(SeamSelection {
            policy_id: CHUNK_POLICY_ID,
            policy_version: CHUNK_POLICY_VERSION,
            left_chunk_index: left.plan.index,
            right_chunk_index: right.plan.index,
            left_window_start: left.plan.window_start,
            left_window_end: left.plan.window_end,
            right_window_start: right.plan.window_start,
            right_window_end: right.plan.window_end,
            nominal_boundary: boundary,
            compatible_start: boundary,
            compatible_end: boundary,
            selected_cut: boundary,
            left_retained_words,
            right_suffix_word_index,
            selected_local_hypothesis: LocalHypothesis::NoWords,
            anchor: None,
        });
    }
    if left_overlap.is_empty() || right_overlap.is_empty() {
        return Err(ChunkingError::AmbiguousSeam {
            left: left.plan.index,
            right: right.plan.index,
            reason: "only one chunk produced words in the shared interval",
        });
    }

    let mut left_matches = vec![Vec::<usize>::new(); left.words.len()];
    let mut right_matches = vec![Vec::<usize>::new(); right.words.len()];
    for &left_index in &left_overlap {
        for &right_index in &right_overlap {
            if exact_grouped_token_ids(&left.words[left_index], &right.words[right_index])
                && positive_word_overlap(&left.words[left_index], &right.words[right_index])
            {
                left_matches[left_index].push(right_index);
                right_matches[right_index].push(left_index);
            }
        }
    }

    let mut anchors = Vec::new();
    for &left_index in &left_overlap {
        let candidates = &left_matches[left_index];
        if candidates.len() == 1 && right_matches[candidates[0]].as_slice() == [left_index] {
            anchors.push(StableAnchor {
                left_word_index: left_index,
                right_word_index: candidates[0],
            });
        }
    }
    if anchors.windows(2).any(|pair| {
        pair[0].left_word_index >= pair[1].left_word_index
            || pair[0].right_word_index >= pair[1].right_word_index
    }) {
        return Err(ChunkingError::AmbiguousSeam {
            left: left.plan.index,
            right: right.plan.index,
            reason: "stable whole-word anchors do not preserve order",
        });
    }
    if anchors.is_empty() {
        return Err(ChunkingError::AmbiguousSeam {
            left: left.plan.index,
            right: right.plan.index,
            reason: "no reciprocal-unique whole-word anchor exists in the shared interval",
        });
    }

    let mut candidates = Vec::with_capacity(anchors.len() * 2);
    for anchor in &anchors {
        if let Some(candidate) = candidate_for_split(
            left,
            right,
            overlap_start,
            overlap_end,
            boundary,
            anchor.left_word_index,
            anchor.right_word_index,
            anchor,
            &anchors,
            false,
        )? {
            candidates.push(candidate);
        }
        if let Some(candidate) = candidate_for_split(
            left,
            right,
            overlap_start,
            overlap_end,
            boundary,
            anchor.left_word_index + 1,
            anchor.right_word_index + 1,
            anchor,
            &anchors,
            true,
        )? {
            candidates.push(candidate);
        }
    }
    candidates.sort_by_key(|candidate| {
        (
            candidate.distance,
            candidate.side_preference,
            candidate.selection.selected_cut,
            candidate.selection.left_retained_words,
            candidate.selection.right_suffix_word_index,
        )
    });
    candidates
        .into_iter()
        .next()
        .map(|candidate| candidate.selection)
        .ok_or(ChunkingError::AmbiguousSeam {
            left: left.plan.index,
            right: right.plan.index,
            reason: "no whole-word transition has a hypothesis-compatible cut",
        })
}

#[allow(clippy::too_many_arguments)]
fn candidate_for_split(
    left: &ChunkCandidate,
    right: &ChunkCandidate,
    overlap_start: u64,
    overlap_end: u64,
    boundary: u64,
    left_retained_words: usize,
    right_suffix_word_index: usize,
    anchor: &StableAnchor,
    all_anchors: &[StableAnchor],
    after_anchor: bool,
) -> Result<Option<RankedCandidate>, ChunkingError> {
    if left_retained_words > left.words.len() || right_suffix_word_index > right.words.len() {
        return Ok(None);
    }
    if all_anchors.iter().any(|value| {
        let left_emitted = value.left_word_index < left_retained_words;
        let right_emitted = value.right_word_index >= right_suffix_word_index;
        left_emitted == right_emitted
    }) {
        return Ok(None);
    }

    let retained_left_end = left_retained_words
        .checked_sub(1)
        .map_or(overlap_start, |index| left.words[index].end_sample);
    let omitted_right_end = right_suffix_word_index
        .checked_sub(1)
        .map_or(overlap_start, |index| right.words[index].end_sample);
    let omitted_left_start = left
        .words
        .get(left_retained_words)
        .map_or(overlap_end, |word| word.start_sample);
    let retained_right_start = right
        .words
        .get(right_suffix_word_index)
        .map_or(overlap_end, |word| word.start_sample);
    let compatible_start = overlap_start.max(retained_left_end).max(omitted_right_end);
    let compatible_end = overlap_end
        .min(omitted_left_start)
        .min(retained_right_start);
    if compatible_start > compatible_end {
        return Ok(None);
    }
    let selected_cut = boundary.clamp(compatible_start, compatible_end);
    if left
        .words
        .iter()
        .chain(right.words.iter())
        .any(|word| word.start_sample < selected_cut && word.end_sample > selected_cut)
    {
        return Ok(None);
    }

    let selected_local_hypothesis = if selected_cut < boundary {
        LocalHypothesis::Right
    } else if selected_cut > boundary {
        LocalHypothesis::Left
    } else if after_anchor {
        LocalHypothesis::Right
    } else {
        LocalHypothesis::Left
    };
    let ids = left.words[anchor.left_word_index]
        .tokens
        .iter()
        .map(|token| token.id)
        .collect::<Vec<_>>();
    let token_ids_clipped = ids.len() > MAX_SEAM_ANCHOR_TOKENS;
    let token_ids = ids.into_iter().take(MAX_SEAM_ANCHOR_TOKENS).collect();
    let side_preference = match selected_local_hypothesis {
        LocalHypothesis::Left => 0,
        LocalHypothesis::Right => 1,
        LocalHypothesis::NoWords => 2,
    };
    Ok(Some(RankedCandidate {
        distance: selected_cut.abs_diff(boundary),
        side_preference,
        selection: SeamSelection {
            policy_id: CHUNK_POLICY_ID,
            policy_version: CHUNK_POLICY_VERSION,
            left_chunk_index: left.plan.index,
            right_chunk_index: right.plan.index,
            left_window_start: left.plan.window_start,
            left_window_end: left.plan.window_end,
            right_window_start: right.plan.window_start,
            right_window_end: right.plan.window_end,
            nominal_boundary: boundary,
            compatible_start,
            compatible_end,
            selected_cut,
            left_retained_words,
            right_suffix_word_index,
            selected_local_hypothesis,
            anchor: Some(SeamAnchorProvenance {
                left_word_index: anchor.left_word_index,
                right_word_index: anchor.right_word_index,
                token_ids,
                token_ids_clipped,
            }),
        },
    }))
}

fn overlap_word_indices(words: &[CandidateWord], start: u64, end: u64) -> Vec<usize> {
    words
        .iter()
        .enumerate()
        .filter_map(|(index, word)| {
            (word.start_sample < end && word.end_sample > start).then_some(index)
        })
        .collect()
}

fn exact_grouped_token_ids(left: &CandidateWord, right: &CandidateWord) -> bool {
    left.tokens.len() == right.tokens.len()
        && left
            .tokens
            .iter()
            .zip(&right.tokens)
            .all(|(left, right)| left.id == right.id)
}

fn positive_word_overlap(left: &CandidateWord, right: &CandidateWord) -> bool {
    left.start_sample.max(right.start_sample) < left.end_sample.min(right.end_sample)
}

/// Recompute the retained token-level diagnostic graph without affecting v2 acceptance. This is
/// used only by tests and the opt-in generated-speech qualification trace.
#[cfg(any(test, feature = "native-transcription-diagnostics"))]
pub fn diagnose_seam_matches(
    left: &ChunkCandidate,
    right: &ChunkCandidate,
) -> Result<SeamMatchDiagnostic, ChunkingError> {
    if left.plan.core_end != right.plan.core_start {
        return Err(ChunkingError::AmbiguousSeam {
            left: left.plan.index,
            right: right.plan.index,
            reason: "owned cores are not contiguous",
        });
    }
    let boundary = left.plan.core_end;
    let guard_start = boundary.saturating_sub(DIAGNOSTIC_GUARD_SAMPLES);
    let guard_end = boundary
        .checked_add(DIAGNOSTIC_GUARD_SAMPLES)
        .ok_or(ChunkingError::ArithmeticOverflow)?;
    let required_left = required_token_indices(&left.tokens, guard_start, guard_end);
    let required_right = required_token_indices(&right.tokens, guard_start, guard_end);
    let mut left_matches = vec![Vec::<usize>::new(); left.tokens.len()];
    let mut right_matches = vec![Vec::<usize>::new(); right.tokens.len()];
    for (left_index, left_token) in left.tokens.iter().enumerate() {
        for (right_index, right_token) in right.tokens.iter().enumerate() {
            if left_token.id == right_token.id
                && token_intervals_touch_or_overlap(left_token, right_token)
            {
                left_matches[left_index].push(right_index);
                right_matches[right_index].push(left_index);
            }
        }
    }

    let mut first_failure = None;
    for &left_index in &required_left {
        let candidates = &left_matches[left_index];
        if candidates.len() != 1 || right_matches[candidates[0]].len() != 1 {
            first_failure = Some(SeamFailureDiagnostic {
                side: "left",
                token_index: left_index,
                candidate_indices: candidates.clone(),
                reciprocal_candidate_counts: candidates
                    .iter()
                    .map(|&index| right_matches[index].len())
                    .collect(),
                reason: "diagnostic token lacks one unique same-ID interval match",
            });
            break;
        }
    }
    if first_failure.is_none() {
        for &right_index in &required_right {
            let candidates = &right_matches[right_index];
            if candidates.len() != 1 || left_matches[candidates[0]].len() != 1 {
                first_failure = Some(SeamFailureDiagnostic {
                    side: "right",
                    token_index: right_index,
                    candidate_indices: candidates.clone(),
                    reciprocal_candidate_counts: candidates
                        .iter()
                        .map(|&index| left_matches[index].len())
                        .collect(),
                    reason: "diagnostic token lacks one unique same-ID interval match",
                });
                break;
            }
        }
    }

    Ok(SeamMatchDiagnostic {
        boundary,
        guard_start,
        guard_end,
        required_left,
        required_right,
        left_matches,
        right_matches,
        first_failure,
    })
}

#[cfg(any(test, feature = "native-transcription-diagnostics"))]
fn required_token_indices(tokens: &[AbsoluteToken], start: u64, end: u64) -> Vec<usize> {
    tokens
        .iter()
        .enumerate()
        .filter_map(|(index, token)| {
            let intersects = if token.start_sample == token.end_sample {
                token.start_sample >= start && token.start_sample < end
            } else {
                token.start_sample < end && token.end_sample > start
            };
            intersects.then_some(index)
        })
        .collect()
}

#[cfg(any(test, feature = "native-transcription-diagnostics"))]
fn token_intervals_touch_or_overlap(left: &AbsoluteToken, right: &AbsoluteToken) -> bool {
    if left.start_sample == left.end_sample && right.start_sample == right.end_sample {
        return left.start_sample == right.start_sample;
    }
    left.start_sample <= right.end_sample && right.start_sample <= left.end_sample
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(id: i32, start: i64, end: i64, word_start: bool, piece: &str) -> NativeToken {
        NativeToken {
            id,
            piece: piece.into(),
            is_word_start: word_start,
            t0: start,
            t1: end,
            probability: 0.8,
        }
    }

    fn word(text: &str, start: u64, end: u64, ids: &[i32]) -> CandidateWord {
        CandidateWord {
            start_sample: start,
            end_sample: end,
            text: text.into(),
            confidence: 0.8,
            tokens: ids
                .iter()
                .map(|id| AbsoluteToken {
                    id: *id,
                    start_sample: start,
                    end_sample: end,
                })
                .collect(),
        }
    }

    fn candidate(plan: ChunkPlan, words: Vec<CandidateWord>) -> ChunkCandidate {
        let tokens = words
            .iter()
            .flat_map(|word| word.tokens.iter().cloned())
            .collect();
        ChunkCandidate {
            plan,
            words,
            tokens,
        }
    }

    fn two_plans() -> Vec<ChunkPlan> {
        plan_chunks(CHUNK_OWNED_SAMPLES * 2).unwrap()
    }

    #[test]
    fn plans_are_grid_aligned_bounded_contiguous_and_preserve_exact_final_endpoint() {
        let total = CHUNK_OWNED_SAMPLES * 3 + 17;
        let plans = plan_chunks(total).unwrap();
        assert_eq!(plans.len(), 4);
        assert_eq!(plans.last().unwrap().window_end, total);
        assert!(plans
            .iter()
            .all(|plan| plan.window_len() <= MAX_CHUNK_SAMPLES));
        for (index, plan) in plans.iter().enumerate() {
            assert_eq!(plan.window_start % TOKEN_GRID_QUANTUM_SAMPLES, 0);
            assert_eq!(plan.core_start % TOKEN_GRID_QUANTUM_SAMPLES, 0);
            if index + 1 < plans.len() {
                assert_eq!(plan.core_end % TOKEN_GRID_QUANTUM_SAMPLES, 0);
            }
        }
        for pair in plans.windows(2) {
            assert_eq!(pair[0].core_end, pair[1].core_start);
        }
        assert_eq!(
            plans.last().unwrap().core_end % TOKEN_GRID_QUANTUM_SAMPLES,
            17
        );
    }

    #[test]
    fn exact_context_boundary_uses_the_623_quantum_interior_window() {
        let plans = plan_chunks(CHUNK_OWNED_SAMPLES * 3).unwrap();
        assert_eq!(plans[1].window_len(), MAX_CHUNK_SAMPLES);
        assert_eq!(plans[1].window_start % TOKEN_GRID_QUANTUM_SAMPLES, 0);
        assert_eq!(plans[1].window_end % TOKEN_GRID_QUANTUM_SAMPLES, 0);
        assert_eq!(MAX_CHUNK_SAMPLES / TOKEN_GRID_QUANTUM_SAMPLES, 623);
    }

    #[test]
    fn word_grouping_preserves_ids_exact_samples_and_attaches_zero_width_punctuation() {
        let plan = plan_chunks(10_000).unwrap()[0];
        let chunk = group_chunk_tokens(
            plan,
            vec![
                token(1, 1, 4, true, "▁hel"),
                token(2, 4, 7, false, "lo"),
                token(3, 7, 7, false, ","),
                token(4, 8, 10, true, "▁world"),
            ],
        )
        .unwrap();
        assert_eq!(chunk.words.len(), 2);
        assert_eq!(chunk.words[0].text, "hello,");
        assert_eq!(chunk.words[0].start_sample, 160);
        assert_eq!(chunk.words[0].end_sample, 1120);
        assert_eq!(chunk.words[0].tokens[2].start_sample, 1120);
        assert_eq!(chunk.words[0].tokens[2].end_sample, 1120);
        assert_eq!(chunk.words[1].text, "world");
    }

    #[test]
    fn final_partial_chunk_refuses_native_timestamp_past_pcm_instead_of_clamping() {
        let plan = plan_chunks(161).unwrap()[0];
        let result = group_chunk_tokens(plan, vec![token(1, 0, 2, true, "▁no")]);
        assert!(matches!(result, Err(ChunkingError::InvalidToken { .. })));
    }

    #[test]
    fn one_short_chunk_needs_no_seam_and_preserves_words() {
        let plan = plan_chunks(32_000).unwrap()[0];
        let result =
            reconcile_chunks(&[candidate(plan, vec![word("one", 1_280, 2_560, &[1])])]).unwrap();
        assert_eq!(result.words.len(), 1);
        assert!(result.seams.is_empty());
    }

    #[test]
    fn saved_dodo_dogo_divergence_selects_one_coherent_hypothesis_deterministically() {
        let plans = two_plans();
        let boundary = plans[0].core_end;
        let left = candidate(
            plans[0],
            vec![
                word("Alpha", boundary - 5_000, boundary - 4_000, &[1]),
                word("Dodo", boundary - 3_000, boundary - 1_000, &[2, 3]),
                word("beta", boundary + 1_000, boundary + 3_000, &[4]),
            ],
        );
        let right = candidate(
            plans[1],
            vec![
                word("Alpha", boundary - 4_800, boundary - 3_800, &[1]),
                word("Dogo", boundary - 2_500, boundary - 500, &[2, 9]),
                word("beta", boundary + 1_200, boundary + 3_200, &[4]),
            ],
        );
        let result = reconcile_chunks(&[left, right]).unwrap();
        assert_eq!(
            result
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Alpha", "Dodo", "beta"]
        );
        let seam = &result.seams[0];
        assert_eq!(seam.selected_cut, boundary);
        assert_eq!(seam.selected_local_hypothesis, LocalHypothesis::Left);
        assert_eq!(seam.left_retained_words, 2);
        assert_eq!(seam.right_suffix_word_index, 2);
        assert_eq!(seam.anchor.as_ref().unwrap().token_ids, vec![4]);
    }

    #[test]
    fn shifted_zero_width_punctuation_does_not_create_a_separate_join_or_duplicate() {
        let plans = two_plans();
        let boundary = plans[0].core_end;
        let mut left_beta = word("beta,", boundary - 2_560, boundary - 1_280, &[4, 99]);
        left_beta.tokens[1].start_sample = boundary - 1_280;
        left_beta.tokens[1].end_sample = boundary - 1_280;
        let mut right_beta = word("beta,", boundary - 2_560, boundary - 800, &[4, 99]);
        right_beta.tokens[1].start_sample = boundary - 800;
        right_beta.tokens[1].end_sample = boundary - 800;
        let left = candidate(
            plans[0],
            vec![
                left_beta,
                word("next", boundary + 1_280, boundary + 2_560, &[5]),
            ],
        );
        let right = candidate(
            plans[1],
            vec![
                right_beta,
                word("next", boundary + 1_280, boundary + 2_560, &[5]),
            ],
        );
        let result = reconcile_chunks(&[left, right]).unwrap();
        assert_eq!(
            result
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>(),
            vec!["beta,", "next"]
        );
    }

    #[test]
    fn repeated_go_go_words_remain_distinct_when_time_correspondence_is_unique() {
        let plans = two_plans();
        let boundary = plans[0].core_end;
        let make = |plan: ChunkPlan, shift: i64| {
            let apply = |value: u64| u64::try_from(i64::try_from(value).unwrap() + shift).unwrap();
            candidate(
                plan,
                vec![
                    word(
                        "alpha",
                        apply(boundary - 6_400),
                        apply(boundary - 5_120),
                        &[1],
                    ),
                    word("go", apply(boundary - 3_840), apply(boundary - 2_560), &[7]),
                    word("go", apply(boundary - 1_280), apply(boundary), &[7]),
                    word(
                        "beta",
                        apply(boundary + 1_280),
                        apply(boundary + 2_560),
                        &[8],
                    ),
                ],
            )
        };
        let result = reconcile_chunks(&[make(plans[0], 0), make(plans[1], 160)]).unwrap();
        assert_eq!(
            result
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "go", "go", "beta"]
        );
    }

    #[test]
    fn multiply_time_compatible_repeated_region_without_stable_brackets_is_ambiguous() {
        let plans = two_plans();
        let boundary = plans[0].core_end;
        let left = candidate(
            plans[0],
            vec![
                word("go", boundary - 3_000, boundary, &[7]),
                word("go", boundary, boundary + 3_000, &[7]),
            ],
        );
        let right = candidate(
            plans[1],
            vec![
                word("go", boundary - 2_000, boundary + 1_000, &[7]),
                word("go", boundary + 1_000, boundary + 4_000, &[7]),
            ],
        );
        assert!(matches!(
            reconcile_chunks(&[left, right]),
            Err(ChunkingError::AmbiguousSeam { .. })
        ));
    }

    #[test]
    fn straddling_divergent_word_without_whole_word_anchor_fails_closed() {
        let plans = two_plans();
        let boundary = plans[0].core_end;
        let left = candidate(
            plans[0],
            vec![word("left", boundary - 2_000, boundary + 2_000, &[1])],
        );
        let right = candidate(
            plans[1],
            vec![word("right", boundary - 2_000, boundary + 2_000, &[2])],
        );
        assert!(matches!(
            reconcile_chunks(&[left, right]),
            Err(ChunkingError::AmbiguousSeam { .. })
        ));
    }

    #[test]
    fn no_word_overlap_is_compatible_without_claiming_acoustic_silence() {
        let plans = two_plans();
        let result = reconcile_chunks(&[
            candidate(plans[0], Vec::new()),
            candidate(plans[1], Vec::new()),
        ])
        .unwrap();
        assert!(result.words.is_empty());
        assert_eq!(
            result.seams[0].selected_local_hypothesis,
            LocalHypothesis::NoWords
        );
        assert!(result.seams[0].anchor.is_none());
    }

    #[test]
    fn one_sided_overlap_words_are_not_called_silence_and_fail_closed() {
        let plans = two_plans();
        let boundary = plans[0].core_end;
        let left = candidate(plans[0], Vec::new());
        let right = candidate(
            plans[1],
            vec![word("word", boundary, boundary + 1_280, &[1])],
        );
        assert!(matches!(
            reconcile_chunks(&[left, right]),
            Err(ChunkingError::AmbiguousSeam { .. })
        ));
    }

    #[test]
    fn continuous_overlapping_hypotheses_with_no_compatible_boundary_fail_closed() {
        let plans = two_plans();
        let boundary = plans[0].core_end;
        let left = candidate(
            plans[0],
            vec![
                word("before", boundary - 4_000, boundary + 500, &[9]),
                word("anchor", boundary - 500, boundary + 4_000, &[1]),
                word("after", boundary + 3_500, boundary + 6_000, &[7]),
            ],
        );
        let right = candidate(
            plans[1],
            vec![
                word("before", boundary - 4_000, boundary + 500, &[8]),
                word("anchor", boundary - 500, boundary + 4_000, &[1]),
                word("after", boundary + 3_500, boundary + 6_000, &[6]),
            ],
        );
        assert!(matches!(
            reconcile_chunks(&[left, right]),
            Err(ChunkingError::AmbiguousSeam { .. })
        ));
    }

    #[test]
    fn three_chunks_emit_one_monotonic_slice_per_provenance_chunk() {
        let plans = plan_chunks(CHUNK_OWNED_SAMPLES * 3).unwrap();
        let first = plans[0].core_end;
        let second = plans[1].core_end;
        let chunk0 = candidate(
            plans[0],
            vec![
                word("a0", first - 5_000, first - 4_000, &[1]),
                word("a1", first - 2_000, first - 1_000, &[2]),
            ],
        );
        let chunk1 = candidate(
            plans[1],
            vec![
                word("a0", first - 4_800, first - 3_800, &[1]),
                word("a1", first - 1_800, first - 800, &[2]),
                word("middle", first + 5_000, first + 6_000, &[3]),
                word("b0", second - 2_000, second - 1_000, &[4]),
                word("b1", second + 1_000, second + 2_000, &[5]),
            ],
        );
        let chunk2 = candidate(
            plans[2],
            vec![
                word("b0", second - 1_800, second - 800, &[4]),
                word("b1", second + 1_200, second + 2_200, &[5]),
                word("tail", second + 5_000, second + 6_000, &[6]),
            ],
        );
        let result = reconcile_chunks(&[chunk0, chunk1, chunk2]).unwrap();
        let text = result
            .words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(text, vec!["a0", "a1", "middle", "b0", "b1", "tail"]);
        assert_eq!(result.seams.len(), 2);
        assert!(result.seams[0].selected_cut < result.seams[1].selected_cut);
        for expected in ["a0", "a1", "middle", "b0", "b1", "tail"] {
            assert_eq!(text.iter().filter(|value| **value == expected).count(), 1);
        }
    }
}
