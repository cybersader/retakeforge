//! Playback-only controls. No capture commands, ingest handles or recording
//! state cross this boundary. Freezing the display must leave the ring growing.
use super::{ExtraFields, DEFAULT_DELAY_MS, MAX_DELAY_MS};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum RemoteAction {
    InstantReplay { back_ms: u64 },
    ToggleFreeze,
    CycleSlowMo,
    StepFrame { delta: i32 },
    AdjustDelayMs { delta_ms: i64 },
    ResumeDelayLoop,
    MarkDive,
    ToggleKiosk,
}

/// Persist the complete action object, but only pass the typed command to the
/// reducer. Unknown options are data, never additional playback instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "serde_json::Value")]
pub struct BoundAction {
    #[serde(flatten)]
    command: RemoteAction,
    #[serde(flatten)]
    extra: ExtraFields,
}

impl BoundAction {
    pub fn command(&self) -> RemoteAction {
        self.command
    }
}

impl From<RemoteAction> for BoundAction {
    fn from(command: RemoteAction) -> Self {
        Self {
            command,
            extra: ExtraFields::new(),
        }
    }
}

impl TryFrom<serde_json::Value> for BoundAction {
    type Error = serde_json::Error;

    fn try_from(raw: serde_json::Value) -> Result<Self, Self::Error> {
        let command = RemoteAction::deserialize(&raw)?;
        // Derive the known keys from this variant's actual wire representation
        // rather than duplicating its field names or dropping another variant's options.
        let known = serde_json::to_value(command)?;
        let mut extra = ExtraFields::deserialize(raw)?;
        extra.retain(|key, _| known.get(key).is_none());
        Ok(Self { command, extra })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputSource {
    Keyboard,
    #[serde(rename = "flirc-tivo-remote")]
    FlircTiVoRemote,
    UsbFootPedal,
    WebRemote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputBinding {
    pub source: InputSource,
    /// Source-local button name. Device adapters normalize physical events first.
    pub button: String,
    pub action: BoundAction,
    #[serde(flatten)]
    pub extra: ExtraFields,
}

pub fn default_coach_bindings() -> Vec<InputBinding> {
    use InputSource::*;
    use RemoteAction::*;
    let replay = InstantReplay { back_ms: 8_000 };
    [
        (FlircTiVoRemote, "Replay", replay),
        (FlircTiVoRemote, "Pause", ToggleFreeze),
        (FlircTiVoRemote, "Slow", CycleSlowMo),
        (FlircTiVoRemote, "Back", StepFrame { delta: -1 }),
        (FlircTiVoRemote, "Forward", StepFrame { delta: 1 }),
        (FlircTiVoRemote, "LiveTV", ResumeDelayLoop),
        (FlircTiVoRemote, "ThumbsUp", MarkDive),
        (UsbFootPedal, "Left", replay),
        (UsbFootPedal, "Center", ToggleFreeze),
        (UsbFootPedal, "Right", ResumeDelayLoop),
        (Keyboard, "Space", ToggleFreeze),
        (Keyboard, "KeyR", replay),
        (Keyboard, "KeyS", CycleSlowMo),
        (Keyboard, "ArrowLeft", StepFrame { delta: -1 }),
        (Keyboard, "ArrowRight", StepFrame { delta: 1 }),
        (Keyboard, "ArrowUp", AdjustDelayMs { delta_ms: 1_000 }),
        (Keyboard, "ArrowDown", AdjustDelayMs { delta_ms: -1_000 }),
        (Keyboard, "Enter", ResumeDelayLoop),
        (Keyboard, "KeyM", MarkDive),
        (Keyboard, "KeyK", ToggleKiosk),
    ]
    .into_iter()
    .map(|(source, button, action)| InputBinding {
        source,
        button: button.into(),
        action: action.into(),
        extra: ExtraFields::new(),
    })
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaySpeed {
    Normal,
    Half,
    Quarter,
}

impl ReplaySpeed {
    pub fn rate(self) -> f32 {
        match self {
            Self::Normal => 1.0,
            Self::Half => 0.5,
            Self::Quarter => 0.25,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Normal => Self::Half,
            Self::Half => Self::Quarter,
            Self::Quarter => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayMode {
    DelayLoop,
    Review { frozen: bool, speed: ReplaySpeed },
}

/// A single snapshot from the player, not an accumulated estimate. Both ages
/// are measured back from live, within the current continuous stream epoch.
#[derive(Debug, Clone, Copy)]
pub struct ReplayWindow {
    pub displayed_delay_ms: u64,
    pub available_history_ms: u64,
}

/// One-shot work for the player, separate from persistent transport state.
/// The decoder owns frame boundaries; never convert steps to a guessed FPS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum ReplayEffect {
    None,
    SeekBehindLive { delay_ms: u64 },
    StepFrame { delta: i32 },
    MarkDive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayTransportState {
    delay_ms: u64,
    pub mode: ReplayMode,
    pub kiosk: bool,
}

impl Default for ReplayTransportState {
    fn default() -> Self {
        Self::new(DEFAULT_DELAY_MS)
    }
}

impl ReplayTransportState {
    pub fn new(delay_ms: u64) -> Self {
        Self {
            delay_ms: delay_ms.min(MAX_DELAY_MS),
            mode: ReplayMode::DelayLoop,
            kiosk: true,
        }
    }

    pub fn delay_ms(&self) -> u64 {
        self.delay_ms
    }

    /// Pure transition. Review detaches from delay correction until an explicit
    /// resume. Changing the configured delay never seeks a frozen review frame.
    pub fn apply_action(&mut self, action: RemoteAction, window: ReplayWindow) -> ReplayEffect {
        use RemoteAction::*;
        let (frozen, speed) = match self.mode {
            ReplayMode::DelayLoop => (false, ReplaySpeed::Normal),
            ReplayMode::Review { frozen, speed } => (frozen, speed),
        };
        match action {
            InstantReplay { back_ms } => {
                // Never jump forward when the frozen frame has already aged out.
                let target = window
                    .displayed_delay_ms
                    .saturating_add(back_ms)
                    .min(window.available_history_ms);
                if target > window.displayed_delay_ms {
                    self.mode = ReplayMode::Review {
                        frozen: false,
                        speed: ReplaySpeed::Normal,
                    };
                    return ReplayEffect::SeekBehindLive { delay_ms: target };
                }
            }
            ToggleFreeze => {
                self.mode = ReplayMode::Review {
                    frozen: !frozen,
                    speed,
                }
            }
            CycleSlowMo => {
                self.mode = ReplayMode::Review {
                    frozen: false,
                    speed: speed.next(),
                }
            }
            StepFrame { delta } if delta != 0 => {
                self.mode = ReplayMode::Review {
                    frozen: true,
                    speed,
                };
                return ReplayEffect::StepFrame { delta };
            }
            StepFrame { .. } => {}
            AdjustDelayMs { delta_ms } => {
                self.delay_ms = self
                    .delay_ms
                    .saturating_add_signed(delta_ms)
                    .min(MAX_DELAY_MS);
            }
            ResumeDelayLoop => self.mode = ReplayMode::DelayLoop,
            MarkDive => return ReplayEffect::MarkDive,
            ToggleKiosk => self.kiosk = !self.kiosk,
        }
        ReplayEffect::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RemoteAction::*;

    const WINDOW: ReplayWindow = ReplayWindow {
        displayed_delay_ms: 12_000,
        available_history_ms: 25_000,
    };

    fn press(source: InputSource, button: &str) -> RemoteAction {
        default_coach_bindings()
            .into_iter()
            .find(|b| b.source == source && b.button == button)
            .unwrap()
            .action
            .command()
    }

    #[test]
    fn every_bound_action_preserves_additions_without_accepting_unknown_commands() {
        for binding in default_coach_bindings() {
            let mut raw = serde_json::to_value(binding.action.command()).unwrap();
            raw["future"] = serde_json::json!({"options": [true, null]});
            let loaded: BoundAction = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(loaded.command(), binding.action.command());
            let saved = serde_json::to_string(&loaded).unwrap();
            assert_eq!(saved.matches("\"type\":").count(), 1);
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&saved).unwrap(),
                raw
            );
        }
        assert!(serde_json::from_str::<BoundAction>(r#"{"type":"capture.pause"}"#).is_err());
    }

    #[test]
    fn tivo_replay_then_pedal_freeze_step_and_resume() {
        use InputSource::*;
        let mut state = ReplayTransportState::default();
        let replay = press(FlircTiVoRemote, "Replay");
        assert_eq!(replay, press(UsbFootPedal, "Left"));
        assert_eq!(
            state.apply_action(replay, WINDOW),
            ReplayEffect::SeekBehindLive { delay_ms: 20_000 }
        );
        assert_eq!(
            state.mode,
            ReplayMode::Review {
                frozen: false,
                speed: ReplaySpeed::Normal
            }
        );
        assert_eq!(
            state.apply_action(press(UsbFootPedal, "Center"), WINDOW),
            ReplayEffect::None
        );
        assert_eq!(
            state.mode,
            ReplayMode::Review {
                frozen: true,
                speed: ReplaySpeed::Normal
            }
        );
        assert_eq!(
            state.apply_action(press(FlircTiVoRemote, "Back"), WINDOW),
            ReplayEffect::StepFrame { delta: -1 }
        );
        assert_eq!(
            state.apply_action(press(UsbFootPedal, "Right"), WINDOW),
            ReplayEffect::None
        );
        assert_eq!(state, ReplayTransportState::default());
    }

    #[test]
    fn seeks_use_the_displayed_frame_and_stop_at_the_epoch_boundary() {
        let mut state = ReplayTransportState::default();
        let replay = InstantReplay { back_ms: u64::MAX };
        let window = ReplayWindow {
            displayed_delay_ms: 20_000,
            ..WINDOW
        };
        assert_eq!(
            state.apply_action(replay, window),
            ReplayEffect::SeekBehindLive { delay_ms: 25_000 }
        );
        assert_eq!(state.delay_ms(), 12_000);
        assert_eq!(state.apply_action(ToggleFreeze, window), ReplayEffect::None);
        let frozen = state;
        for history in [0, 10_000, 20_000] {
            assert_eq!(
                state.apply_action(
                    replay,
                    ReplayWindow {
                        available_history_ms: history,
                        ..window
                    }
                ),
                ReplayEffect::None
            );
            assert_eq!(state, frozen);
        }
    }

    #[test]
    fn repeated_replay_uses_fresh_player_position_not_the_default_delay() {
        let mut state = ReplayTransportState::default();
        let replay = InstantReplay { back_ms: 8_000 };
        for (displayed_delay_ms, expected) in [(12_000, 20_000), (16_000, 24_000), (24_000, 25_000)]
        {
            let window = ReplayWindow {
                displayed_delay_ms,
                ..WINDOW
            };
            assert_eq!(
                state.apply_action(replay, window),
                ReplayEffect::SeekBehindLive { delay_ms: expected }
            );
        }
        assert_eq!(state.delay_ms(), 12_000);
    }

    #[test]
    fn slow_motion_is_discrete_and_survives_freeze_and_step() {
        let mut state = ReplayTransportState::default();
        for rate in [0.5, 0.25, 1.0, 0.5] {
            assert_eq!(state.apply_action(CycleSlowMo, WINDOW), ReplayEffect::None);
            let ReplayMode::Review {
                frozen: false,
                speed,
            } = state.mode
            else {
                panic!("Expected playback")
            };
            assert_eq!(speed.rate(), rate);
            assert_eq!(
                state.apply_action(StepFrame { delta: 1 }, WINDOW),
                ReplayEffect::StepFrame { delta: 1 }
            );
            assert_eq!(
                state.mode,
                ReplayMode::Review {
                    frozen: true,
                    speed
                }
            );
            assert_eq!(state.apply_action(ToggleFreeze, WINDOW), ReplayEffect::None);
            assert_eq!(
                state.mode,
                ReplayMode::Review {
                    frozen: false,
                    speed
                }
            );
        }
        assert_eq!(
            state.apply_action(ResumeDelayLoop, WINDOW),
            ReplayEffect::None
        );
        assert_eq!(state, ReplayTransportState::default());
    }

    #[test]
    fn delay_adjustment_saturates_and_never_restarts_review() {
        let mut state = ReplayTransportState::new(u64::MAX);
        assert_eq!(state.delay_ms(), MAX_DELAY_MS);
        assert_eq!(state.apply_action(ToggleFreeze, WINDOW), ReplayEffect::None);
        let frozen = state.mode;
        for (delta_ms, expected) in [(i64::MIN, 0), (750, 750), (i64::MAX, MAX_DELAY_MS)] {
            assert_eq!(
                state.apply_action(AdjustDelayMs { delta_ms }, WINDOW),
                ReplayEffect::None
            );
            assert_eq!(state.delay_ms(), expected);
            assert_eq!(state.mode, frozen);
        }
    }

    #[test]
    fn marking_and_kiosk_do_not_steer_playback_and_capture_pause_is_not_a_remote_action() {
        let mut state = ReplayTransportState::default();
        assert_eq!(state.apply_action(MarkDive, WINDOW), ReplayEffect::MarkDive);
        assert_eq!(state.apply_action(ToggleKiosk, WINDOW), ReplayEffect::None);
        assert_eq!(
            state,
            ReplayTransportState {
                kiosk: false,
                ..Default::default()
            }
        );
        assert_eq!(press(InputSource::FlircTiVoRemote, "Pause"), ToggleFreeze);
        assert_eq!(press(InputSource::Keyboard, "Space"), ToggleFreeze);
        assert!(serde_json::from_str::<RemoteAction>(r#"{"type":"capture.pause"}"#).is_err());
    }
}
