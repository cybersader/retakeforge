//! fMP4 segment cache.
//!
//! Each GOP is muxed to an fMP4 fragment once at its canonical base (the GOP's real pts,
//! matching a `base_ms = None` call), cached, and re-served for any playback plan by patching
//! the fragment's single `tfdt` (baseMediaDecodeTime) on a copy. This works because nothing else
//! in the emitted fragment depends on the base: `stitcher::fmp4` emits bare `moof`+`mdat` with
//! one `traf`/`tfdt` per fragment, `tfhd` is fixed (track id + default-base-is-moof), `trun`
//! data offsets are moof-relative, and `mfhd` sequence number is `seq + 1`. Patching walks boxes
//! rather than using fixed offsets, and any unexpected structure falls back to a direct re-mux.
//!
//! Tiers: an in-RAM byte-budget LRU (eliminating re-mux on seek-back and take revisit within a
//! run) backed by an on-disk `{seq}.m4s` tier with a JSONL index, per-config init segments, and
//! a size-cap janitor. Disk writes are gated on spool coverage because un-spooled ingest-only
//! seqs can be reused across runs and must not persist.
//!
//! Pure module (std + `bytes` only, no Tauri imports) so everything here is unit-tested directly.

use bytes::Bytes;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Which track a cached fragment carries (also picks the disk suffix).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FragKind {
    Video,
    Audio,
}

impl FragKind {
    fn file_name(self, seq: u64) -> String {
        match self {
            FragKind::Video => format!("{seq}.m4s"),
            FragKind::Audio => format!("{seq}.a.m4s"),
        }
    }
    fn init_name(self, cfg_hash: &str) -> String {
        match self {
            FragKind::Video => format!("init-{cfg_hash}.mp4"),
            FragKind::Audio => format!("audio-init-{cfg_hash}.mp4"),
        }
    }
}

/// Stable identity hash for a codec sequence header (FNV-1a 64, hex). Persisted in the index and
/// in init file names, so it must be reproducible across runs and compiler versions — which rules
/// out std's `DefaultHasher` (SipHash with random keys). FNV rather than a crypto hash because the
/// input is a ~50-byte non-adversarial codec config and the lifetime cardinality is a handful of
/// configs — collision odds are nil, and it keeps the module dependency-free.
pub fn cfg_hash(header: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in header {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Metadata cached alongside a fragment — everything needed to re-serve it at a different base
/// without touching the raw GOP again.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FragMeta {
    pub kind: FragKind,
    /// The GOP's video pts (ms) — the canonical video base; also the audio skew reference.
    pub pts_ms: u64,
    /// The first raw AAC frame's own timestamp (ms) — the canonical AUDIO anchor (audio leads or
    /// lags video by tens of ms; anchoring to it preserves in-GOP AV sync across re-basing).
    /// 0 / unused for video fragments.
    pub first_audio_ms: u64,
    /// AAC sample rate (the audio timescale). 0 / unused for video fragments.
    pub sample_rate: u32,
    /// Identity hash of the codec sequence header in force when this fragment was muxed
    /// (`cfg_hash()`); ties the fragment to its init segment across runs. Empty = unknown.
    #[serde(default)]
    pub cfg_hash: String,
    /// GOP slot length (ms) baked into this fragment's sample durations. 0 = legacy disk entry
    /// from an older build (misses so the fragment re-muxes at the real slot length).
    #[serde(default)]
    pub slot_ms: u64,
}

/// One line of a project's `index.jsonl` — the disk tier's validate-on-read HINT (never a trust
/// anchor: `len` is checked against the file on every read; mismatches self-heal as misses).
/// `meta` is nested (not flattened) so its `kind` field can't collide with a top-level key.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct IndexLine {
    seq: u64,
    len: u64,
    meta: FragMeta,
}

/// Why a tfdt patch refused to touch the bytes. Every variant is a "fall back to a direct
/// re-mux" signal for the caller — never a panic, never a best-effort write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchError {
    /// A box claimed to extend past the end of the fragment (or was shorter than a header).
    Truncated,
    /// A box used 64-bit largesize (size==1) or to-end-of-file (size==0) — the muxer never
    /// emits these, so the bytes are not ours to patch.
    LargeSize,
    /// No `tfdt` box found — not a media fragment (init segment? empty?).
    NoTfdt,
    /// More than one `tfdt` — multi-traf fragment we don't understand.
    MultipleTfdt,
    /// `tfdt` version 0 holds a 32-bit base and the new value doesn't fit.
    Version0Overflow,
}

/// The video base_decode_time (90kHz units) for a serve: the plan override, else the GOP's
/// real pts. Mirrors the mux-time computation in `get_fmp4_media_segment`.
pub fn video_bdt(base_ms: Option<u64>, pts_ms: u64) -> u64 {
    base_ms.unwrap_or(pts_ms) * 90
}

/// The audio base_decode_time (sample-rate units) for a serve. Reproduces the command's math
/// EXACTLY (skew re-anchoring + `.max(0)` clamp + integer division) — recomputed from meta, not
/// offset from the cached value, because an additive delta would round differently.
pub fn audio_bdt(base_ms: Option<u64>, meta: &FragMeta) -> u64 {
    let effective_ms: u64 = match base_ms {
        Some(b) => {
            let skew = meta.first_audio_ms as i64 - meta.pts_ms as i64;
            (b as i64 + skew).max(0) as u64
        }
        None => meta.first_audio_ms,
    };
    effective_ms * meta.sample_rate as u64 / 1000
}

