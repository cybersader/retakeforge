use crate::obs_automation::monitor_follow::controller::{LogicalRect, TopologyRevision};
use crate::obs_automation::monitor_follow::sensor_ingress::SensorIngress;
use crate::obs_automation::monitor_follow::topology::CanonicalOutput;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KwinHandshakeState {
    Disconnected,
    Connected,
    Stale,
    Incompatible,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KwinOutputStatus {
    pub key: String,
    pub label: String,
    pub logical_bounds: LogicalRect,
    pub device_pixel_ratio: f64,
}

impl From<&CanonicalOutput> for KwinOutputStatus {
    fn from(output: &CanonicalOutput) -> Self {
        Self {
            key: output.key.0.clone(),
            label: output.label.clone(),
            logical_bounds: output.logical_bounds,
            device_pixel_ratio: output.device_pixel_ratio,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KwinSensorStatus {
    pub supported_session: bool,
    pub session_detail: String,
    pub required_tools_available: bool,
    pub package_installed: bool,
    pub package_enabled: bool,
    pub package_loaded: bool,
    pub handshake: KwinHandshakeState,
    pub protocol_version: u32,
    pub topology_fingerprint: Option<String>,
    pub topology_revision: Option<TopologyRevision>,
    pub outputs: Vec<KwinOutputStatus>,
    pub error: Option<String>,
}

impl KwinSensorStatus {
    fn unsupported() -> Self {
        Self {
            supported_session: false,
            session_detail: "The KWin sensor requires KDE Plasma 6 on native Wayland.".to_string(),
            required_tools_available: false,
            package_installed: false,
            package_enabled: false,
            package_loaded: false,
            handshake: KwinHandshakeState::Disconnected,
            protocol_version:
                crate::obs_automation::monitor_follow::kwin_protocol::KWIN_SENSOR_PROTOCOL_VERSION,
            topology_fingerprint: None,
            topology_revision: None,
            outputs: Vec::new(),
            error: None,
        }
    }
}

pub struct KwinSensorService {
    status_tx: watch::Sender<KwinSensorStatus>,
    status_rx: Mutex<watch::Receiver<KwinSensorStatus>>,
    #[cfg(target_os = "linux")]
    runtime: Mutex<Option<linux::KwinRuntime>>,
    #[cfg(target_os = "linux")]
    package_manager: Mutex<Option<linux::KwinPackageManager>>,
}

impl Default for KwinSensorService {
    fn default() -> Self {
        Self::new()
    }
}

impl KwinSensorService {
    pub fn new() -> Self {
        let (status_tx, status_rx) = watch::channel(KwinSensorStatus::unsupported());
        Self {
            status_tx,
            status_rx: Mutex::new(status_rx),
            #[cfg(target_os = "linux")]
            runtime: Mutex::new(None),
            #[cfg(target_os = "linux")]
            package_manager: Mutex::new(None),
        }
    }

    pub fn status(&self) -> KwinSensorStatus {
        self.status_rx
            .lock()
            .map(|receiver| receiver.borrow().clone())
            .unwrap_or_else(|_| KwinSensorStatus::unsupported())
    }

    pub fn subscribe(&self) -> watch::Receiver<KwinSensorStatus> {
        self.status_tx.subscribe()
    }

    pub(crate) fn start(&self, ingress: SensorIngress, package_dir: PathBuf) {
        #[cfg(target_os = "linux")]
        {
            if !linux::supported_session() {
                let _ = self.status_tx.send(KwinSensorStatus::unsupported());
                return;
            }
            let manager = linux::KwinPackageManager::production(package_dir);
            if let Ok(mut slot) = self.package_manager.lock() {
                *slot = Some(manager.clone());
            }
            let status_tx = self.status_tx.clone();
            let Ok(mut runtime) = self.runtime.lock() else {
                return;
            };
            if runtime.is_some() {
                return;
            }
            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let (invalidate_tx, invalidate_rx) = tokio::sync::mpsc::channel(4);
            let join = tauri::async_runtime::spawn(linux::run_service(
                ingress,
                manager,
                status_tx,
                shutdown_rx,
                invalidate_rx,
            ));
            *runtime = Some(linux::KwinRuntime {
                shutdown_tx,
                invalidate_tx,
                join,
            });
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = ingress;
            let _ = package_dir;
        }
    }

    pub async fn refresh_status(&self) -> KwinSensorStatus {
        #[cfg(target_os = "linux")]
        {
            let manager = self
                .package_manager
                .lock()
                .ok()
                .and_then(|slot| slot.clone());
            if let Some(manager) = manager {
                let package = tauri::async_runtime::spawn_blocking(move || manager.inspect())
                    .await
                    .ok()
                    .and_then(Result::ok);
                if let Some(package) = package {
                    self.status_tx.send_modify(|status| {
                        status.supported_session = true;
                        status.session_detail =
                            "KDE Plasma 6 native Wayland is supported.".to_string();
                        status.required_tools_available = package.tools_available;
                        status.package_installed = package.installed;
                        status.package_enabled = package.enabled;
                        status.package_loaded = package.loaded;
                        status.error = package.error;
                    });
                }
            }
        }
        self.status()
    }

    pub async fn setup_package(&self) -> Result<KwinSensorStatus, String> {
        #[cfg(target_os = "linux")]
        {
            let manager = self.manager()?;
            tauri::async_runtime::spawn_blocking(move || manager.setup())
                .await
                .map_err(|_| "KWin sensor setup task stopped unexpectedly.".to_string())??;
            return Ok(self.refresh_status().await);
        }
        #[cfg(not(target_os = "linux"))]
        Err("The KWin sensor is available only on KDE Plasma 6 Wayland.".to_string())
    }

    pub async fn disable_package(&self) -> Result<KwinSensorStatus, String> {
        #[cfg(target_os = "linux")]
        {
            self.invalidate_runtime().await;
            let manager = self.manager()?;
            tauri::async_runtime::spawn_blocking(move || manager.disable())
                .await
                .map_err(|_| "KWin sensor disable task stopped unexpectedly.".to_string())??;
            return Ok(self.refresh_status().await);
        }
        #[cfg(not(target_os = "linux"))]
        Err("The KWin sensor is available only on KDE Plasma 6 Wayland.".to_string())
    }

    pub async fn remove_package(&self) -> Result<KwinSensorStatus, String> {
        #[cfg(target_os = "linux")]
        {
            self.invalidate_runtime().await;
            let manager = self.manager()?;
            tauri::async_runtime::spawn_blocking(move || manager.remove())
                .await
                .map_err(|_| "KWin sensor removal task stopped unexpectedly.".to_string())??;
            return Ok(self.refresh_status().await);
        }
        #[cfg(not(target_os = "linux"))]
        Err("The KWin sensor is available only on KDE Plasma 6 Wayland.".to_string())
    }

    #[cfg(target_os = "linux")]
    async fn invalidate_runtime(&self) {
        let sender = self
            .runtime
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|runtime| runtime.invalidate_tx.clone()));
        if let Some(sender) = sender {
            let _ = sender.send(()).await;
        }
    }

    #[cfg(target_os = "linux")]
    fn manager(&self) -> Result<linux::KwinPackageManager, String> {
        self.package_manager
            .lock()
            .map_err(|_| "KWin sensor package state is unavailable.".to_string())?
            .clone()
            .ok_or_else(|| "The KWin sensor service is not available in this session.".to_string())
    }

    pub async fn shutdown(&self) {
        #[cfg(target_os = "linux")]
        {
            let runtime = self.runtime.lock().ok().and_then(|mut slot| slot.take());
            if let Some(runtime) = runtime {
                let _ = runtime.shutdown_tx.send(true);
                let _ = runtime.join.await;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorFollowBindingInput {
    pub output_key: String,
    pub scene_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSceneNameProposal {
    pub output_key: String,
    pub output_label: String,
    pub base_name: String,
    pub exact_name: String,
    pub collision_adjusted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSceneCreationPreview {
    pub topology_fingerprint: String,
    pub topology_revision: TopologyRevision,
    pub scene_collection_identity: String,
    pub creation_count: usize,
    pub proposals: Vec<MonitorSceneNameProposal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSceneCreationRequest {
    pub topology_fingerprint: String,
    pub topology_revision: TopologyRevision,
    pub scene_collection_identity: String,
    pub scene_names: Vec<String>,
}

fn propose_monitor_scene_names(
    outputs: &[KwinOutputStatus],
    existing_scene_names: &BTreeSet<String>,
) -> Vec<MonitorSceneNameProposal> {
    let mut occupied = existing_scene_names.clone();
    outputs
        .iter()
        .enumerate()
        .map(|(index, output)| {
            let base_name = format!("RetakeForge Monitor {}", index + 1);
            let exact_name = if occupied.insert(base_name.clone()) {
                base_name.clone()
            } else {
                let max_suffix = occupied.len().saturating_add(2);
                (2..=max_suffix)
                    .map(|suffix| format!("{base_name} ({suffix})"))
                    .find(|candidate| occupied.insert(candidate.clone()))
                    .expect("a bounded candidate set must contain a free scene name")
            };
            MonitorSceneNameProposal {
                output_key: output.key.clone(),
                output_label: output.label.clone(),
                collision_adjusted: exact_name != base_name,
                base_name,
                exact_name,
            }
        })
        .collect()
}

fn build_scene_creation_preview(
    sensor: &KwinSensorStatus,
    obs: Option<&crate::obs_automation::monitor_follow::scene_actuator::ObsSetupEvidence>,
) -> Option<MonitorSceneCreationPreview> {
    let (
        KwinHandshakeState::Connected,
        Some(topology_fingerprint),
        Some(topology_revision),
        Some(obs),
    ) = (
        sensor.handshake,
        sensor.topology_fingerprint.as_ref(),
        sensor.topology_revision,
        obs,
    )
    else {
        return None;
    };
    if sensor.outputs.is_empty() || obs.scene_names.len() >= sensor.outputs.len() {
        return None;
    }

    let existing = obs.scene_names.iter().cloned().collect::<BTreeSet<_>>();
    let proposals = propose_monitor_scene_names(&sensor.outputs, &existing);
    Some(MonitorSceneCreationPreview {
        topology_fingerprint: topology_fingerprint.clone(),
        topology_revision,
        scene_collection_identity: obs.scene_collection_identity.clone(),
        creation_count: proposals.len(),
        proposals,
    })
}

fn validate_scene_creation_request(
    sensor: &KwinSensorStatus,
    obs: Option<&crate::obs_automation::monitor_follow::scene_actuator::ObsSetupEvidence>,
    request: &MonitorSceneCreationRequest,
) -> Result<Vec<String>, String> {
    let preview = build_scene_creation_preview(sensor, obs).ok_or_else(|| {
        "Dedicated monitor scene assistance is not available for the current OBS and display state."
            .to_string()
    })?;
    let canonical_names = preview
        .proposals
        .iter()
        .map(|proposal| proposal.exact_name.clone())
        .collect::<Vec<_>>();
    if request.topology_fingerprint != preview.topology_fingerprint
        || request.topology_revision != preview.topology_revision
        || request.scene_collection_identity != preview.scene_collection_identity
        || request.scene_names != canonical_names
    {
        return Err(
            "The display topology or OBS scene inventory changed. Refresh the preview and try again."
                .to_string(),
        );
    }
    Ok(canonical_names)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorFollowSetupState {
    pub sensor: KwinSensorStatus,
    pub obs: Option<crate::obs_automation::monitor_follow::scene_actuator::ObsSetupEvidence>,
    pub scene_creation_preview: Option<MonitorSceneCreationPreview>,
    pub saved_topology_fingerprint: Option<String>,
    pub saved_bindings: Vec<crate::settings::MonitorFollowBindingPreference>,
    pub topology_verified: bool,
}

#[tauri::command]
pub async fn monitor_follow_setup_state(
    state: tauri::State<'_, crate::AppState>,
) -> Result<MonitorFollowSetupState, String> {
    let sensor = state.kwin_sensor.refresh_status().await;
    let obs = state.obs_automation.setup_evidence().await?;
    let snapshot = state.obs_automation.snapshot();
    let topology_verified = snapshot.controller.topology_authorized
        && sensor.topology_revision.is_some()
        && sensor.topology_revision == snapshot.controller.topology_revision;
    let scene_creation_preview = build_scene_creation_preview(&sensor, obs.as_ref());
    let (saved_topology_fingerprint, saved_bindings) = {
        let settings = state
            .settings
            .read()
            .map_err(|_| "Application settings are unavailable.".to_string())?;
        (
            settings.obs_automation.last_topology_fingerprint.clone(),
            settings.obs_automation.monitor_follow_bindings.clone(),
        )
    };
    Ok(MonitorFollowSetupState {
        sensor,
        obs,
        scene_creation_preview,
        saved_topology_fingerprint,
        saved_bindings,
        topology_verified,
    })
}

#[tauri::command]
pub async fn monitor_follow_create_scenes(
    state: tauri::State<'_, crate::AppState>,
    request: MonitorSceneCreationRequest,
) -> Result<crate::obs_automation::monitor_follow::scene_actuator::MonitorSceneCreationResult, String>
{
    let sensor = state.kwin_sensor.refresh_status().await;
    let obs = state.obs_automation.setup_evidence().await?;
    let scene_names = validate_scene_creation_request(&sensor, obs.as_ref(), &request)?;
    state
        .obs_automation
        .create_monitor_scenes(request.scene_collection_identity, scene_names)
        .await
}

#[derive(Debug)]
struct ValidatedBindings {
    request: crate::obs_automation::monitor_follow::scene_actuator::TopologyVerificationRequest,
    preferences: Vec<crate::settings::MonitorFollowBindingPreference>,
}

fn validate_binding_request(
    sensor: &KwinSensorStatus,
    topology_fingerprint: String,
    topology_revision: u64,
    bindings: Vec<MonitorFollowBindingInput>,
) -> Result<ValidatedBindings, String> {
    use crate::obs_automation::monitor_follow::scene_actuator::{
        TopologyVerificationOutput, TopologyVerificationRequest,
    };
    use std::collections::BTreeMap;

    if sensor.handshake != KwinHandshakeState::Connected {
        return Err("The KWin sensor does not have a current handshake.".to_string());
    }
    if sensor.topology_fingerprint.as_deref() != Some(topology_fingerprint.as_str())
        || sensor.topology_revision != Some(TopologyRevision(topology_revision))
    {
        return Err("The display topology changed. Review the outputs and try again.".to_string());
    }

    let mut mapped = BTreeMap::new();
    for binding in bindings {
        let output_key = binding.output_key.trim();
        let scene_name = binding.scene_name.trim();
        if output_key.is_empty() || scene_name.is_empty() {
            return Err("Map every detected output before verifying.".to_string());
        }
        if mapped
            .insert(output_key.to_string(), scene_name.to_string())
            .is_some()
        {
            return Err("Each detected output must have exactly one scene mapping.".to_string());
        }
    }
    if mapped.len() != sensor.outputs.len()
        || sensor
            .outputs
            .iter()
            .any(|output| !mapped.contains_key(&output.key))
        || mapped
            .keys()
            .any(|key| !sensor.outputs.iter().any(|output| &output.key == key))
    {
        return Err("Map every detected output exactly once before verifying.".to_string());
    }

    let outputs = sensor
        .outputs
        .iter()
        .map(|output| TopologyVerificationOutput {
            output_id: output.key.clone(),
            scene_name: mapped[&output.key].clone(),
            logical_bounds: output.logical_bounds,
        })
        .collect();
    let preferences = sensor
        .outputs
        .iter()
        .map(|output| crate::settings::MonitorFollowBindingPreference {
            output_key: output.key.clone(),
            scene_name: mapped[&output.key].clone(),
        })
        .collect();

    Ok(ValidatedBindings {
        request: TopologyVerificationRequest {
            fingerprint: topology_fingerprint,
            revision: TopologyRevision(topology_revision),
            outputs,
        },
        preferences,
    })
}

#[tauri::command]
pub async fn monitor_follow_verify_bindings(
    state: tauri::State<'_, crate::AppState>,
    topology_fingerprint: String,
    topology_revision: u64,
    bindings: Vec<MonitorFollowBindingInput>,
) -> Result<crate::obs_automation::monitor_follow::scene_actuator::MonitorFollowSnapshot, String> {
    let validated = validate_binding_request(
        &state.kwin_sensor.status(),
        topology_fingerprint,
        topology_revision,
        bindings,
    )?;
    let persisted_fingerprint = validated.request.fingerprint.clone();
    let snapshot = state
        .obs_automation
        .verify_topology(validated.request)
        .await?;

    let (previous_preferences, settings_snapshot) = {
        let mut settings = state
            .settings
            .write()
            .map_err(|_| "Application settings are unavailable.".to_string())?;
        let previous = settings.obs_automation.clone();
        settings.obs_automation.last_topology_fingerprint = Some(persisted_fingerprint);
        settings.obs_automation.monitor_follow_bindings = validated.preferences;
        (previous, settings.clone())
    };
    if let Err(error) = settings_snapshot.save(&state.data_dir) {
        if let Ok(mut settings) = state.settings.write() {
            settings.obs_automation = previous_preferences;
        }
        let _ = state.obs_automation.invalidate_topology().await;
        return Err(error);
    }
    Ok(snapshot)
}

#[tauri::command]
pub async fn monitor_follow_invalidate_bindings(
    state: tauri::State<'_, crate::AppState>,
) -> Result<(), String> {
    state.obs_automation.invalidate_topology().await
}

#[tauri::command]
pub async fn kwin_sensor_status(
    state: tauri::State<'_, crate::AppState>,
) -> Result<KwinSensorStatus, String> {
    Ok(state.kwin_sensor.refresh_status().await)
}

#[tauri::command]
pub async fn kwin_sensor_setup(
    state: tauri::State<'_, crate::AppState>,
) -> Result<KwinSensorStatus, String> {
    state.kwin_sensor.setup_package().await
}

#[tauri::command]
pub async fn kwin_sensor_disable(
    state: tauri::State<'_, crate::AppState>,
) -> Result<KwinSensorStatus, String> {
    state.kwin_sensor.disable_package().await
}

#[tauri::command]
pub async fn kwin_sensor_remove(
    state: tauri::State<'_, crate::AppState>,
) -> Result<KwinSensorStatus, String> {
    state.kwin_sensor.remove_package().await
}

impl Drop for KwinSensorService {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Ok(mut runtime) = self.runtime.lock() {
            if let Some(runtime) = runtime.take() {
                runtime.join.abort();
            }
        }
    }
}

#[cfg(test)]
mod binding_tests {
    use super::*;

    fn sensor() -> KwinSensorStatus {
        KwinSensorStatus {
            supported_session: true,
            session_detail: "supported".to_string(),
            required_tools_available: true,
            package_installed: true,
            package_enabled: true,
            package_loaded: true,
            handshake: KwinHandshakeState::Connected,
            protocol_version: 1,
            topology_fingerprint: Some("fingerprint-a".to_string()),
            topology_revision: Some(TopologyRevision(7)),
            outputs: vec![
                KwinOutputStatus {
                    key: "output-a".to_string(),
                    label: "Display A".to_string(),
                    logical_bounds: LogicalRect::new(0, 0, 100, 100).unwrap(),
                    device_pixel_ratio: 1.0,
                },
                KwinOutputStatus {
                    key: "output-b".to_string(),
                    label: "Display B".to_string(),
                    logical_bounds: LogicalRect::new(100, 0, 100, 100).unwrap(),
                    device_pixel_ratio: 1.0,
                },
            ],
            error: None,
        }
    }

    fn binding(output_key: &str, scene_name: &str) -> MonitorFollowBindingInput {
        MonitorFollowBindingInput {
            output_key: output_key.to_string(),
            scene_name: scene_name.to_string(),
        }
    }

    fn obs_evidence(
        scene_names: &[&str],
    ) -> crate::obs_automation::monitor_follow::scene_actuator::ObsSetupEvidence {
        crate::obs_automation::monitor_follow::scene_actuator::ObsSetupEvidence {
            scene_collection_identity: "Collection A".to_string(),
            scene_names: scene_names.iter().map(|name| (*name).to_string()).collect(),
        }
    }

    #[test]
    fn scene_creation_preview_requires_current_evidence_and_a_scene_shortfall() {
        let status = sensor();
        assert!(build_scene_creation_preview(&status, None).is_none());
        assert!(build_scene_creation_preview(
            &status,
            Some(&obs_evidence(&["Scene A", "Scene B"]))
        )
        .is_none());

        let preview = build_scene_creation_preview(&status, Some(&obs_evidence(&["Scene A"])))
            .expect("one scene for two outputs should offer dedicated-scene assistance");
        assert_eq!(preview.creation_count, status.outputs.len());
        assert_eq!(preview.proposals.len(), status.outputs.len());
        assert_eq!(preview.topology_revision, TopologyRevision(7));
        assert_eq!(preview.scene_collection_identity, "Collection A");
    }

    #[test]
    fn scene_name_proposals_are_deterministic_bounded_and_exact_case_sensitive() {
        let existing = [
            "RetakeForge Monitor 1",
            "RetakeForge Monitor 1 (2)",
            "retakeforge Monitor 2",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let proposals = propose_monitor_scene_names(&sensor().outputs, &existing);
        assert_eq!(
            proposals
                .iter()
                .map(|proposal| proposal.exact_name.as_str())
                .collect::<Vec<_>>(),
            vec!["RetakeForge Monitor 1 (3)", "RetakeForge Monitor 2"]
        );
        assert!(proposals[0].collision_adjusted);
        assert!(!proposals[1].collision_adjusted);
        assert_eq!(
            proposals
                .iter()
                .map(|proposal| proposal.exact_name.as_str())
                .collect::<BTreeSet<_>>()
                .len(),
            proposals.len()
        );
    }

    #[test]
    fn scene_creation_wire_shape_is_flat_camel_case() {
        let request = MonitorSceneCreationRequest {
            topology_fingerprint: "fingerprint-a".to_string(),
            topology_revision: TopologyRevision(7),
            scene_collection_identity: "Collection A".to_string(),
            scene_names: vec!["RetakeForge Monitor 1".to_string()],
        };
        let value = serde_json::to_value(request).unwrap();
        assert_eq!(value["topologyFingerprint"], "fingerprint-a");
        assert_eq!(value["topologyRevision"], 7);
        assert_eq!(value["sceneCollectionIdentity"], "Collection A");
        assert_eq!(value["sceneNames"][0], "RetakeForge Monitor 1");
    }

    #[test]
    fn scene_creation_request_must_match_the_current_backend_preview_exactly() {
        let status = sensor();
        let obs = obs_evidence(&["Scene A"]);
        let preview = build_scene_creation_preview(&status, Some(&obs)).unwrap();
        let mut request = MonitorSceneCreationRequest {
            topology_fingerprint: preview.topology_fingerprint.clone(),
            topology_revision: preview.topology_revision,
            scene_collection_identity: preview.scene_collection_identity.clone(),
            scene_names: preview
                .proposals
                .iter()
                .map(|proposal| proposal.exact_name.clone())
                .collect(),
        };
        assert_eq!(
            validate_scene_creation_request(&status, Some(&obs), &request).unwrap(),
            request.scene_names
        );

        request.scene_names.swap(0, 1);
        assert!(
            validate_scene_creation_request(&status, Some(&obs), &request)
                .unwrap_err()
                .contains("changed")
        );
        assert!(validate_scene_creation_request(&status, None, &request)
            .unwrap_err()
            .contains("not available"));
    }

    #[test]
    fn trusted_binding_validation_rejects_stale_or_incomplete_submissions() {
        let status = sensor();
        assert!(validate_binding_request(
            &status,
            "stale".to_string(),
            7,
            vec![
                binding("output-a", "Scene A"),
                binding("output-b", "Scene B")
            ],
        )
        .unwrap_err()
        .contains("topology changed"));
        assert!(validate_binding_request(
            &status,
            "fingerprint-a".to_string(),
            7,
            vec![binding("output-a", "Scene A")],
        )
        .unwrap_err()
        .contains("exactly once"));
        assert!(validate_binding_request(
            &status,
            "fingerprint-a".to_string(),
            7,
            vec![
                binding("output-a", "Scene A"),
                binding("output-a", "Scene B")
            ],
        )
        .unwrap_err()
        .contains("exactly one"));
    }

    #[test]
    fn trusted_binding_validation_uses_backend_output_geometry() {
        let status = sensor();
        let validated = validate_binding_request(
            &status,
            "fingerprint-a".to_string(),
            7,
            vec![
                binding("output-b", "Scene B"),
                binding("output-a", "Scene A"),
            ],
        )
        .unwrap();
        assert_eq!(validated.request.revision, TopologyRevision(7));
        assert_eq!(validated.request.outputs[0].output_id, "output-a");
        assert_eq!(
            validated.request.outputs[0].logical_bounds,
            status.outputs[0].logical_bounds
        );
        assert_eq!(validated.preferences[1].scene_name, "Scene B");
    }

    #[test]
    fn trusted_binding_validation_preserves_many_to_one_mappings() {
        let validated = validate_binding_request(
            &sensor(),
            "fingerprint-a".to_string(),
            7,
            vec![
                binding("output-a", "Shared Scene"),
                binding("output-b", "Shared Scene"),
            ],
        )
        .unwrap();
        assert!(validated
            .request
            .outputs
            .iter()
            .all(|output| output.scene_name == "Shared Scene"));
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::obs_automation::monitor_follow::controller::{
        LogicalPoint, ObservationSequence, SensorIdentity, SensorNonce, SensorSessionNonce,
        TopologyRevision, SENSOR_LEASE_TTL_MS,
    };
    use crate::obs_automation::monitor_follow::kwin_protocol::{
        KwinProtocolSession, ProtocolError, KWIN_SENSOR_PROTOCOL_VERSION,
    };
    use crate::obs_automation::monitor_follow::topology::{
        parse_report_json, TopologyTracker, VersionedTopology,
    };
    use serde::Serialize;
    use std::ffi::OsStr;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Mutex as AsyncMutex;
    use zbus::fdo::DBusProxy;
    use zbus::message::Header;
    use zbus::names::BusName;
    use zbus::{connection::Builder, Connection};

    const SERVICE_NAME: &str = "com.retakeforge.MonitorFollow";
    const OBJECT_PATH: &str = "/com/retakeforge/MonitorFollow";
    const KWIN_SERVICE: &str = "org.kde.KWin";
    const PACKAGE_ID: &str = "retakeforge-monitor-follow";
    const HEARTBEAT_INTERVAL_MS: u32 = 400;
    const STATUS_POLL_MS: u64 = 250;
    const LOAD_POLL_ATTEMPTS: usize = 30;
    const LOAD_POLL_DELAY_MS: u64 = 100;

    pub(super) struct KwinRuntime {
        pub shutdown_tx: watch::Sender<bool>,
        pub invalidate_tx: tokio::sync::mpsc::Sender<()>,
        pub join: tauri::async_runtime::JoinHandle<()>,
    }

    struct ProtocolCore {
        tracker: TopologyTracker,
        protocol: Option<KwinProtocolSession>,
        app_session_nonce: SensorSessionNonce,
        last_heartbeat: Option<tokio::time::Instant>,
    }

    impl ProtocolCore {
        fn new() -> Result<Self, String> {
            Ok(Self {
                tracker: TopologyTracker::default(),
                protocol: None,
                app_session_nonce: SensorSessionNonce(random_nonce()?),
                last_heartbeat: None,
            })
        }

        fn next_identity(&self) -> Result<SensorIdentity, String> {
            Ok(SensorIdentity {
                session_nonce: self.app_session_nonce,
                sensor_nonce: SensorNonce(random_nonce()?),
            })
        }
    }

    #[derive(Clone)]
    struct SensorInterface {
        core: Arc<AsyncMutex<ProtocolCore>>,
        ingress: SensorIngress,
        status_tx: watch::Sender<KwinSensorStatus>,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct HandshakeResponse {
        accepted: bool,
        session_nonce: String,
        sensor_nonce: String,
        topology_fingerprint: String,
        topology_revision: String,
        heartbeat_interval_ms: u32,
    }

    impl HandshakeResponse {
        fn from(identity: SensorIdentity, topology: &VersionedTopology) -> Self {
            Self {
                accepted: true,
                session_nonce: identity.session_nonce.0.to_string(),
                sensor_nonce: identity.sensor_nonce.0.to_string(),
                topology_fingerprint: topology.topology.fingerprint.0.clone(),
                topology_revision: topology.revision.0.to_string(),
                heartbeat_interval_ms: HEARTBEAT_INTERVAL_MS,
            }
        }
    }

    #[zbus::interface(name = "com.retakeforge.MonitorFollow", spawn = false)]
    impl SensorInterface {
        async fn begin(
            &self,
            protocol_version: i32,
            adapter_instance: &str,
            topology_json: &str,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> zbus::fdo::Result<String> {
            let sender = verified_kwin_sender(connection, &header).await?;
            validate_adapter_instance(adapter_instance)?;
            if protocol_version != KWIN_SENSOR_PROTOCOL_VERSION as i32 {
                let mut core = self.core.lock().await;
                invalidate_locked(&mut core, &self.ingress).await;
                publish_handshake(&self.status_tx, KwinHandshakeState::Incompatible, None);
                return Err(protocol_failure(ProtocolError::UnsupportedVersion));
            }
            let protocol_version = protocol_version as u32;
            let mut core = self.core.lock().await;
            invalidate_locked(&mut core, &self.ingress).await;
            let report = parse_report_json(topology_json).map_err(protocol_failure)?;
            let topology = core.tracker.apply(report).map_err(protocol_failure)?;
            let identity = core.next_identity().map_err(zbus::fdo::Error::Failed)?;
            let protocol =
                KwinProtocolSession::begin(protocol_version, sender, identity, &topology)
                    .map_err(protocol_failure)?;
            let sensor_session = protocol.sensor_session();
            self.ingress
                .start_session(sensor_session)
                .await
                .map_err(zbus::fdo::Error::Failed)?;
            core.protocol = Some(protocol);
            core.last_heartbeat = Some(tokio::time::Instant::now());
            publish_handshake(
                &self.status_tx,
                KwinHandshakeState::Connected,
                Some(&topology),
            );
            serde_json::to_string(&HandshakeResponse::from(identity, &topology))
                .map_err(|_| zbus::fdo::Error::Failed("Could not encode sensor handshake.".into()))
        }

        async fn observe(
            &self,
            session_nonce: &str,
            sensor_nonce: &str,
            sequence: &str,
            topology_revision: &str,
            x: i32,
            y: i32,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> zbus::fdo::Result<bool> {
            let sender = verified_kwin_sender(connection, &header).await?;
            let identity = identity(
                parse_decimal_u64(session_nonce, "session nonce")?,
                parse_decimal_u64(sensor_nonce, "sensor nonce")?,
            );
            let sequence = ObservationSequence(parse_decimal_u64(sequence, "sequence")?);
            let topology_revision =
                TopologyRevision(parse_decimal_u64(topology_revision, "topology revision")?);
            let mut core = self.core.lock().await;
            let protocol = core.protocol.as_mut().ok_or_else(inactive_error)?;
            let observation = protocol
                .observe(
                    &sender,
                    identity,
                    topology_revision,
                    sequence,
                    LogicalPoint::new(x, y),
                )
                .map_err(protocol_failure)?;
            self.ingress
                .observe(observation)
                .map_err(zbus::fdo::Error::Failed)?;
            Ok(true)
        }

        async fn heartbeat(
            &self,
            session_nonce: &str,
            sensor_nonce: &str,
            topology_revision: &str,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> zbus::fdo::Result<bool> {
            let sender = verified_kwin_sender(connection, &header).await?;
            let identity = identity(
                parse_decimal_u64(session_nonce, "session nonce")?,
                parse_decimal_u64(sensor_nonce, "sensor nonce")?,
            );
            let topology_revision =
                TopologyRevision(parse_decimal_u64(topology_revision, "topology revision")?);
            let mut core = self.core.lock().await;
            let Some(protocol) = core.protocol.as_ref() else {
                return Ok(false);
            };
            let heartbeat = match protocol.heartbeat(&sender, identity, topology_revision) {
                Ok(heartbeat) => heartbeat,
                Err(_) => return Ok(false),
            };
            self.ingress
                .heartbeat(heartbeat)
                .await
                .map_err(zbus::fdo::Error::Failed)?;
            core.last_heartbeat = Some(tokio::time::Instant::now());
            Ok(true)
        }

        async fn topology_changed(
            &self,
            session_nonce: &str,
            sensor_nonce: &str,
            topology_revision: &str,
            topology_json: &str,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> zbus::fdo::Result<String> {
            let sender = verified_kwin_sender(connection, &header).await?;
            let identity = identity(
                parse_decimal_u64(session_nonce, "session nonce")?,
                parse_decimal_u64(sensor_nonce, "sensor nonce")?,
            );
            let topology_revision =
                TopologyRevision(parse_decimal_u64(topology_revision, "topology revision")?);
            let mut core = self.core.lock().await;
            if let Some(current) = core.protocol.as_ref() {
                current
                    .heartbeat(&sender, identity, topology_revision)
                    .map_err(protocol_failure)?;
            }

            invalidate_locked(&mut core, &self.ingress).await;
            let report = parse_report_json(topology_json).map_err(protocol_failure)?;
            let topology = core.tracker.apply(report).map_err(protocol_failure)?;
            let identity = core.next_identity().map_err(zbus::fdo::Error::Failed)?;
            let protocol = KwinProtocolSession::begin(
                KWIN_SENSOR_PROTOCOL_VERSION,
                sender,
                identity,
                &topology,
            )
            .map_err(protocol_failure)?;
            self.ingress
                .start_session(protocol.sensor_session())
                .await
                .map_err(zbus::fdo::Error::Failed)?;
            core.protocol = Some(protocol);
            core.last_heartbeat = Some(tokio::time::Instant::now());
            publish_handshake(
                &self.status_tx,
                KwinHandshakeState::Connected,
                Some(&topology),
            );
            serde_json::to_string(&HandshakeResponse::from(identity, &topology))
                .map_err(|_| zbus::fdo::Error::Failed("Could not encode sensor handshake.".into()))
        }

        async fn stopped(
            &self,
            session_nonce: &str,
            sensor_nonce: &str,
            topology_revision: &str,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> zbus::fdo::Result<bool> {
            let sender = verified_kwin_sender(connection, &header).await?;
            let identity = identity(
                parse_decimal_u64(session_nonce, "session nonce")?,
                parse_decimal_u64(sensor_nonce, "sensor nonce")?,
            );
            let topology_revision =
                TopologyRevision(parse_decimal_u64(topology_revision, "topology revision")?);
            let mut core = self.core.lock().await;
            let current = core.protocol.as_ref().ok_or_else(inactive_error)?;
            current
                .heartbeat(&sender, identity, topology_revision)
                .map_err(protocol_failure)?;
            invalidate_locked(&mut core, &self.ingress).await;
            publish_handshake(&self.status_tx, KwinHandshakeState::Disconnected, None);
            Ok(true)
        }
    }

    pub(super) async fn run_service(
        ingress: SensorIngress,
        manager: KwinPackageManager,
        status_tx: watch::Sender<KwinSensorStatus>,
        mut shutdown_rx: watch::Receiver<bool>,
        mut invalidate_rx: tokio::sync::mpsc::Receiver<()>,
    ) {
        let core = match ProtocolCore::new() {
            Ok(core) => Arc::new(AsyncMutex::new(core)),
            Err(error) => {
                status_tx.send_modify(|status| status.error = Some(error));
                return;
            }
        };
        publish_package_status(&status_tx, manager.inspect().ok());
        let interface = SensorInterface {
            core: Arc::clone(&core),
            ingress: ingress.clone(),
            status_tx: status_tx.clone(),
        };
        let connection = match Builder::session()
            .and_then(|builder| builder.name(SERVICE_NAME))
            .and_then(|builder| builder.serve_at(OBJECT_PATH, interface))
        {
            Ok(builder) => match builder.build().await {
                Ok(connection) => connection,
                Err(_) => {
                    status_tx.send_modify(|status| {
                        status.error =
                            Some("Could not register the KWin sensor D-Bus service.".into())
                    });
                    return;
                }
            },
            Err(_) => {
                status_tx.send_modify(|status| {
                    status.error = Some("Could not prepare the KWin sensor D-Bus service.".into())
                });
                return;
            }
        };

        let mut interval = tokio::time::interval(Duration::from_millis(STATUS_POLL_MS));
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                invalidated = invalidate_rx.recv() => {
                    if invalidated.is_some() {
                        let identity = {
                            let mut core = core.lock().await;
                            let identity = core.protocol.as_mut().map(KwinProtocolSession::invalidate);
                            core.protocol = None;
                            core.last_heartbeat = None;
                            core.tracker.clear();
                            identity
                        };
                        let _ = ingress.topology_invalidated().await;
                        if let Some(identity) = identity {
                            let _ = ingress.unavailable(identity).await;
                        }
                        publish_handshake(&status_tx, KwinHandshakeState::Disconnected, None);
                    }
                }
                _ = interval.tick() => {
                    let owner = current_kwin_owner(&connection).await;
                    let expired_identity = {
                        let mut core = core.lock().await;
                        let owner_mismatch = match (&core.protocol, owner.as_deref()) {
                            (Some(protocol), Some(owner)) => protocol
                                .heartbeat(owner, protocol.sensor_session().identity, protocol.sensor_session().topology_revision)
                                .is_err(),
                            (Some(_), None) => true,
                            _ => false,
                        };
                        let lease_expired = core.last_heartbeat.is_some_and(|at| {
                            at.elapsed() > Duration::from_millis(SENSOR_LEASE_TTL_MS)
                        });
                        if owner_mismatch || lease_expired {
                            let identity = core.protocol.as_mut().map(KwinProtocolSession::invalidate);
                            core.protocol = None;
                            core.last_heartbeat = None;
                            identity
                        } else {
                            None
                        }
                    };
                    if let Some(identity) = expired_identity {
                        let _ = ingress.unavailable(identity).await;
                        publish_handshake(&status_tx, KwinHandshakeState::Stale, None);
                    }
                }
            }
        }

        let identity = {
            let mut core = core.lock().await;
            core.protocol.as_mut().map(KwinProtocolSession::invalidate)
        };
        if let Some(identity) = identity {
            let _ = ingress.stopped(identity).await;
        }
        publish_handshake(&status_tx, KwinHandshakeState::Disconnected, None);
        drop(connection);
    }

    async fn invalidate_locked(core: &mut ProtocolCore, ingress: &SensorIngress) {
        let had_topology = core.protocol.is_some() || core.tracker.current().is_some();
        if had_topology {
            let _ = ingress.topology_invalidated().await;
        }
        if let Some(mut protocol) = core.protocol.take() {
            let _ = ingress.unavailable(protocol.invalidate()).await;
        }
        core.last_heartbeat = None;
        core.tracker.clear();
    }

    async fn verified_kwin_sender(
        connection: &Connection,
        header: &Header<'_>,
    ) -> zbus::fdo::Result<String> {
        let sender = header
            .sender()
            .ok_or_else(|| zbus::fdo::Error::AccessDenied("Missing D-Bus sender.".into()))?
            .to_string();
        let owner = current_kwin_owner(connection)
            .await
            .ok_or_else(|| zbus::fdo::Error::AccessDenied("KWin is not available.".into()))?;
        if sender != owner {
            return Err(zbus::fdo::Error::AccessDenied(
                "The sensor call did not come from KWin.".into(),
            ));
        }
        Ok(sender)
    }

    async fn current_kwin_owner(connection: &Connection) -> Option<String> {
        let proxy = DBusProxy::new(connection).await.ok()?;
        let name = BusName::try_from(KWIN_SERVICE).ok()?;
        proxy
            .get_name_owner(name)
            .await
            .ok()
            .map(|owner| owner.to_string())
    }

    fn protocol_failure(error: impl std::fmt::Display) -> zbus::fdo::Error {
        zbus::fdo::Error::Failed(error.to_string())
    }

    fn inactive_error() -> zbus::fdo::Error {
        protocol_failure(ProtocolError::InactiveSession)
    }

    fn validate_adapter_instance(value: &str) -> zbus::fdo::Result<()> {
        if value.trim().is_empty()
            || value.chars().count() > 128
            || value.chars().any(char::is_control)
        {
            return Err(zbus::fdo::Error::InvalidArgs(
                "The adapter instance is invalid.".into(),
            ));
        }
        Ok(())
    }

    fn parse_decimal_u64(value: &str, field: &str) -> zbus::fdo::Result<u64> {
        if value.is_empty() || value.len() > 20 || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(zbus::fdo::Error::InvalidArgs(format!(
                "The KWin sensor {field} is invalid."
            )));
        }
        value.parse::<u64>().map_err(|_| {
            zbus::fdo::Error::InvalidArgs(format!("The KWin sensor {field} is invalid."))
        })
    }

    fn identity(session_nonce: u64, sensor_nonce: u64) -> SensorIdentity {
        SensorIdentity {
            session_nonce: SensorSessionNonce(session_nonce),
            sensor_nonce: SensorNonce(sensor_nonce),
        }
    }

    fn random_nonce() -> Result<u64, String> {
        let mut bytes = [0u8; 4];
        getrandom::fill(&mut bytes)
            .map_err(|_| "Could not create a KWin sensor session identity.".to_string())?;
        let value = u32::from_ne_bytes(bytes).max(1);
        Ok(u64::from(value))
    }

    fn publish_handshake(
        status_tx: &watch::Sender<KwinSensorStatus>,
        handshake: KwinHandshakeState,
        topology: Option<&VersionedTopology>,
    ) {
        status_tx.send_modify(|status| {
            status.handshake = handshake;
            status.topology_fingerprint =
                topology.map(|topology| topology.topology.fingerprint.0.clone());
            status.topology_revision = topology.map(|topology| topology.revision);
            status.outputs = topology
                .map(|topology| {
                    topology
                        .topology
                        .outputs
                        .values()
                        .map(KwinOutputStatus::from)
                        .collect()
                })
                .unwrap_or_default();
            if handshake == KwinHandshakeState::Connected {
                status.error = None;
            }
        });
    }

    pub(super) fn supported_session() -> bool {
        supported_session_values(
            &std::env::var("XDG_SESSION_TYPE").unwrap_or_default(),
            &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            &std::env::var("KDE_SESSION_VERSION").unwrap_or_default(),
        )
    }

    fn supported_session_values(session: &str, desktop: &str, plasma_version: &str) -> bool {
        session.eq_ignore_ascii_case("wayland")
            && desktop
                .split(':')
                .any(|part| part.trim().eq_ignore_ascii_case("kde"))
            && plasma_version.trim() == "6"
    }

    #[derive(Debug, Clone)]
    struct CommandOutput {
        success: bool,
        stdout: String,
    }

    trait CommandRunner: Send + Sync {
        fn available(&self, program: &str) -> bool;
        fn run(&self, program: &str, args: &[String]) -> Result<CommandOutput, String>;
    }

    struct ProductionCommandRunner;

    impl CommandRunner for ProductionCommandRunner {
        fn available(&self, program: &str) -> bool {
            std::env::var_os("PATH").is_some_and(|paths| {
                std::env::split_paths(&paths).any(|path| path.join(program).is_file())
            })
        }

        fn run(&self, program: &str, args: &[String]) -> Result<CommandOutput, String> {
            let output = Command::new(program)
                .args(args.iter().map(OsStr::new))
                .output()
                .map_err(|_| format!("Could not run {program}."))?;
            Ok(CommandOutput {
                success: output.status.success(),
                stdout: String::from_utf8_lossy(&output.stdout).trim().to_string(),
            })
        }
    }

    #[derive(Debug, Clone)]
    pub(super) struct PackageInspection {
        pub(super) tools_available: bool,
        pub(super) installed: bool,
        pub(super) enabled: bool,
        pub(super) loaded: bool,
        pub(super) error: Option<String>,
    }

    #[derive(Clone)]
    pub(super) struct KwinPackageManager {
        runner: Arc<dyn CommandRunner>,
        package_dir: PathBuf,
        session_supported: bool,
    }

    impl KwinPackageManager {
        pub(super) fn production(package_dir: PathBuf) -> Self {
            Self {
                runner: Arc::new(ProductionCommandRunner),
                package_dir,
                session_supported: supported_session(),
            }
        }

        fn required_tools_available(&self) -> bool {
            [
                "kpackagetool6",
                "kwriteconfig6",
                "kreadconfig6",
                "qdbus-qt6",
            ]
            .into_iter()
            .all(|tool| self.runner.available(tool))
        }

        pub(super) fn inspect(&self) -> Result<PackageInspection, String> {
            let tools_available = self.required_tools_available();
            if !tools_available {
                return Ok(PackageInspection {
                    tools_available,
                    installed: false,
                    enabled: false,
                    loaded: false,
                    error: Some("Required KDE Plasma 6 tools are missing.".to_string()),
                });
            }
            let installed = self.run_ok(
                "kpackagetool6",
                &["--type", "KWin/Script", "--show", PACKAGE_ID],
            )?;
            let enabled = self
                .run(
                    "kreadconfig6",
                    &[
                        "--file",
                        "kwinrc",
                        "--group",
                        "Plugins",
                        "--key",
                        &enabled_key(),
                    ],
                )?
                .stdout
                .eq_ignore_ascii_case("true");
            let loaded = self.is_loaded()?;
            Ok(PackageInspection {
                tools_available,
                installed,
                enabled,
                loaded,
                error: None,
            })
        }

        pub(super) fn setup(&self) -> Result<(), String> {
            self.require_ready()?;
            if !self.package_dir.join("metadata.json").is_file()
                || !self.package_dir.join("contents/code/main.js").is_file()
            {
                return Err("The bundled KWin sensor package is missing.".to_string());
            }
            let inspection = self.inspect()?;
            let installed = inspection.installed;
            self.require_success(
                "kpackagetool6",
                &[
                    "--type",
                    "KWin/Script",
                    if installed { "--upgrade" } else { "--install" },
                    self.package_dir.to_string_lossy().as_ref(),
                ],
                if installed {
                    "KWin sensor package update failed."
                } else {
                    "KWin sensor package install failed."
                },
            )?;
            self.require_success(
                "kwriteconfig6",
                &[
                    "--file",
                    "kwinrc",
                    "--group",
                    "Plugins",
                    "--key",
                    &enabled_key(),
                    "true",
                ],
                "KWin sensor enablement failed.",
            )?;
            if inspection.loaded {
                self.unload_script()?;
            }
            self.reconfigure()?;
            self.wait_loaded(true)
        }

        pub(super) fn disable(&self) -> Result<(), String> {
            self.require_ready()?;
            self.require_success(
                "kwriteconfig6",
                &[
                    "--file",
                    "kwinrc",
                    "--group",
                    "Plugins",
                    "--key",
                    &enabled_key(),
                    "false",
                ],
                "KWin sensor disablement failed.",
            )?;
            let _ = self.run(
                "qdbus-qt6",
                &[
                    KWIN_SERVICE,
                    "/Scripting",
                    "org.kde.kwin.Scripting.unloadScript",
                    PACKAGE_ID,
                ],
            );
            self.reconfigure()?;
            self.wait_loaded(false)
        }

        pub(super) fn remove(&self) -> Result<(), String> {
            self.disable()?;
            if self.inspect()?.installed {
                self.require_success(
                    "kpackagetool6",
                    &["--type", "KWin/Script", "--remove", PACKAGE_ID],
                    "KWin sensor package removal failed.",
                )?;
            }
            self.require_success(
                "kwriteconfig6",
                &[
                    "--file",
                    "kwinrc",
                    "--group",
                    "Plugins",
                    "--key",
                    &enabled_key(),
                    "--delete",
                ],
                "KWin sensor configuration cleanup failed.",
            )?;
            self.reconfigure()?;
            if self.inspect()?.installed {
                return Err("KWin still reports the sensor package as installed.".to_string());
            }
            Ok(())
        }

        fn require_ready(&self) -> Result<(), String> {
            if !self.session_supported {
                return Err("The KWin sensor requires KDE Plasma 6 on native Wayland.".to_string());
            }
            if !self.required_tools_available() {
                return Err("Required KDE Plasma 6 tools are missing.".to_string());
            }
            Ok(())
        }

        fn reconfigure(&self) -> Result<(), String> {
            self.require_success(
                "qdbus-qt6",
                &[KWIN_SERVICE, "/KWin", "org.kde.KWin.reconfigure"],
                "KWin did not accept the sensor configuration change.",
            )
        }

        fn unload_script(&self) -> Result<(), String> {
            let output = self.run(
                "qdbus-qt6",
                &[
                    KWIN_SERVICE,
                    "/Scripting",
                    "org.kde.kwin.Scripting.unloadScript",
                    PACKAGE_ID,
                ],
            )?;
            if output.success && output.stdout.eq_ignore_ascii_case("true") {
                Ok(())
            } else {
                Err("KWin did not unload the previous sensor package version.".to_string())
            }
        }

        fn wait_loaded(&self, expected: bool) -> Result<(), String> {
            for _ in 0..LOAD_POLL_ATTEMPTS {
                if self.is_loaded()? == expected {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(LOAD_POLL_DELAY_MS));
            }
            Err(if expected {
                "KWin did not load the sensor package in time.".to_string()
            } else {
                "KWin still reports the sensor package as loaded.".to_string()
            })
        }

        fn is_loaded(&self) -> Result<bool, String> {
            Ok(self
                .run(
                    "qdbus-qt6",
                    &[
                        KWIN_SERVICE,
                        "/Scripting",
                        "org.kde.kwin.Scripting.isScriptLoaded",
                        PACKAGE_ID,
                    ],
                )?
                .stdout
                .eq_ignore_ascii_case("true"))
        }

        fn run_ok(&self, program: &str, args: &[&str]) -> Result<bool, String> {
            Ok(self.run(program, args)?.success)
        }

        fn require_success(
            &self,
            program: &str,
            args: &[&str],
            failure: &str,
        ) -> Result<(), String> {
            if self.run(program, args)?.success {
                Ok(())
            } else {
                Err(failure.to_string())
            }
        }

        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
            let args: Vec<String> = args.iter().map(|value| (*value).to_string()).collect();
            self.runner.run(program, &args)
        }
    }

    fn enabled_key() -> String {
        format!("{PACKAGE_ID}Enabled")
    }

    fn publish_package_status(
        status_tx: &watch::Sender<KwinSensorStatus>,
        package: Option<PackageInspection>,
    ) {
        status_tx.send_modify(|status| {
            status.supported_session = true;
            status.session_detail = "KDE Plasma 6 native Wayland is supported.".to_string();
            if let Some(package) = package {
                status.required_tools_available = package.tools_available;
                status.package_installed = package.installed;
                status.package_enabled = package.enabled;
                status.package_loaded = package.loaded;
                status.error = package.error;
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::collections::VecDeque;
        use std::sync::Mutex as StdMutex;

        #[derive(Default)]
        struct FakeRunner {
            available: bool,
            outputs: StdMutex<VecDeque<CommandOutput>>,
            calls: StdMutex<Vec<(String, Vec<String>)>>,
        }

        impl CommandRunner for FakeRunner {
            fn available(&self, _program: &str) -> bool {
                self.available
            }

            fn run(&self, program: &str, args: &[String]) -> Result<CommandOutput, String> {
                self.calls
                    .lock()
                    .unwrap()
                    .push((program.to_string(), args.to_vec()));
                self.outputs
                    .lock()
                    .unwrap()
                    .pop_front()
                    .ok_or_else(|| "missing fake output".to_string())
            }
        }

        fn output(success: bool, stdout: &str) -> CommandOutput {
            CommandOutput {
                success,
                stdout: stdout.to_string(),
            }
        }

        #[test]
        fn session_detection_requires_plasma_6_native_wayland() {
            assert!(supported_session_values("wayland", "KDE", "6"));
            assert!(supported_session_values("wayland", "KDE:Plasma", "6"));
            assert!(!supported_session_values("x11", "KDE", "6"));
            assert!(!supported_session_values("wayland", "GNOME", "6"));
            assert!(!supported_session_values("wayland", "KDE", "5"));
        }

        #[test]
        fn decimal_protocol_fields_preserve_full_u64_values() {
            assert_eq!(
                parse_decimal_u64("18446744073709551615", "nonce").unwrap(),
                u64::MAX
            );
            for invalid in ["", "-1", "+1", "1.0", "18446744073709551616"] {
                assert!(parse_decimal_u64(invalid, "nonce").is_err(), "{invalid}");
            }
        }

        #[test]
        fn normal_inspection_never_installs_or_enables() {
            let runner = Arc::new(FakeRunner {
                available: true,
                outputs: StdMutex::new(VecDeque::from([
                    output(false, ""),
                    output(true, "false"),
                    output(true, "false"),
                ])),
                calls: StdMutex::new(Vec::new()),
            });
            let manager = KwinPackageManager {
                runner: runner.clone(),
                package_dir: PathBuf::from("synthetic-package"),
                session_supported: true,
            };
            let state = manager.inspect().unwrap();
            assert!(!state.installed && !state.enabled && !state.loaded);
            let calls = runner.calls.lock().unwrap();
            assert!(calls.iter().all(|(program, args)| {
                program != "kwriteconfig6"
                    && !args
                        .iter()
                        .any(|arg| arg == "--install" || arg == "--upgrade" || arg == "--remove")
            }));
        }

        fn package_path() -> PathBuf {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("resources")
                .join("kwin")
                .join(PACKAGE_ID)
        }

        #[test]
        fn explicit_setup_installs_enables_reconfigures_and_reads_loaded_state() {
            let runner = Arc::new(FakeRunner {
                available: true,
                outputs: StdMutex::new(VecDeque::from([
                    output(false, ""),
                    output(true, "false"),
                    output(true, "false"),
                    output(true, ""),
                    output(true, ""),
                    output(true, ""),
                    output(true, "true"),
                ])),
                calls: StdMutex::new(Vec::new()),
            });
            let manager = KwinPackageManager {
                runner: runner.clone(),
                package_dir: package_path(),
                session_supported: true,
            };
            manager.setup().unwrap();
            let calls = runner.calls.lock().unwrap();
            assert!(calls
                .iter()
                .any(|(_, args)| args.iter().any(|arg| arg == "--install")));
            assert!(calls.iter().any(|(program, args)| {
                program == "kwriteconfig6" && args.last().is_some_and(|arg| arg == "true")
            }));
            assert!(calls
                .iter()
                .any(|(_, args)| { args.iter().any(|arg| arg == "org.kde.KWin.reconfigure") }));
        }

        #[test]
        fn repeated_setup_updates_package_and_partial_failure_stops_before_enable() {
            let installed = Arc::new(FakeRunner {
                available: true,
                outputs: StdMutex::new(VecDeque::from([
                    output(true, ""),
                    output(true, "true"),
                    output(true, "true"),
                    output(true, ""),
                    output(true, ""),
                    output(true, "true"),
                    output(true, ""),
                    output(true, "true"),
                ])),
                calls: StdMutex::new(Vec::new()),
            });
            KwinPackageManager {
                runner: installed.clone(),
                package_dir: package_path(),
                session_supported: true,
            }
            .setup()
            .unwrap();
            let calls = installed.calls.lock().unwrap();
            assert!(!calls
                .iter()
                .any(|(_, args)| args.iter().any(|arg| arg == "--install")));
            assert!(calls
                .iter()
                .any(|(_, args)| args.iter().any(|arg| arg == "--upgrade")));
            assert!(calls.iter().any(|(_, args)| {
                args.iter()
                    .any(|arg| arg == "org.kde.kwin.Scripting.unloadScript")
            }));
            drop(calls);

            let failed = Arc::new(FakeRunner {
                available: true,
                outputs: StdMutex::new(VecDeque::from([
                    output(false, ""),
                    output(true, "false"),
                    output(true, "false"),
                    output(false, ""),
                ])),
                calls: StdMutex::new(Vec::new()),
            });
            let error = KwinPackageManager {
                runner: failed.clone(),
                package_dir: package_path(),
                session_supported: true,
            }
            .setup()
            .unwrap_err();
            assert!(error.contains("install failed"), "{error}");
            assert!(!failed
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(program, _)| program == "kwriteconfig6"));
        }

        #[test]
        fn disable_and_remove_use_reversible_kde_operations() {
            let disable_runner = Arc::new(FakeRunner {
                available: true,
                outputs: StdMutex::new(VecDeque::from([
                    output(true, ""),
                    output(true, "true"),
                    output(true, ""),
                    output(true, "false"),
                ])),
                calls: StdMutex::new(Vec::new()),
            });
            KwinPackageManager {
                runner: disable_runner.clone(),
                package_dir: package_path(),
                session_supported: true,
            }
            .disable()
            .unwrap();
            let calls = disable_runner.calls.lock().unwrap();
            assert!(calls.iter().any(|(program, args)| {
                program == "kwriteconfig6" && args.last().is_some_and(|arg| arg == "false")
            }));
            assert!(calls.iter().any(|(_, args)| {
                args.iter()
                    .any(|arg| arg == "org.kde.kwin.Scripting.unloadScript")
            }));
            drop(calls);

            let remove_runner = Arc::new(FakeRunner {
                available: true,
                outputs: StdMutex::new(VecDeque::from([
                    output(true, ""),
                    output(true, "true"),
                    output(true, ""),
                    output(true, "false"),
                    output(true, ""),
                    output(true, "false"),
                    output(true, "false"),
                    output(true, "false"),
                    output(true, ""),
                    output(true, ""),
                    output(false, ""),
                    output(true, ""),
                    output(true, "false"),
                ])),
                calls: StdMutex::new(Vec::new()),
            });
            KwinPackageManager {
                runner: remove_runner.clone(),
                package_dir: package_path(),
                session_supported: true,
            }
            .remove()
            .unwrap();
            let calls = remove_runner.calls.lock().unwrap();
            assert!(calls
                .iter()
                .any(|(_, args)| args.iter().any(|arg| arg == "--remove")));
            assert!(calls.iter().any(|(program, args)| {
                program == "kwriteconfig6" && args.last().is_some_and(|arg| arg == "--delete")
            }));
        }

        #[test]
        fn command_arguments_are_passed_without_shell_interpolation() {
            let runner = Arc::new(FakeRunner {
                available: true,
                outputs: StdMutex::new(VecDeque::from([output(true, "true")])),
                calls: StdMutex::new(Vec::new()),
            });
            let manager = KwinPackageManager {
                runner: runner.clone(),
                package_dir: PathBuf::from("synthetic package; touch never"),
                session_supported: true,
            };
            let result = manager.run(
                "kpackagetool6",
                &[
                    "--type",
                    "KWin/Script",
                    "--install",
                    manager.package_dir.to_string_lossy().as_ref(),
                ],
            );
            assert!(result.unwrap().success);
            let calls = runner.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].0, "kpackagetool6");
            assert_eq!(calls[0].1[3], "synthetic package; touch never");
        }
    }
}
