//! Platform-neutral monitor-follow controller, sensor ingress, and OBS scene actuator.
//!
//! Stage 2.5 keeps native platform adapters outside this module. Future adapters receive only the
//! narrow sensor ingress handle; policy, geometry classification, time, and OBS authority remain
//! owned by RetakeForge.

pub mod controller;
pub(crate) mod kwin_protocol;
pub(crate) mod obs_adapter;
pub mod scene_actuator;
pub(crate) mod sensor_ingress;
pub(crate) mod topology;

// Tauri's command registration macro resolves hidden command symbols through this module path,
// so the actuator commands must remain re-exported together rather than as a narrowed item list.
pub use scene_actuator::*;

#[cfg(test)]
mod tests;