/// Patch the single `tfdt.baseMediaDecodeTime` in an fMP4 media fragment, in place.
/// Box-walks the top level, recursing into `moof` and each `traf`; requires EXACTLY one `tfdt`.
pub fn patch_tfdt(frag: &mut [u8], new_bdt: u64) -> Result<(), PatchError> {
    let mut tfdts: Vec<usize> = Vec::new();
    collect_tfdts(frag, 0, frag.len(), &mut tfdts, 0)?;
    if tfdts.is_empty() {
        return Err(PatchError::NoTfdt);
    }
    if tfdts.len() > 1 {
        return Err(PatchError::MultipleTfdt);
    }
    let pos = tfdts[0];
    // tfdt is a full box: [size:4][b"tfdt"][version:1][flags:3][bdt:4|8]
    let size =
        u32::from_be_bytes([frag[pos], frag[pos + 1], frag[pos + 2], frag[pos + 3]]) as usize;
    let version = frag[pos + 8];
    match version {
        1 => {
            if size < 20 {
                return Err(PatchError::Truncated);
            }
            frag[pos + 12..pos + 20].copy_from_slice(&new_bdt.to_be_bytes());
            Ok(())
        }
        0 => {
            if size < 16 {
                return Err(PatchError::Truncated);
            }
            let v: u32 = new_bdt
                .try_into()
                .map_err(|_| PatchError::Version0Overflow)?;
            frag[pos + 12..pos + 16].copy_from_slice(&v.to_be_bytes());
            Ok(())
        }
        _ => Err(PatchError::NoTfdt), // unknown fullbox version — treat as not-ours
    }
}

/// Recursive box walk over `[start, end)`, recording the offset of every `tfdt` box.
/// `depth` guards against pathological nesting (real fragments are moof > traf > tfdt = 2).
fn collect_tfdts(
    buf: &[u8],
    mut pos: usize,
    end: usize,
    out: &mut Vec<usize>,
    depth: u8,
) -> Result<(), PatchError> {
    if depth > 4 {
        return Err(PatchError::Truncated);
    }
    while pos < end {
        if pos + 8 > end {
            return Err(PatchError::Truncated);
        }
        let size =
            u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
        let typ = &buf[pos + 4..pos + 8];
        if size == 0 || size == 1 {
            return Err(PatchError::LargeSize);
        }
        if size < 8 || pos + size > end {
            return Err(PatchError::Truncated);
        }
        match typ {
            b"moof" | b"traf" => collect_tfdts(buf, pos + 8, pos + size, out, depth + 1)?,
            b"tfdt" => {
                if size < 12 {
                    return Err(PatchError::Truncated);
                }
                out.push(pos);
            }
            _ => {}
        }
        pos += size;
    }
    Ok(())
}

/// Byte-budget LRU with STAMPED LAZY DELETION: promotions push a fresh `(key, stamp)` onto the
/// recency queue without removing the stale entry; eviction pops from the front and SKIPS pairs
/// whose stamp no longer matches the live entry. This keeps `get` O(1) while making the classic
/// promote-then-evict corruption (evicting a recently-used key / double-subtracting its bytes)
/// structurally impossible.
struct RamLru {
    map: HashMap<(u64, FragKind), Entry>,
    queue: VecDeque<((u64, FragKind), u64)>,
    bytes_total: usize,
    budget: usize,
    next_stamp: u64,
}

struct Entry {
    bytes: Bytes,
    meta: FragMeta,
    stamp: u64,
}

impl RamLru {
    fn new(budget: usize) -> Self {
        Self {
            map: HashMap::new(),
            queue: VecDeque::new(),
            bytes_total: 0,
            budget,
            next_stamp: 0,
        }
    }

    fn get(&mut self, key: (u64, FragKind)) -> Option<(Bytes, FragMeta)> {
        let stamp = self.bump();
        let e = self.map.get_mut(&key)?;
        e.stamp = stamp;
        // Clone out (Bytes clone = refcount bump) BEFORE the method calls below — `e` borrows
        // self.map, and `self.maybe_compact()` needs all of &mut self.
        let out = (e.bytes.clone(), e.meta.clone());
        self.queue.push_back((key, stamp));
        self.maybe_compact();
        Some(out)
    }

    fn put(&mut self, key: (u64, FragKind), bytes: Bytes, meta: FragMeta) {
        // Never cache empties, and never let one oversized fragment wedge the tier.
        if bytes.is_empty() || bytes.len() > self.budget {
            return;
        }
        let stamp = self.bump();
        if let Some(old) = self.map.insert(key, Entry { bytes, meta, stamp }) {
            self.bytes_total -= old.bytes.len();
        }
        self.bytes_total += self.map[&key].bytes.len();
        self.queue.push_back((key, stamp));
        self.evict();
        self.maybe_compact();
    }

    fn bump(&mut self) -> u64 {
        let s = self.next_stamp;
        self.next_stamp += 1;
        s
    }

    fn evict(&mut self) {
        while self.bytes_total > self.budget {
            let Some((key, stamp)) = self.queue.pop_front() else {
                debug_assert!(false, "byte total exceeds budget with an empty queue");
                break;
            };
            // Stale pair (the key was promoted or overwritten since) — skip it.
            if self.map.get(&key).map(|e| e.stamp) == Some(stamp) {
                let e = self.map.remove(&key).expect("checked above");
                self.bytes_total -= e.bytes.len();
            }
        }
    }

    /// Promotions grow the queue without bound between evictions; rebuild it from the live
    /// entries when stale pairs dominate.
    fn maybe_compact(&mut self) {
        if self.queue.len() > self.map.len() * 4 + 16 {
            let mut live: Vec<((u64, FragKind), u64)> =
                self.map.iter().map(|(k, e)| (*k, e.stamp)).collect();
            live.sort_by_key(|&(_, stamp)| stamp);
            self.queue = live.into();
        }
    }
}

