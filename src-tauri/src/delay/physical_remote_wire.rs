use crate::global_shortcuts::GlobalBindResult;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PhysicalRemoteSource {
    GlobalShortcut,
}

// Empty struct variants make serde reject extra fields on parameterless actions too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PhysicalRemoteAction {
    TogglePause {},
    Play {},
    Pause {},
    #[serde(rename = "rewind_10s")]
    Rewind10s {},
    Scrub {
        delta_ms: i32,
    },
    JumpOldest {},
    ReturnLive {},
    SetFrames {
        open: bool,
    },
    CycleSpeed {},
    Save {},
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalRemoteEvent {
    pub seq: u64,
    pub source: PhysicalRemoteSource,
    pub action: PhysicalRemoteAction,
    pub repeat: bool,
    pub monotonic_ms: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalRemoteGlobalBinding {
    pub action: PhysicalRemoteAction,
    pub accelerator: String,
    pub label: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalRemoteGlobalPreference {
    pub enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalRemoteGlobalRequest {
    pub enabled: bool,
    /// Restore and teardown change live bindings without changing the user's choice.
    pub persist: Option<bool>,
    pub bindings: Option<Vec<PhysicalRemoteGlobalBinding>>,
}

#[derive(Debug, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalRemoteGlobalReply {
    pub enabled: bool,
    pub backend: String,
    pub configurable: bool,
    pub results: Vec<GlobalBindResult>,
    /// False if the choice could not be stored for the next start.
    pub saved: bool,
}

pub fn is_allowed_global_remote_accelerator(key: &str) -> bool {
    matches!(
        key,
        "MediaPlayPause"
            | "MediaPlay"
            | "MediaPause"
            | "MediaRewind"
            | "MediaFastForward"
            | "MediaRecord"
            | "F13"
            | "F14"
            | "F15"
            | "F16"
            | "F17"
            | "F18"
            | "F19"
            | "F20"
            | "F21"
            | "F22"
            | "F23"
            | "F24"
    )
}

pub fn default_global_remote_bindings() -> Vec<PhysicalRemoteGlobalBinding> {
    use PhysicalRemoteAction::*;
    [
        (["MediaRecord", "F13"], Save {}, "Save"),
        (["MediaPlayPause", "F14"], TogglePause {}, "Play or pause"),
        (["MediaRewind", "F15"], Rewind10s {}, "Rewind 10 seconds"),
        (["MediaFastForward", "F16"], CycleSpeed {}, "Cycle speed"),
    ]
    .into_iter()
    .flat_map(|(keys, action, name)| {
        keys.into_iter()
            .map(move |key| PhysicalRemoteGlobalBinding {
                action,
                accelerator: key.into(),
                label: Some(format!("Room TV: {name} ({key})")),
            })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, to_value};

    #[test]
    fn accepts_only_public_actions_and_exact_fields() {
        for action in [
            json!({"kind":"capture.pause"}),
            json!({"kind":"review_step"}),
            json!({"kind":"save", "path":"private"}),
            json!({"kind":"scrub", "delta_ms":1,"extra":true}),
            json!({"kind":"set_frames","open":1}),
            json!({"kind":"scrub","delta_ms":2147483648_i64}),
        ] {
            assert!(from_value::<PhysicalRemoteAction>(action).is_err());
        }
        let mut event = json!({"seq":1,"source":"global_shortcut","action":{"kind":"rewind_10s"},"repeat":false,"monotonic_ms":10});
        let parsed: PhysicalRemoteEvent = from_value(event.clone()).unwrap();
        assert_eq!(to_value(parsed).unwrap(), event);
        event["extra"] = json!(null);
        assert!(from_value::<PhysicalRemoteEvent>(event).is_err());
        assert!(from_value::<PhysicalRemoteSource>(json!("studio")).is_err());
        for request in [
            json!({"enabled":true,"id":"capture.pause"}),
            json!({"enabled":true,"bindings":[{"action":{"kind":"save"},"accelerator":"F13","id":"capture.pause"}]}),
        ] {
            assert!(from_value::<PhysicalRemoteGlobalRequest>(request).is_err());
        }
    }

    #[test]
    fn only_dedicated_keys_can_be_owned() {
        for key in [
            "MediaPlayPause",
            "MediaPlay",
            "MediaPause",
            "MediaRewind",
            "MediaFastForward",
            "MediaRecord",
        ] {
            assert!(is_allowed_global_remote_accelerator(key));
        }
        for n in 13..=24 {
            assert!(is_allowed_global_remote_accelerator(&format!("F{n}")));
        }
        for key in [
            "ArrowLeft",
            "Enter",
            "Space",
            "Backspace",
            "Escape",
            "KeyS",
            "S",
            "J",
            "V",
            "Super",
            "Ctrl+Shift",
            "Ctrl+S",
            "F12",
            "F25",
            "F013",
            "F13+S",
            "",
        ] {
            assert!(!is_allowed_global_remote_accelerator(key), "{key}");
        }
    }

    #[test]
    fn default_pairs_share_four_public_actions() {
        let bindings = default_global_remote_bindings();
        assert_eq!(bindings.len(), 8);
        for (pair, expected) in
            bindings
                .chunks_exact(2)
                .zip(["save", "toggle_pause", "rewind_10s", "cycle_speed"])
        {
            for binding in pair {
                assert!(is_allowed_global_remote_accelerator(&binding.accelerator));
                assert_eq!(to_value(binding.action).unwrap(), json!({"kind":expected}));
            }
        }
    }
}
