//! Practice-safe Maintenance Interlock (P07, P08, P09).
//!
//! Refuses update staging or installation whenever live ingest, recording,
//! Live Delay, Direct Capture, or mirrored Room TV display is active.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterlockBlocker {
    RtmpIngestLive,
    CreatorRecordingActive,
    DelayLoopActive,
    DirectCaptureActive,
    LiveDelayPlaybackActive,
    CaptureHoldActive,
    MirroredRoomTv,
}

impl InterlockBlocker {
    pub fn label(self) -> &'static str {
        match self {
            Self::RtmpIngestLive => "RTMP stream is live",
            Self::CreatorRecordingActive => "Studio recording is active",
            Self::DelayLoopActive => "Delay Loop session is active",
            Self::DirectCaptureActive => "Direct camera capture is active",
            Self::LiveDelayPlaybackActive => "Live Delay playback is active",
            Self::CaptureHoldActive => "Capture safety hold is active",
            Self::MirroredRoomTv => "Mirrored Room TV display cannot run updates",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterlockSnapshot {
    pub rtmp_ingest_live: bool,
    pub creator_recording_active: bool,
    pub delay_loop_active: bool,
    pub direct_capture_active: bool,
    pub live_delay_playback_active: bool,
    pub capture_hold_active: bool,
    pub mirrored_room_tv: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterlockStatus {
    pub safe: bool,
    pub blockers: Vec<InterlockBlocker>,
    pub blocker_labels: Vec<String>,
}

impl InterlockSnapshot {
    pub fn blockers(&self) -> Vec<InterlockBlocker> {
        let mut out = Vec::new();
        if self.mirrored_room_tv {
            out.push(InterlockBlocker::MirroredRoomTv);
        }
        if self.rtmp_ingest_live {
            out.push(InterlockBlocker::RtmpIngestLive);
        }
        if self.creator_recording_active {
            out.push(InterlockBlocker::CreatorRecordingActive);
        }
        if self.delay_loop_active {
            out.push(InterlockBlocker::DelayLoopActive);
        }
        if self.direct_capture_active {
            out.push(InterlockBlocker::DirectCaptureActive);
        }
        if self.live_delay_playback_active {
            out.push(InterlockBlocker::LiveDelayPlaybackActive);
        }
        if self.capture_hold_active {
            out.push(InterlockBlocker::CaptureHoldActive);
        }
        out
    }

    pub fn status(&self) -> InterlockStatus {
        let blockers = self.blockers();
        let blocker_labels = blockers.iter().map(|b| b.label().to_string()).collect();
        InterlockStatus {
            safe: blockers.is_empty(),
            blockers,
            blocker_labels,
        }
    }

    pub fn check_maintenance_safe(&self) -> Result<(), Vec<InterlockBlocker>> {
        let blockers = self.blockers();
        if blockers.is_empty() {
            Ok(())
        } else {
            Err(blockers)
        }
    }
}