/// Two-tier fragment cache: RAM LRU tier plus on-disk tier with a JSONL index and size-cap janitor.
///
/// Disk layout: `{root}/{project_id}/{seq}.m4s` (+ `{seq}.a.m4s`, `init-{cfg}.mp4`,
/// `audio-init-{cfg}.mp4`, `index.jsonl`). Persistence is the CALLER's decision (`persist` on
/// `put`): only spool-covered seqs may be persisted — the global seq counter restarts at the
/// SPOOL high-water mark, so un-spooled (ingest-only) seqs can be REUSED across runs and a
/// persisted fragment for one would serve stale footage under the reused seq.
pub struct Fmp4Cache {
    ram: RamLru,
    /// Disk tier root (`<data_dir>/cache/fmp4`). None = RAM-only (tests / fallback).
    root: Option<PathBuf>,
    /// The loaded project's disk index: (seq, kind) → expected file length + meta.
    index: HashMap<(u64, FragKind), (u64, FragMeta)>,
    /// Which project's index is loaded (the disk namespace is per project; RAM is global
    /// because seqs never collide within a run).
    index_project: Option<u64>,
    /// Disk tier size cap enforced by the janitor — GLOBAL across all project dirs (orphaned
    /// dirs from archive-restore's new-id behavior age out under the same cap). Settings hook
    /// deferred; tests override directly.
    disk_cap_bytes: u64,
    /// How many persisted bytes between inline janitor sweeps (throttle).
    janitor_every_bytes: u64,
    bytes_since_sweep: u64,
    pub hits: u64,
    pub misses: u64,
}

impl Fmp4Cache {
    /// RAM-only cache (no disk tier) — unit tests and fallback.
    pub fn new(ram_budget: usize) -> Self {
        Self {
            ram: RamLru::new(ram_budget),
            root: None,
            index: HashMap::new(),
            index_project: None,
            disk_cap_bytes: 2 * 1024 * 1024 * 1024, // 2 GiB
            janitor_every_bytes: 64 * 1024 * 1024,  // sweep after each 64MB persisted
            bytes_since_sweep: 0,
            hits: 0,
            misses: 0,
        }
    }

    /// Cache with a disk tier rooted at `root` (created lazily on first persist).
    pub fn open(root: PathBuf, ram_budget: usize) -> Self {
        let mut c = Self::new(ram_budget);
        c.root = Some(root);
        c
    }

    fn project_dir(&self, project_id: u64) -> Option<PathBuf> {
        self.root.as_ref().map(|r| r.join(project_id.to_string()))
    }

    /// Load `index.jsonl` for `project_id` if it isn't the loaded one. Tolerant: skips torn or
    /// unparsable lines; duplicate (seq, kind) keys are LAST-LINE-WINS (a re-put appends a new
    /// line rather than rewriting the file). File existence/length is validated on READ, not here.
    fn ensure_project(&mut self, project_id: u64) {
        if self.index_project == Some(project_id) {
            return;
        }
        self.index.clear();
        self.index_project = Some(project_id);
        let Some(dir) = self.project_dir(project_id) else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(dir.join("index.jsonl")) else {
            return;
        };
        for line in text.lines() {
            if let Ok(l) = serde_json::from_str::<IndexLine>(line) {
                self.index.insert((l.seq, l.meta.kind), (l.len, l.meta));
            }
        }
        tracing::debug!(
            "fmp4 cache: loaded {} disk index entries for project {}",
            self.index.len(),
            project_id
        );
    }

    /// RAM → disk → miss. A disk hit validates the file length against the index (mismatch →
    /// drop the entry + delete the file: self-healing) and backfills the RAM tier.
    pub fn get(&mut self, project_id: u64, seq: u64, kind: FragKind) -> Option<(Bytes, FragMeta)> {
        if let Some(r) = self.ram.get((seq, kind)) {
            debug_assert_eq!(r.1.kind, kind, "cache entry kind must match its key");
            self.hits += 1;
            return Some(r);
        }
        self.ensure_project(project_id);
        if let Some((len, meta)) = self.index.get(&(seq, kind)).cloned() {
            if let Some(dir) = self.project_dir(project_id) {
                let path = dir.join(kind.file_name(seq));
                match std::fs::read(&path) {
                    Ok(data) if data.len() as u64 == len => {
                        let bytes = Bytes::from(data);
                        self.ram.put((seq, kind), bytes.clone(), meta.clone());
                        self.hits += 1;
                        return Some((bytes, meta));
                    }
                    _ => {
                        // Corrupt/missing — drop the hint and the file; the caller re-muxes.
                        self.index.remove(&(seq, kind));
                        let _ = std::fs::remove_file(&path);
                        tracing::warn!(
                            "fmp4 cache: disk entry invalid at seq {} ({:?}) — dropped",
                            seq,
                            kind
                        );
                    }
                }
            }
        }
        self.misses += 1;
        None
    }

