//! One clock and publisher per pipe generation. No timer, resampler or audio encoder.
use super::{flv::Tag, ipc::AudioMode, recipe};
use crate::{
    rtmp::dvr::{self, DvrFeed, DvrPublisher, ReadError},
    stitcher::fmp4::stage,
};
use std::sync::Arc;
use ReadError::{Gap, InvalidMedia, Limit};

pub(crate) const ASC: &[u8] = &[0xaf, 0, 0x11, 0x90];
// FLV AAC raw prefix, then one 1024-sample silent AAC-LC stereo access unit.
pub(crate) const AU: &[u8] = &[0xaf, 1, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];

struct Clock {
    anchor: u64,
    video: u64,
    idr: u64,
    frames: u64,
    k: u64,
}

impl Clock {
    fn advance(&mut self, dts: u32, key: bool, diagnostic: bool) -> Result<(), ReadError> {
        let delta = u64::from(dts.wrapping_sub(self.video as u32));
        // Allow the private measurement feed to seal bad timing, but never
        // advance the silent clock past the DVR's two-second pending limit.
        let cadence = if diagnostic {
            1..=2000
        } else {
            recipe::FRAME_MS
        };
        let max_gop = if diagnostic { 2000 } else { recipe::MAX_GOP_MS };
        if !cadence.contains(&delta) {
            return Err(Gap);
        }
        let video = self.video.checked_add(delta).ok_or(Limit)?;
        let span = video - self.idr;
        if span > max_gop
            || (key
                && !diagnostic
                && (span < recipe::MIN_GOP_MS || !recipe::steady_rate(self.frames, span)))
        {
            return Err(Gap);
        }
        self.video = video;
        if key {
            self.idr = self.video;
            self.frames = 0;
        }
        self.frames += 1;
        Ok(())
    }
    fn due(&mut self, tx: &mut DvrPublisher) -> Result<(), ReadError> {
        loop {
            // round(k * 1024 * 1000 / 48000), independent of pipe chunking and wall time
            let offset = self
                .k
                .checked_mul(64)
                .and_then(|n| n.checked_add(1))
                .ok_or(Limit)?
                / 3;
            let a = self.anchor.checked_add(offset).ok_or(Limit)?;
            if a > self.video {
                return Ok(());
            }
            tx.packet(false, a as u32, AU)?;
            self.k += 1;
        }
    }
}

pub(crate) struct SilenceInjector {
    feed: Arc<DvrFeed>,
    tx: DvrPublisher,
    generation: u64,
    config: Option<dvr::AvcConfig>,
    clock: Option<Clock>,
}
impl SilenceInjector {
    pub fn new(feed: Arc<DvrFeed>, audio: AudioMode) -> Result<Self, ReadError> {
        if audio != AudioMode::SilentSynthetic {
            return Err(InvalidMedia);
        }
        let tx = feed.publish_with_audio(dvr::AudioOrigin::SyntheticSilence)?;
        let generation = feed.view()?.generation();
        Ok(Self {
            feed,
            tx,
            generation,
            config: None,
            clock: None,
        })
    }
    pub fn packet(&mut self, tag: Tag<'_>) -> Result<(), ReadError> {
        self.inject(tag, false)
    }
    /// Evidence before a packet that might exceed even the diagnostic bounds.
    pub(super) fn pending_timing(&self, dts: u32) -> Option<(u32, u32)> {
        let clock = self.clock.as_ref()?;
        Some((
            dts.wrapping_sub(clock.video as u32),
            dts.wrapping_sub(clock.idr as u32),
        ))
    }
    pub(super) fn diagnostic_packet(&mut self, tag: Tag<'_>) -> Result<(), ReadError> {
        self.inject(tag, true)
    }
    fn inject(&mut self, tag: Tag<'_>, diagnostic: bool) -> Result<(), ReadError> {
        if !tag.video {
            return Err(InvalidMedia);
        }
        if tag.data.get(1) == Some(&0) {
            self.config = Some(dvr::avc_config(tag.data).ok_or(InvalidMedia)?);
            stage::init(stage::Track::Video, tag.data, ASC)?;
            self.tx.packet(true, tag.dts, tag.data)?;
            self.tx.packet(false, tag.dts, ASC)?;
        } else {
            let key = dvr::avc_sample(tag.data, self.config.as_ref().ok_or(InvalidMedia)?)?;
            if let Some(clock) = &mut self.clock {
                clock.advance(tag.dts, key, diagnostic)?;
            } else if !key {
                return Ok(());
            } else {
                let anchor = tag.dts.into();
                self.clock = Some(Clock {
                    anchor,
                    video: anchor,
                    idr: anchor,
                    frames: 1,
                    k: 0,
                });
            }
            self.tx.packet(true, tag.dts, tag.data)?;
            let clock = self.clock.as_mut().ok_or(Gap)?;
            // DvrPublisher may discard a packet and rotate instead of returning an error.
            {
                let view = self.feed.view()?;
                if view.generation() != self.generation
                    || view.edge().map(|e| e.0) != Some(clock.video)
                {
                    return Err(Gap);
                }
            }
            clock.due(&mut self.tx)?;
        }
        // Abandon the entire pipe on reset/discontinuity. A new publisher has a new anchor.
        if self.feed.view()?.generation() != self.generation {
            return Err(Gap);
        }
        Ok(())
    }
}