    /// Insert into RAM always; persist to the disk tier only when the caller says so (`persist`
    /// = the seq is spool-covered AND this is a playback fetch, not the live fill). Disk IO is
    /// best-effort: failures warn and degrade to RAM-only. Returns `true` when a janitor sweep
    /// is DUE (enough bytes persisted since the last one) — the caller runs `janitor` with the
    /// open project's protected ranges (computed at the command layer; this module stays pure).
    pub fn put(
        &mut self,
        project_id: u64,
        seq: u64,
        kind: FragKind,
        bytes: Bytes,
        meta: FragMeta,
        persist: bool,
    ) -> bool {
        if bytes.is_empty() {
            return false;
        }
        self.ram.put((seq, kind), bytes.clone(), meta.clone());
        if !persist || self.root.is_none() {
            return false;
        }
        self.ensure_project(project_id);
        // Already durable with the same length AND config → don't re-write (a re-put of
        // identical canonical bytes is common: patch-fallback re-mux, project re-open).
        // The cfg check matters: an audio re-mux after a config change can produce
        // same-length bytes (only the tfdt payload + meta differ) — skipping on length
        // alone would keep the OLD config's bytes/meta on disk forever.
        if let Some((l, m)) = self.index.get(&(seq, kind)) {
            if *l == bytes.len() as u64 && m.cfg_hash == meta.cfg_hash {
                return false;
            }
        }
        let Some(dir) = self.project_dir(project_id) else {
            return false;
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            tracing::warn!("fmp4 cache: create_dir_all failed ({e}) — RAM-only");
            return false;
        }
        let path = dir.join(kind.file_name(seq));
        if let Err(e) = write_atomic(&path, &bytes) {
            tracing::warn!("fmp4 cache: fragment write failed ({e}) — RAM-only");
            return false;
        }
        let line = IndexLine {
            seq,
            len: bytes.len() as u64,
            meta: meta.clone(),
        };
        if let Ok(json) = serde_json::to_string(&line) {
            if let Err(e) = append_line(&dir.join("index.jsonl"), &json) {
                tracing::warn!("fmp4 cache: index append failed ({e})");
            }
        }
        self.index.insert((seq, kind), (bytes.len() as u64, meta));
        self.bytes_since_sweep += bytes.len() as u64;
        if self.bytes_since_sweep >= self.janitor_every_bytes {
            self.bytes_since_sweep = 0;
            return true;
        }
        false
    }

    /// Write the init segment for a codec config once (`init-{cfg}.mp4` / `audio-init-{cfg}.mp4`)
    /// so the disk tier stays self-contained even if the spool (and its codec sidecar) is later
    /// swept: a cached fragment is only playable against the init it was muxed for.
    pub fn ensure_init(&mut self, project_id: u64, kind: FragKind, cfg: &str, init_bytes: &[u8]) {
        if cfg.is_empty() || init_bytes.is_empty() {
            return;
        }
        let Some(dir) = self.project_dir(project_id) else {
            return;
        };
        let path = dir.join(kind.init_name(cfg));
        if path.exists() {
            return;
        }
        if std::fs::create_dir_all(&dir).is_ok() {
            if let Err(e) = write_atomic(&path, init_bytes) {
                tracing::warn!("fmp4 cache: init write failed ({e})");
            }
        }
    }

    /// Size-cap sweep over the WHOLE disk tier — every project dir under the root, including
    /// orphans (archive-restore assigns new ids, stranding old cache dirs; project deletion has
    /// no cache hook — the cap is what bounds them). Evicts fragment files oldest-mtime-first
    /// (deterministic (mtime, project, seq) order) until under `disk_cap_bytes`, never touching
    /// `protected` ranges of the OPEN project (its Good-take shipping footage) nor init/index
    /// files (tiny, and any surviving fragment of that config still needs its init). If only
    /// protected entries remain above the cap, the sweep STOPS with a warn instead of looping.
    pub fn janitor(&mut self, open_project: u64, protected: &[(u64, u64)]) {
        let Some(root) = self.root.clone() else {
            return;
        };
        struct Cand {
            path: PathBuf,
            size: u64,
            mtime: std::time::SystemTime,
            project: u64,
            seq: u64,
            kind: FragKind,
        }
        let mut total: u64 = 0;
        let mut cands: Vec<Cand> = Vec::new();
        let Ok(projects) = std::fs::read_dir(&root) else {
            return;
        };
        for pd in projects.flatten() {
            let Ok(project) = pd.file_name().to_string_lossy().parse::<u64>() else {
                continue;
            };
            let Ok(files) = std::fs::read_dir(pd.path()) else {
                continue;
            };
            for f in files.flatten() {
                let Ok(md) = f.metadata() else { continue };
                if !md.is_file() {
                    continue;
                }
                total += md.len();
                // Only {seq}.m4s / {seq}.a.m4s are eviction candidates; index.jsonl and
                // init-*.mp4 count toward the total but are never evicted here.
                if let Some((seq, kind)) = parse_frag_name(&f.file_name().to_string_lossy()) {
                    cands.push(Cand {
                        path: f.path(),
                        size: md.len(),
                        mtime: md.modified().unwrap_or(std::time::UNIX_EPOCH),
                        project,
                        seq,
                        kind,
                    });
                }
            }
        }
        if total <= self.disk_cap_bytes {
            return;
        }
        cands.sort_by(|a, b| {
            a.mtime
                .cmp(&b.mtime)
                .then(a.project.cmp(&b.project))
                .then(a.seq.cmp(&b.seq))
        });
        let is_protected = |c: &Cand| {
            c.project == open_project && protected.iter().any(|(f, l)| c.seq >= *f && c.seq <= *l)
        };
        let mut freed: u64 = 0;
        let mut evicted = 0usize;
        let mut skipped_protected = false;
        let mut touched_loaded_index = false;
        for c in &cands {
            if total - freed <= self.disk_cap_bytes {
                break;
            }
            if is_protected(c) {
                skipped_protected = true;
                continue;
            }
            if std::fs::remove_file(&c.path).is_ok() {
                freed += c.size;
                evicted += 1;
                if self.index_project == Some(c.project)
                    && self.index.remove(&(c.seq, c.kind)).is_some()
                {
                    touched_loaded_index = true;
                }
            }
        }
        if total - freed > self.disk_cap_bytes && skipped_protected {
            tracing::warn!(
                "fmp4 cache: disk cap ({}MB) exceeded by the protected set alone — not evicting shipping footage",
                self.disk_cap_bytes / (1024 * 1024)
            );
        }
        // Compact the LOADED project's index (drop the evicted entries' stale lines). Other
        // projects' indexes keep stale lines — validate-on-read self-heals them; their next
        // load reconciles. (Their dirs are rarely loaded again at all: orphans just age out.)
        if touched_loaded_index {
            if let Some(pid) = self.index_project {
                if let Some(dir) = self.project_dir(pid) {
                    let mut out = String::new();
                    for ((seq, _kind), (len, meta)) in &self.index {
                        let line = IndexLine {
                            seq: *seq,
                            len: *len,
                            meta: meta.clone(),
                        };
                        if let Ok(json) = serde_json::to_string(&line) {
                            out.push_str(&json);
                            out.push('\n');
                        }
                    }
                    if let Err(e) = write_atomic(&dir.join("index.jsonl"), out.as_bytes()) {
                        tracing::warn!("fmp4 cache: index compaction failed ({e})");
                    }
                }
            }
        }
        tracing::info!(
            "fmp4 cache janitor: {} fragment(s) evicted, {}MB freed ({}MB -> {}MB, cap {}MB)",
            evicted,
            freed / (1024 * 1024),
            total / (1024 * 1024),
            (total - freed) / (1024 * 1024),
            self.disk_cap_bytes / (1024 * 1024)
        );
    }

    /// Remove one project's whole cache dir (RAM stays — seqs are data_dir-global and correct).
    pub fn remove_project_dir(&mut self, project_id: u64) {
        if self.index_project == Some(project_id) {
            self.index.clear();
            self.index_project = None;
        }
        if let Some(dir) = self.project_dir(project_id) {
            if dir.exists() {
                if let Err(e) = std::fs::remove_dir_all(&dir) {
                    tracing::warn!("fmp4 cache: project dir removal failed ({e})");
                }
            }
        }
    }

    /// Drop every cached fragment from RAM and disk when the live buffer is cleared. Global
    /// sequence allocation remains forward-only, so this is lifecycle cleanup for footage no
    /// longer reachable from the live ring. Counters are kept (documented as since-launch).
    pub fn clear(&mut self) {
        self.ram.map.clear();
        self.ram.queue.clear();
        self.ram.bytes_total = 0;
        self.index.clear();
        self.index_project = None;
        if let Some(root) = &self.root {
            if root.exists() {
                if let Err(e) = std::fs::remove_dir_all(root) {
                    tracing::warn!("fmp4 cache: disk clear failed ({e})");
                }
            }
        }
    }
}

/// Atomic file write: tmp file in the same dir, then rename (the storage.rs pattern) — a torn
/// write can never leave a truncated fragment under the final name.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")
}

/// Parse `{seq}.m4s` / `{seq}.a.m4s` back to (seq, kind). Anything else (index.jsonl,
/// init-*.mp4, stray tmp files) is not an eviction candidate.
fn parse_frag_name(name: &str) -> Option<(u64, FragKind)> {
    if let Some(stem) = name.strip_suffix(".a.m4s") {
        return stem.parse().ok().map(|s| (s, FragKind::Audio));
    }
    if let Some(stem) = name.strip_suffix(".m4s") {
        return stem.parse().ok().map(|s| (s, FragKind::Video));
    }
    None
}

// ───────────────────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stitcher::fmp4::{create_audio_media_segment, create_media_segment};
    use crate::video::MediaFrame;

    fn video_frames() -> Vec<MediaFrame> {
        // Minimal keyframe video RTMP packet (same recipe as fmp4.rs's own tests):
        // [0x17 keyframe+AVC][0x01 NALU][CTS:3][AVCC length:4][fake IDR NAL]
        let mut data = vec![0x17, 0x01, 0x00, 0x00, 0x00];
        data.extend_from_slice(&[0x00, 0x00, 0x00, 0x04]);
        data.extend_from_slice(&[0x65, 0x00, 0x00, 0x00]);
        vec![
            MediaFrame {
                data,
                timestamp_ms: 1000,
                is_video: true,
            },
            MediaFrame {
                data: {
                    let mut d = vec![0x27, 0x01, 0x00, 0x00, 0x00];
                    d.extend_from_slice(&[0x00, 0x00, 0x00, 0x04]);
                    d.extend_from_slice(&[0x41, 0x00, 0x00, 0x00]);
                    d
                },
                timestamp_ms: 1033,
                is_video: false, // audio interleaved — ignored by the video muxer
            },
        ]
    }

    fn audio_frames() -> Vec<MediaFrame> {
        // Raw AAC RTMP packets: [0xAF][0x01][AAC payload…]
        vec![
            MediaFrame {
                data: vec![0xAF, 0x01, 0x21, 0x10, 0x04, 0x60],
                timestamp_ms: 990,
                is_video: false,
            },
            MediaFrame {
                data: vec![0xAF, 0x01, 0x21, 0x10, 0x04, 0x61],
                timestamp_ms: 1013,
                is_video: false,
            },
        ]
    }

    fn meta_video(pts_ms: u64) -> FragMeta {
        FragMeta {
            kind: FragKind::Video,
            pts_ms,
            first_audio_ms: 0,
            sample_rate: 0,
            cfg_hash: String::new(),
            slot_ms: 1000,
        }
    }

    #[test]
    fn patched_video_fragment_is_byte_identical_to_a_direct_mux() {
        // THE load-bearing test: mux at canonical base A, patch to base B, and the bytes must be
        // IDENTICAL to muxing at B directly — proving nothing but tfdt depends on the base.
        let frames = video_frames();
        let canonical = create_media_segment(&frames, 7, video_bdt(None, 1000)).unwrap();
        let direct = create_media_segment(&frames, 7, video_bdt(Some(42_000), 1000)).unwrap();
        let mut patched = canonical.clone();
        patch_tfdt(&mut patched, video_bdt(Some(42_000), 1000)).unwrap();
        assert_eq!(
            patched, direct,
            "patched fragment must equal a direct mux at the new base"
        );
        assert_ne!(
            canonical, direct,
            "sanity: the base actually changes the bytes"
        );
    }

    #[test]
    fn patched_audio_fragment_is_byte_identical_to_a_direct_mux() {
        let frames = audio_frames();
        let meta = FragMeta {
            kind: FragKind::Audio,
            pts_ms: 1000,
            first_audio_ms: 990,
            sample_rate: 48_000,
            cfg_hash: String::new(),
            slot_ms: 1000,
        };
        let canonical =
            create_audio_media_segment(&frames, 7, audio_bdt(None, &meta), 48_000, None).unwrap();
        let direct =
            create_audio_media_segment(&frames, 7, audio_bdt(Some(42_000), &meta), 48_000, None)
                .unwrap();
        let mut patched = canonical.clone();
        patch_tfdt(&mut patched, audio_bdt(Some(42_000), &meta)).unwrap();
        assert_eq!(patched, direct);
    }

    #[test]
    fn audio_bdt_reproduces_the_skew_clamp_and_rounding() {
        // Audio LEADS video (negative skew) + a small base → the (base+skew).max(0) clamp bites.
        let meta = FragMeta {
            kind: FragKind::Audio,
            pts_ms: 1000,
            first_audio_ms: 960,
            sample_rate: 44_100,
            cfg_hash: String::new(),
            slot_ms: 1000,
        };
        assert_eq!(audio_bdt(Some(10), &meta), 0); // 10 + (960-1000) = -30 → clamped to 0
        assert_eq!(audio_bdt(Some(100), &meta), 60 * 44_100 / 1000); // 100 - 40 = 60ms
        assert_eq!(audio_bdt(None, &meta), 960 * 44_100 / 1000); // canonical anchor
    }

    #[test]
    fn legacy_cache_meta_without_slot_ms_defaults_to_zero() {
        let old_json = r#"{"kind":"Audio","pts_ms":1000,"first_audio_ms":1002,"sample_rate":48000,"cfg_hash":"abcd"}"#;
        let parsed: FragMeta = serde_json::from_str(old_json).unwrap();
        assert_eq!(parsed.slot_ms, 0);
    }

    #[test]
    fn patch_rejects_garbage_and_non_fragments() {
        let mut garbage = vec![0u8; 32];
        assert!(patch_tfdt(&mut garbage, 0).is_err());
        // A structurally valid box stream with no tfdt (a lone mdat) → NoTfdt.
        let mut mdat = Vec::new();
        mdat.extend_from_slice(&12u32.to_be_bytes());
        mdat.extend_from_slice(b"mdat");
        mdat.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(patch_tfdt(&mut mdat, 0), Err(PatchError::NoTfdt));
        // A box claiming to run past the end → Truncated.
        let mut trunc = Vec::new();
        trunc.extend_from_slice(&64u32.to_be_bytes());
        trunc.extend_from_slice(b"moof");
        assert_eq!(patch_tfdt(&mut trunc, 0), Err(PatchError::Truncated));
    }

    #[test]
    fn ram_lru_byte_accounting_survives_promote_then_evict() {
        let mut lru = RamLru::new(100);
        let b40 = Bytes::from(vec![0u8; 40]);
        lru.put((1, FragKind::Video), b40.clone(), meta_video(0));
        lru.put((2, FragKind::Video), b40.clone(), meta_video(0));
        // Promote 1 (pushes a fresh stamp; the old queue pair for 1 goes stale).
        assert!(lru.get((1, FragKind::Video)).is_some());
        // Insert 3 (40b) → total would be 120 → evict LRU. That must be 2, NOT the promoted 1.
        lru.put((3, FragKind::Video), b40.clone(), meta_video(0));
        assert!(
            lru.get((1, FragKind::Video)).is_some(),
            "promoted entry survived"
        );
        assert!(lru.get((2, FragKind::Video)).is_none(), "true LRU evicted");
        assert!(lru.get((3, FragKind::Video)).is_some());
        assert_eq!(
            lru.bytes_total, 80,
            "byte accounting exact after promote+evict"
        );
    }

    #[test]
    fn ram_lru_overwrite_and_oversize() {
        let mut lru = RamLru::new(100);
        lru.put(
            (1, FragKind::Video),
            Bytes::from(vec![0u8; 60]),
            meta_video(0),
        );
        // Overwrite the same key with a different size — accounting must not double-count.
        lru.put(
            (1, FragKind::Video),
            Bytes::from(vec![0u8; 30]),
            meta_video(0),
        );
        assert_eq!(lru.bytes_total, 30);
        // An entry bigger than the whole budget is refused (would evict everything for nothing).
        lru.put(
            (2, FragKind::Video),
            Bytes::from(vec![0u8; 200]),
            meta_video(0),
        );
        assert!(lru.get((2, FragKind::Video)).is_none());
        assert!(lru.get((1, FragKind::Video)).is_some());
        // Empties are never cached.
        lru.put((3, FragKind::Video), Bytes::new(), meta_video(0));
        assert!(lru.get((3, FragKind::Video)).is_none());
    }

    #[test]
    fn cache_counts_hits_and_misses() {
        let mut c = Fmp4Cache::new(1024);
        assert!(c.get(1, 5, FragKind::Video).is_none());
        c.put(
            1,
            5,
            FragKind::Video,
            Bytes::from(vec![1, 2, 3]),
            meta_video(0),
            false,
        );
        assert!(c.get(1, 5, FragKind::Video).is_some());
        assert_eq!((c.hits, c.misses), (1, 1));
    }

    #[test]
    fn clear_drops_everything_after_live_buffer_clear() {
        // The live ring no longer exposes pre-clear footage, so clear() releases every cached
        // fragment even though sequence identities remain globally forward-only.
        let mut c = Fmp4Cache::new(1024);
        c.put(
            1,
            0,
            FragKind::Video,
            Bytes::from(vec![1; 10]),
            meta_video(0),
            false,
        );
        c.put(
            1,
            0,
            FragKind::Audio,
            Bytes::from(vec![2; 10]),
            meta_video(0),
            false,
        );
        c.clear();
        assert!(c.get(1, 0, FragKind::Video).is_none());
        assert!(c.get(1, 0, FragKind::Audio).is_none());
        assert_eq!(c.ram.bytes_total, 0);
    }

    // ── disk tier (std-only tempdir per test; cleaned at start so reruns are deterministic) ──

    fn test_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rf-fmp4-cache-test-{}-{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn persisted_fragment_survives_a_new_cache_instance() {
        // The mux-ONCE-ever promise: a persisted fragment reloads from disk (index + file)
        // in a fresh instance, byte-identical, and backfills RAM.
        let root = test_root("survive");
        let payload = Bytes::from(vec![7u8; 64]);
        let meta = FragMeta {
            kind: FragKind::Video,
            pts_ms: 1000,
            first_audio_ms: 0,
            sample_rate: 0,
            cfg_hash: cfg_hash(b"cfgA"),
            slot_ms: 1000,
        };
        {
            let mut c = Fmp4Cache::open(root.clone(), 1024);
            c.put(9, 42, FragKind::Video, payload.clone(), meta.clone(), true);
        }
        let mut c2 = Fmp4Cache::open(root, 1024);
        let (bytes, m) = c2
            .get(9, 42, FragKind::Video)
            .expect("disk hit after reload");
        assert_eq!(bytes, payload);
        assert_eq!(m.cfg_hash, meta.cfg_hash);
        // and it backfilled RAM: a second get is a pure RAM hit even if the file vanishes
        assert!(c2.get(9, 42, FragKind::Video).is_some());
    }

    #[test]
    fn unpersisted_entries_never_touch_disk() {
        // persist=false (un-spool-covered / live fill) must be RAM-only: reused seqs across
        // runs would otherwise serve stale footage (the seq-reuse poisoning the design gates on).
        let root = test_root("ram-only");
        {
            let mut c = Fmp4Cache::open(root.clone(), 1024);
            c.put(
                9,
                7,
                FragKind::Video,
                Bytes::from(vec![1; 16]),
                meta_video(0),
                false,
            );
        }
        let mut c2 = Fmp4Cache::open(root, 1024);
        assert!(c2.get(9, 7, FragKind::Video).is_none());
    }

    #[test]
    fn corrupt_disk_entry_self_heals_as_a_miss() {
        let root = test_root("corrupt");
        let mut c = Fmp4Cache::open(root.clone(), 64); // tiny RAM: entry evicts immediately below
        c.put(
            9,
            3,
            FragKind::Video,
            Bytes::from(vec![5u8; 100]),
            meta_video(0),
            true,
        );
        // evict it from RAM so the next get must go to disk
        c.put(
            9,
            4,
            FragKind::Video,
            Bytes::from(vec![6u8; 50]),
            meta_video(0),
            false,
        );
        // truncate the on-disk fragment behind the index's back
        std::fs::write(root.join("9").join("3.m4s"), b"short").unwrap();
        assert!(
            c.get(9, 3, FragKind::Video).is_none(),
            "length mismatch is a miss, not bad bytes"
        );
        assert!(
            !root.join("9").join("3.m4s").exists(),
            "the corrupt file was dropped"
        );
    }

    #[test]
    fn index_reload_is_last_line_wins() {
        let root = test_root("last-wins");
        {
            let mut c = Fmp4Cache::open(root.clone(), 16); // budget smaller than the payloads: RAM never holds them
            c.put(
                9,
                5,
                FragKind::Video,
                Bytes::from(vec![1u8; 30]),
                meta_video(10),
                true,
            );
            c.put(
                9,
                5,
                FragKind::Video,
                Bytes::from(vec![2u8; 44]),
                meta_video(20),
                true,
            );
        }
        let mut c2 = Fmp4Cache::open(root, 1024);
        let (bytes, meta) = c2.get(9, 5, FragKind::Video).expect("reloaded");
        assert_eq!(bytes.len(), 44, "the LAST index line for a key wins");
        assert_eq!(meta.pts_ms, 20);
    }

    #[test]
    fn clear_wipes_the_disk_tier_too() {
        let root = test_root("clear-disk");
        let mut c = Fmp4Cache::open(root.clone(), 1024);
        c.put(
            9,
            8,
            FragKind::Video,
            Bytes::from(vec![3; 12]),
            meta_video(0),
            true,
        );
        c.clear();
        assert!(
            !root.exists(),
            "seq-space reset must nuke every project dir"
        );
        let mut c2 = Fmp4Cache::open(root, 1024);
        assert!(c2.get(9, 8, FragKind::Video).is_none());
    }

    #[test]
    fn init_segment_written_once_per_config() {
        let root = test_root("init");
        let mut c = Fmp4Cache::open(root.clone(), 1024);
        let h = cfg_hash(b"avc-config-bytes");
        c.ensure_init(9, FragKind::Video, &h, b"init-bytes");
        let path = root.join("9").join(format!("init-{h}.mp4"));
        assert_eq!(std::fs::read(&path).unwrap(), b"init-bytes");
        c.ensure_init(9, FragKind::Video, &h, b"DIFFERENT"); // second call is a no-op
        assert_eq!(std::fs::read(&path).unwrap(), b"init-bytes");
    }

    // Cache size-cap janitor

    fn meta_v(pts: u64) -> FragMeta {
        meta_video(pts)
    }

    #[test]
    fn janitor_evicts_oldest_unprotected_down_to_cap() {
        let root = test_root("janitor-cap");
        let mut c = Fmp4Cache::open(root.clone(), 16); // tiny RAM keeps everything on disk only
        c.put(
            9,
            1,
            FragKind::Video,
            Bytes::from(vec![1u8; 4096]),
            meta_v(0),
            true,
        );
        c.put(
            9,
            2,
            FragKind::Video,
            Bytes::from(vec![2u8; 4096]),
            meta_v(0),
            true,
        );
        c.disk_cap_bytes = 6000; // total ≈ 8192 + index — must evict ONE fragment
        c.janitor(9, &[]);
        assert!(
            !root.join("9").join("1.m4s").exists(),
            "oldest (tie-break: lowest seq) evicted"
        );
        assert!(root.join("9").join("2.m4s").exists(), "newest survives");
        // the evicted entry is gone from the loaded index too (compacted): a get misses cleanly
        assert!(c.get(9, 1, FragKind::Video).is_none());
        assert!(c.get(9, 2, FragKind::Video).is_some());
    }

    #[test]
    fn janitor_never_evicts_protected_ranges() {
        let root = test_root("janitor-protected");
        let mut c = Fmp4Cache::open(root.clone(), 16);
        c.put(
            9,
            1,
            FragKind::Video,
            Bytes::from(vec![1u8; 2048]),
            meta_v(0),
            true,
        );
        c.put(
            9,
            2,
            FragKind::Video,
            Bytes::from(vec![2u8; 2048]),
            meta_v(0),
            true,
        );
        c.disk_cap_bytes = 0; // EVERYTHING is over cap
        c.janitor(9, &[(1, 1)]); // seq 1 is shipping footage
        assert!(
            root.join("9").join("1.m4s").exists(),
            "protected shipping footage never evicted"
        );
        assert!(
            !root.join("9").join("2.m4s").exists(),
            "unprotected evicted"
        );
        // still over cap with only protected left — the sweep terminated instead of looping
    }

    #[test]
    fn janitor_sweeps_orphan_project_dirs_under_the_global_cap() {
        let root = test_root("janitor-orphan");
        // A stranded dir from a deleted/restored project — no index loaded for it, ever.
        let orphan = root.join("7");
        std::fs::create_dir_all(&orphan).unwrap();
        std::fs::write(orphan.join("5.m4s"), vec![9u8; 4096]).unwrap();
        let mut c = Fmp4Cache::open(root.clone(), 16);
        c.put(
            9,
            1,
            FragKind::Video,
            Bytes::from(vec![1u8; 4096]),
            meta_v(0),
            true,
        );
        c.disk_cap_bytes = 6000;
        c.janitor(9, &[]);
        assert!(
            !orphan.join("5.m4s").exists(),
            "orphan dir footage ages out under the global cap"
        );
        assert!(root.join("9").join("1.m4s").exists());
    }

    #[test]
    fn remove_project_dir_drops_disk_and_index() {
        let root = test_root("remove-dir");
        let mut c = Fmp4Cache::open(root.clone(), 16);
        c.put(
            9,
            1,
            FragKind::Video,
            Bytes::from(vec![1u8; 64]),
            meta_v(0),
            true,
        );
        c.remove_project_dir(9);
        assert!(!root.join("9").exists());
        assert!(c.get(9, 1, FragKind::Video).is_none());
    }

    #[test]
    fn put_reports_janitor_due_after_the_byte_threshold() {
        let root = test_root("janitor-due");
        let mut c = Fmp4Cache::open(root.clone(), 1024);
        c.janitor_every_bytes = 100;
        assert!(!c.put(
            9,
            1,
            FragKind::Video,
            Bytes::from(vec![1u8; 40]),
            meta_v(0),
            true
        ));
        assert!(
            c.put(
                9,
                2,
                FragKind::Video,
                Bytes::from(vec![2u8; 70]),
                meta_v(0),
                true
            ),
            "40+70 crosses 100"
        );
        assert!(
            !c.put(
                9,
                3,
                FragKind::Video,
                Bytes::from(vec![3u8; 40]),
                meta_v(0),
                true
            ),
            "counter reset"
        );
        // un-persisted puts never trip the janitor
        assert!(!c.put(
            9,
            4,
            FragKind::Video,
            Bytes::from(vec![4u8; 500]),
            meta_v(0),
            false
        ));
    }

    #[test]
    fn cfg_hash_is_stable() {
        // Persisted in file names + the index — must never change across runs/versions.
        assert_eq!(cfg_hash(b""), "cbf29ce484222325");
        assert_eq!(cfg_hash(b"a"), cfg_hash(b"a"));
        assert_ne!(cfg_hash(b"configA"), cfg_hash(b"configB"));
    }
}
