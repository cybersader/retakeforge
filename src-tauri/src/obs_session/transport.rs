use futures_util::{Stream, StreamExt};
use obws::{
    events::Event,
    requests::{general::CallVendorRequest, inputs::InputId, sources::SourceId, EventSubscription},
    Client,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, fmt, future::Future, pin::Pin, sync::Arc, time::Duration};

use super::{ObsConnectionOptions, ObsSessionHub, DEFAULT_CONNECT_TIMEOUT};

pub(crate) const EVENT_CAPACITY: usize = 256;
pub(crate) const REQUEST_DEADLINE: Duration = Duration::from_secs(5);

pub(crate) type EventStream = Pin<Box<dyn Stream<Item = ObsSessionEvent> + Send>>;
pub(crate) type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub(crate) type ConnectFuture<T> =
    Pin<Box<dyn Future<Output = Result<ConnectedObsSession<T>, String>> + Send>>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SceneCollectionIdentity(pub String);

impl SceneCollectionIdentity {
    pub fn new(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err("Topology authorization requires an OBS scene collection identity.");
        }
        Ok(Self(value))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneIdentity {
    pub name: String,
    pub uuid: Option<String>,
}

impl SceneIdentity {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            uuid: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SceneInventoryMutation {
    Created { name: String },
    Removed { name: String },
    Renamed { old_name: String, new_name: String },
    ListChanged { available_scenes: BTreeSet<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObsOutputState {
    Starting,
    Started,
    Stopping,
    Stopped,
    Reconnecting,
    Reconnected,
    Paused,
    Resumed,
    Unknown,
}

impl From<obws::events::OutputState> for ObsOutputState {
    fn from(value: obws::events::OutputState) -> Self {
        match value {
            obws::events::OutputState::Starting => Self::Starting,
            obws::events::OutputState::Started => Self::Started,
            obws::events::OutputState::Stopping => Self::Stopping,
            obws::events::OutputState::Stopped => Self::Stopped,
            obws::events::OutputState::Reconnecting => Self::Reconnecting,
            obws::events::OutputState::Reconnected => Self::Reconnected,
            obws::events::OutputState::Paused => Self::Paused,
            obws::events::OutputState::Resumed => Self::Resumed,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObsOutputPath(String);

impl ObsOutputPath {
    pub(crate) fn new(value: String) -> Self {
        Self(value)
    }

    #[allow(dead_code)]
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ObsOutputPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ObsOutputPath(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ObsSessionEvent {
    CurrentProgramSceneChanged(SceneIdentity),
    SceneInventoryChanged(SceneInventoryMutation),
    SceneCollectionChanging {
        name: String,
    },
    SceneCollectionChanged(SceneCollectionIdentity),
    SceneCollectionListChanged {
        collections: Vec<String>,
    },
    ProfileChanging {
        name: String,
    },
    ProfileChanged {
        name: String,
    },
    ProfileListChanged {
        profiles: Vec<String>,
    },
    RecordStateChanged {
        active: bool,
        state: ObsOutputState,
        path: Option<ObsOutputPath>,
    },
    StreamStateChanged {
        active: bool,
        state: ObsOutputState,
    },
    Disconnected,
    Other,
}

pub(crate) struct ConnectedObsSession<T: ?Sized> {
    pub transport: Arc<T>,
    pub events: EventStream,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetAttempt {
    Accepted,
    NotSent,
    Indeterminate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CreateRejection {
    Collision,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CreateAttempt {
    Accepted,
    Rejected(CreateRejection),
    Indeterminate,
}

/// Sensitive OBS-authored text retained for backend evidence but redacted from `Debug`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ObsSensitiveString(String);

impl ObsSensitiveString {
    pub(crate) fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ObsSensitiveString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ObsSensitiveString(<redacted>)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObsReadFailure {
    Timeout,
    Disconnected,
    RequestFailed,
    Unrecognized,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObsVersionRecord {
    pub obs_version: String,
    pub websocket_version: String,
    pub rpc_version: u32,
    pub available_requests: Vec<String>,
    pub platform: String,
    pub platform_description: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObsProfileListRecord {
    pub current: ObsSensitiveString,
    pub profiles: Vec<ObsSensitiveString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObsProfileParameterRecord {
    pub value: Option<String>,
    pub default_value: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObsSceneCollectionListRecord {
    pub current: ObsSensitiveString,
    pub collections: Vec<ObsSensitiveString>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObsInputRecord {
    pub name: ObsSensitiveString,
    pub uuid: String,
    pub kind: String,
    pub unversioned_kind: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObsInputSettingsRecord {
    pub settings: Value,
    pub kind: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObsFilterRecord {
    pub name: ObsSensitiveString,
    pub enabled: bool,
    pub index: u32,
    pub kind: String,
    pub settings: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ObsOutputFlagsRecord {
    pub audio: bool,
    pub video: bool,
    pub encoded: bool,
    pub multi_track: bool,
    pub service: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObsOutputRecord {
    pub name: ObsSensitiveString,
    pub kind: String,
    pub width: u32,
    pub height: u32,
    pub active: bool,
    pub flags: ObsOutputFlagsRecord,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObsOutputStatusRecord {
    pub active: bool,
    pub reconnecting: bool,
    pub congestion: f32,
    pub bytes: u64,
    pub skipped_frames: u32,
    pub total_frames: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ObsVideoSettingsRecord {
    pub fps_numerator: u32,
    pub fps_denominator: u32,
    pub base_width: u32,
    pub base_height: u32,
    pub output_width: u32,
    pub output_height: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObsStreamServiceRecord {
    pub kind: String,
    pub settings: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObsVendorPresenceRecord {
    Present,
    Absent,
    Unknown,
}

pub(crate) trait ObsReadTransport: Send + Sync {
    fn events(&self) -> Result<EventStream, String>;
    fn current_scene(&self) -> TransportFuture<'_, Result<SceneIdentity, String>>;
    fn available_scenes(&self) -> TransportFuture<'_, Result<BTreeSet<String>, String>>;
    fn current_scene_collection(
        &self,
    ) -> TransportFuture<'_, Result<SceneCollectionIdentity, String>>;

    fn version(&self) -> TransportFuture<'_, Result<ObsVersionRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn profile_list(&self) -> TransportFuture<'_, Result<ObsProfileListRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn profile_parameter<'a>(
        &'a self,
        _category: &'a str,
        _name: &'a str,
    ) -> TransportFuture<'a, Result<ObsProfileParameterRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn scene_collection_list(
        &self,
    ) -> TransportFuture<'_, Result<ObsSceneCollectionListRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn input_list(&self) -> TransportFuture<'_, Result<Vec<ObsInputRecord>, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn input_settings<'a>(
        &'a self,
        _input_uuid: &'a str,
    ) -> TransportFuture<'a, Result<ObsInputSettingsRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn input_audio_tracks<'a>(
        &'a self,
        _input_uuid: &'a str,
    ) -> TransportFuture<'a, Result<[bool; 6], ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn source_filters<'a>(
        &'a self,
        _source_uuid: &'a str,
    ) -> TransportFuture<'a, Result<Vec<ObsFilterRecord>, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn output_list(&self) -> TransportFuture<'_, Result<Vec<ObsOutputRecord>, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn output_status<'a>(
        &'a self,
        _output_name: &'a str,
    ) -> TransportFuture<'a, Result<ObsOutputStatusRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn output_settings<'a>(
        &'a self,
        _output_name: &'a str,
    ) -> TransportFuture<'a, Result<Value, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn video_settings(
        &self,
    ) -> TransportFuture<'_, Result<ObsVideoSettingsRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn stream_service_settings(
        &self,
    ) -> TransportFuture<'_, Result<ObsStreamServiceRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn record_directory(&self) -> TransportFuture<'_, Result<ObsSensitiveString, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }

    fn vendor_presence<'a>(
        &'a self,
        _vendor_name: &'a str,
    ) -> TransportFuture<'a, Result<ObsVendorPresenceRecord, ObsReadFailure>> {
        Box::pin(async { Err(ObsReadFailure::Unrecognized) })
    }
}

pub(crate) trait ObsMutationTransport: Send + Sync {
    fn create_scene<'a>(&'a self, name: &'a str) -> TransportFuture<'a, CreateAttempt>;
    fn set_current_scene<'a>(&'a self, target: &'a str) -> TransportFuture<'a, SetAttempt>;
}

pub(crate) trait ObsConnector<T: ?Sized>: Send + Sync {
    fn connect(&self) -> ConnectFuture<T>;
}

pub(crate) struct ProductionObsConnector {
    pub(crate) hub: Arc<ObsSessionHub>,
    pub(crate) rtmp_port: u16,
}

impl ProductionObsConnector {
    pub(crate) fn new(hub: Arc<ObsSessionHub>, rtmp_port: u16) -> Self {
        Self { hub, rtmp_port }
    }
}

pub(crate) struct ProductionObsTransport {
    pub(crate) client: Arc<Client>,
    pub(crate) rtmp_port: u16,
}

impl ProductionObsTransport {
    /// Report-only connection with exact per-call credentials and no event subscription.
    pub(crate) async fn connect_for_report(
        hub: &ObsSessionHub,
        supplied: Option<String>,
        rtmp_port: u16,
    ) -> Result<Self, super::ConnectFailure> {
        let credentials = hub.supplied_credentials(supplied);
        let client = hub
            .connect_with_options(
                "obs_integration_report",
                &credentials,
                ObsConnectionOptions::default(),
            )
            .await?;
        Ok(Self {
            client: Arc::new(client),
            rtmp_port,
        })
    }

    pub(crate) async fn connect(connector: &ProductionObsConnector) -> Result<Arc<Self>, String> {
        let credentials = connector.hub.remembered_credentials();
        let client = connector
            .hub
            .connect_with_options(
                "monitor_follow",
                &credentials,
                ObsConnectionOptions {
                    event_subscriptions: subscription_mask(),
                    broadcast_capacity: Some(EVENT_CAPACITY),
                    connect_timeout: DEFAULT_CONNECT_TIMEOUT,
                },
            )
            .await
            .map_err(|failure| connector.hub.normalize_connect_error(&failure))?;
        Ok(Arc::new(Self {
            client: Arc::new(client),
            rtmp_port: connector.rtmp_port,
        }))
    }
}

impl ObsReadTransport for ProductionObsTransport {
    fn events(&self) -> Result<EventStream, String> {
        let events = self.client.events().map_err(|error| {
            tracing::warn!(target: "retakeforge::obs", "monitor-follow event subscription failed: {error}");
            "OBS connected, but its event stream was unavailable.".to_string()
        })?;
        Ok(Box::pin(events.map(map_obs_event)))
    }

    fn current_scene(&self) -> TransportFuture<'_, Result<SceneIdentity, String>> {
        Box::pin(async move {
            let current = request_with_deadline(
                "current program scene",
                self.client.scenes().current_program_scene(),
            )
            .await?;
            Ok(SceneIdentity {
                name: current.id.name,
                uuid: Some(current.id.uuid.to_string()),
            })
        })
    }

    fn available_scenes(&self) -> TransportFuture<'_, Result<BTreeSet<String>, String>> {
        Box::pin(async move {
            let scenes = request_with_deadline("scene list", self.client.scenes().list()).await?;
            Ok(scenes.scenes.into_iter().map(|scene| scene.name).collect())
        })
    }

    fn current_scene_collection(
        &self,
    ) -> TransportFuture<'_, Result<SceneCollectionIdentity, String>> {
        Box::pin(async move {
            let name = request_with_deadline(
                "current scene collection",
                self.client.scene_collections().current(),
            )
            .await?;
            SceneCollectionIdentity::new(name).map_err(str::to_string)
        })
    }

    fn version(&self) -> TransportFuture<'_, Result<ObsVersionRecord, ObsReadFailure>> {
        Box::pin(async move {
            let version = request_with_read_deadline(self.client.general().version()).await?;
            let mut available_requests = version.available_requests;
            available_requests.sort();
            Ok(ObsVersionRecord {
                obs_version: version.obs_version.to_string(),
                websocket_version: version.obs_web_socket_version.to_string(),
                rpc_version: version.rpc_version,
                available_requests,
                platform: version.platform,
                platform_description: version.platform_description,
            })
        })
    }

    fn profile_list(&self) -> TransportFuture<'_, Result<ObsProfileListRecord, ObsReadFailure>> {
        Box::pin(async move {
            let profiles = request_with_read_deadline(self.client.profiles().list()).await?;
            let mut available = profiles
                .profiles
                .into_iter()
                .map(ObsSensitiveString::new)
                .collect::<Vec<_>>();
            available.sort();
            Ok(ObsProfileListRecord {
                current: ObsSensitiveString::new(profiles.current),
                profiles: available,
            })
        })
    }

    fn profile_parameter<'a>(
        &'a self,
        category: &'a str,
        name: &'a str,
    ) -> TransportFuture<'a, Result<ObsProfileParameterRecord, ObsReadFailure>> {
        Box::pin(async move {
            let parameter =
                request_with_read_deadline(self.client.profiles().parameter(category, name))
                    .await?;
            Ok(ObsProfileParameterRecord {
                value: parameter.value,
                default_value: parameter.default_value,
            })
        })
    }

    fn scene_collection_list(
        &self,
    ) -> TransportFuture<'_, Result<ObsSceneCollectionListRecord, ObsReadFailure>> {
        Box::pin(async move {
            let collections =
                request_with_read_deadline(self.client.scene_collections().list()).await?;
            let mut available = collections
                .collections
                .into_iter()
                .map(ObsSensitiveString::new)
                .collect::<Vec<_>>();
            available.sort();
            Ok(ObsSceneCollectionListRecord {
                current: ObsSensitiveString::new(collections.current),
                collections: available,
            })
        })
    }

    fn input_list(&self) -> TransportFuture<'_, Result<Vec<ObsInputRecord>, ObsReadFailure>> {
        Box::pin(async move {
            let inputs = request_with_read_deadline(self.client.inputs().list(None)).await?;
            Ok(inputs
                .into_iter()
                .map(|input| ObsInputRecord {
                    name: ObsSensitiveString::new(input.id.name),
                    uuid: input.id.uuid.to_string(),
                    kind: input.kind,
                    unversioned_kind: input.unversioned_kind,
                })
                .collect())
        })
    }

    fn input_settings<'a>(
        &'a self,
        input_uuid: &'a str,
    ) -> TransportFuture<'a, Result<ObsInputSettingsRecord, ObsReadFailure>> {
        Box::pin(async move {
            let input_id = input_uuid
                .parse()
                .map(InputId::Uuid)
                .map_err(|_| ObsReadFailure::Unrecognized)?;
            let settings =
                request_with_read_deadline(self.client.inputs().settings::<Value>(input_id))
                    .await?;
            Ok(ObsInputSettingsRecord {
                settings: settings.settings,
                kind: settings.kind,
            })
        })
    }

    fn input_audio_tracks<'a>(
        &'a self,
        input_uuid: &'a str,
    ) -> TransportFuture<'a, Result<[bool; 6], ObsReadFailure>> {
        Box::pin(async move {
            let input_id = input_uuid
                .parse()
                .map(InputId::Uuid)
                .map_err(|_| ObsReadFailure::Unrecognized)?;
            request_with_read_deadline(self.client.inputs().audio_tracks(input_id)).await
        })
    }

    fn source_filters<'a>(
        &'a self,
        source_uuid: &'a str,
    ) -> TransportFuture<'a, Result<Vec<ObsFilterRecord>, ObsReadFailure>> {
        Box::pin(async move {
            let source_id = source_uuid
                .parse()
                .map(SourceId::Uuid)
                .map_err(|_| ObsReadFailure::Unrecognized)?;
            let filters = request_with_read_deadline(self.client.filters().list(source_id)).await?;
            Ok(filters
                .into_iter()
                .map(|filter| ObsFilterRecord {
                    name: ObsSensitiveString::new(filter.name),
                    enabled: filter.enabled,
                    index: filter.index,
                    kind: filter.kind,
                    settings: filter.settings,
                })
                .collect())
        })
    }

    fn output_list(&self) -> TransportFuture<'_, Result<Vec<ObsOutputRecord>, ObsReadFailure>> {
        Box::pin(async move {
            let outputs = request_with_read_deadline(self.client.outputs().list()).await?;
            Ok(outputs
                .into_iter()
                .map(|output| ObsOutputRecord {
                    name: ObsSensitiveString::new(output.name),
                    kind: output.kind,
                    width: output.width,
                    height: output.height,
                    active: output.active,
                    flags: ObsOutputFlagsRecord {
                        audio: output.flags.audio,
                        video: output.flags.video,
                        encoded: output.flags.encoded,
                        multi_track: output.flags.multi_track,
                        service: output.flags.service,
                    },
                })
                .collect())
        })
    }

    fn output_status<'a>(
        &'a self,
        output_name: &'a str,
    ) -> TransportFuture<'a, Result<ObsOutputStatusRecord, ObsReadFailure>> {
        Box::pin(async move {
            let status =
                request_with_read_deadline(self.client.outputs().status(output_name)).await?;
            Ok(ObsOutputStatusRecord {
                active: status.active,
                reconnecting: status.reconnecting,
                congestion: status.congestion,
                bytes: status.bytes,
                skipped_frames: status.skipped_frames,
                total_frames: status.total_frames,
            })
        })
    }

    fn output_settings<'a>(
        &'a self,
        output_name: &'a str,
    ) -> TransportFuture<'a, Result<Value, ObsReadFailure>> {
        Box::pin(async move {
            request_with_read_deadline(self.client.outputs().settings::<Value>(output_name)).await
        })
    }

    fn video_settings(
        &self,
    ) -> TransportFuture<'_, Result<ObsVideoSettingsRecord, ObsReadFailure>> {
        Box::pin(async move {
            let video = request_with_read_deadline(self.client.config().video_settings()).await?;
            Ok(ObsVideoSettingsRecord {
                fps_numerator: video.fps_numerator,
                fps_denominator: video.fps_denominator,
                base_width: video.base_width,
                base_height: video.base_height,
                output_width: video.output_width,
                output_height: video.output_height,
            })
        })
    }

    fn stream_service_settings(
        &self,
    ) -> TransportFuture<'_, Result<ObsStreamServiceRecord, ObsReadFailure>> {
        Box::pin(async move {
            let service =
                request_with_read_deadline(self.client.config().stream_service_settings::<Value>())
                    .await?;
            Ok(ObsStreamServiceRecord {
                kind: service.r#type,
                settings: service.settings,
            })
        })
    }

    fn record_directory(&self) -> TransportFuture<'_, Result<ObsSensitiveString, ObsReadFailure>> {
        Box::pin(async move {
            request_with_read_deadline(self.client.config().record_directory())
                .await
                .map(ObsSensitiveString::new)
        })
    }

    fn vendor_presence<'a>(
        &'a self,
        vendor_name: &'a str,
    ) -> TransportFuture<'a, Result<ObsVendorPresenceRecord, ObsReadFailure>> {
        Box::pin(async move {
            const REQUEST: &str = "RetakeForgePresenceProbe";
            const NO_VENDOR: &str = "no vendor was found";
            const NO_REQUEST: &str = "no request was found";
            let request_data = serde_json::json!({});
            let general = self.client.general();
            let call = general.call_vendor_request::<_, Value>(CallVendorRequest {
                vendor_name,
                request_type: REQUEST,
                request_data: &request_data,
            });
            match tokio::time::timeout(REQUEST_DEADLINE, call).await {
                Err(_) => Err(ObsReadFailure::Timeout),
                Ok(Ok(_)) => Ok(ObsVendorPresenceRecord::Unknown),
                Ok(Err(obws::Error::Api {
                    code: obws::responses::StatusCode::ResourceNotFound,
                    message,
                })) => {
                    let message = message.unwrap_or_default().to_lowercase();
                    if message.contains(NO_VENDOR) {
                        Ok(ObsVendorPresenceRecord::Absent)
                    } else if message.contains(NO_REQUEST) {
                        Ok(ObsVendorPresenceRecord::Present)
                    } else {
                        Ok(ObsVendorPresenceRecord::Unknown)
                    }
                }
                Ok(Err(obws::Error::Disconnected)) => Err(ObsReadFailure::Disconnected),
                Ok(Err(obws::Error::DeserializeResponse(_))) => Err(ObsReadFailure::Unrecognized),
                Ok(Err(_)) => Err(ObsReadFailure::RequestFailed),
            }
        })
    }
}

impl ObsMutationTransport for ProductionObsTransport {
    fn create_scene<'a>(&'a self, name: &'a str) -> TransportFuture<'a, CreateAttempt> {
        Box::pin(async move {
            match tokio::time::timeout(REQUEST_DEADLINE, self.client.scenes().create(name)).await {
                Ok(result) => classify_create_result(result),
                Err(_) => CreateAttempt::Indeterminate,
            }
        })
    }

    fn set_current_scene<'a>(&'a self, target: &'a str) -> TransportFuture<'a, SetAttempt> {
        Box::pin(async move {
            match tokio::time::timeout(
                REQUEST_DEADLINE,
                self.client.scenes().set_current_program_scene(target),
            )
            .await
            {
                Ok(Ok(())) => SetAttempt::Accepted,
                Ok(Err(obws::Error::Api { .. })) | Ok(Err(obws::Error::SerializeMessage(_))) => {
                    SetAttempt::NotSent
                }
                Ok(Err(_)) | Err(_) => SetAttempt::Indeterminate,
            }
        })
    }
}

pub(crate) fn subscription_mask() -> EventSubscription {
    EventSubscription::GENERAL
        | EventSubscription::CONFIG
        | EventSubscription::SCENES
        | EventSubscription::OUTPUTS
}

fn map_obs_event(event: Event) -> ObsSessionEvent {
    match event {
        Event::CurrentProgramSceneChanged { id } => {
            ObsSessionEvent::CurrentProgramSceneChanged(SceneIdentity {
                name: id.name,
                uuid: Some(id.uuid.to_string()),
            })
        }
        Event::SceneCreated {
            id,
            is_group: false,
        } => ObsSessionEvent::SceneInventoryChanged(SceneInventoryMutation::Created {
            name: id.name,
        }),
        Event::SceneRemoved {
            id,
            is_group: false,
        } => ObsSessionEvent::SceneInventoryChanged(SceneInventoryMutation::Removed {
            name: id.name,
        }),
        Event::SceneNameChanged {
            old_name, new_name, ..
        } => ObsSessionEvent::SceneInventoryChanged(SceneInventoryMutation::Renamed {
            old_name,
            new_name,
        }),
        Event::SceneListChanged { scenes } => {
            ObsSessionEvent::SceneInventoryChanged(SceneInventoryMutation::ListChanged {
                available_scenes: scenes.into_iter().map(|scene| scene.name).collect(),
            })
        }
        Event::CurrentSceneCollectionChanging { name } => {
            ObsSessionEvent::SceneCollectionChanging { name }
        }
        Event::CurrentSceneCollectionChanged { name } => match SceneCollectionIdentity::new(name) {
            Ok(identity) => ObsSessionEvent::SceneCollectionChanged(identity),
            Err(_) => ObsSessionEvent::Disconnected,
        },
        Event::SceneCollectionListChanged { collections } => {
            ObsSessionEvent::SceneCollectionListChanged { collections }
        }
        Event::CurrentProfileChanging { name } => ObsSessionEvent::ProfileChanging { name },
        Event::CurrentProfileChanged { name } => ObsSessionEvent::ProfileChanged { name },
        Event::ProfileListChanged { profiles } => ObsSessionEvent::ProfileListChanged { profiles },
        Event::RecordStateChanged {
            active,
            state,
            path,
        } => ObsSessionEvent::RecordStateChanged {
            active,
            state: state.into(),
            path: path.map(ObsOutputPath::new),
        },
        Event::StreamStateChanged { active, state } => ObsSessionEvent::StreamStateChanged {
            active,
            state: state.into(),
        },
        Event::ExitStarted | Event::ServerStopping | Event::ServerStopped => {
            ObsSessionEvent::Disconnected
        }
        _ => ObsSessionEvent::Other,
    }
}

fn classify_create_result<T>(result: Result<T, obws::Error>) -> CreateAttempt {
    match result {
        Ok(_) => CreateAttempt::Accepted,
        Err(obws::Error::Api {
            code: obws::responses::StatusCode::ResourceAlreadyExists,
            ..
        }) => CreateAttempt::Rejected(CreateRejection::Collision),
        Err(obws::Error::Api { .. }) | Err(obws::Error::SerializeMessage(_)) => {
            CreateAttempt::Rejected(CreateRejection::Other)
        }
        Err(_) => CreateAttempt::Indeterminate,
    }
}

pub(crate) async fn request_with_deadline<T, F>(operation: &str, future: F) -> Result<T, String>
where
    F: Future<Output = Result<T, obws::Error>>,
{
    match tokio::time::timeout(REQUEST_DEADLINE, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            tracing::warn!(target: "retakeforge::obs", "monitor-follow {operation} failed: {error}");
            Err(format!("OBS did not complete the {operation} request."))
        }
        Err(_) => {
            tracing::warn!(target: "retakeforge::obs", "monitor-follow {operation} timed out");
            Err(format!(
                "OBS did not answer the {operation} request in time."
            ))
        }
    }
}

async fn request_with_read_deadline<T, F>(future: F) -> Result<T, ObsReadFailure>
where
    F: Future<Output = Result<T, obws::Error>>,
{
    match tokio::time::timeout(REQUEST_DEADLINE, future).await {
        Err(_) => Err(ObsReadFailure::Timeout),
        Ok(Ok(value)) => Ok(value),
        Ok(Err(obws::Error::Disconnected)) => Err(ObsReadFailure::Disconnected),
        Ok(Err(obws::Error::DeserializeResponse(_))) => Err(ObsReadFailure::Unrecognized),
        Ok(Err(_)) => Err(ObsReadFailure::RequestFailed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_mask_is_the_minimal_monitor_follow_set() {
        let mask = subscription_mask();
        assert_eq!(
            mask.bits(),
            (EventSubscription::GENERAL
                | EventSubscription::CONFIG
                | EventSubscription::SCENES
                | EventSubscription::OUTPUTS)
                .bits()
        );
        assert_eq!(
            mask.bits() & EventSubscription::INPUT_VOLUME_METERS.bits(),
            0
        );
        assert_eq!(
            mask.bits() & EventSubscription::INPUT_ACTIVE_STATE_CHANGED.bits(),
            0
        );
        assert_eq!(
            mask.bits() & EventSubscription::INPUT_SHOW_STATE_CHANGED.bits(),
            0
        );
        assert_eq!(
            mask.bits() & EventSubscription::SCENE_ITEM_TRANSFORM_CHANGED.bits(),
            0
        );
    }

    #[test]
    fn sensitive_obs_text_is_redacted_from_debug() {
        let value = ObsSensitiveString::new("Private Source Label");
        let debug = format!("{value:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("Private Source Label"));
    }

    #[test]
    fn create_result_preserves_collision_rejection_and_uncertainty() {
        assert_eq!(classify_create_result(Ok(())), CreateAttempt::Accepted);
        assert_eq!(
            classify_create_result::<()>(Err(obws::Error::Api {
                code: obws::responses::StatusCode::ResourceAlreadyExists,
                message: None,
            })),
            CreateAttempt::Rejected(CreateRejection::Collision)
        );
        assert_eq!(
            classify_create_result::<()>(Err(obws::Error::Disconnected)),
            CreateAttempt::Indeterminate
        );
    }

    #[test]
    fn event_mapping_preserves_profile_and_output_evidence() {
        let profile: Event = serde_json::from_value(serde_json::json!({
            "eventType": "CurrentProfileChanged",
            "eventData": { "profileName": "Profile A" }
        }))
        .unwrap();
        assert_eq!(
            map_obs_event(profile),
            ObsSessionEvent::ProfileChanged {
                name: "Profile A".to_string(),
            }
        );

        let stream: Event = serde_json::from_value(serde_json::json!({
            "eventType": "StreamStateChanged",
            "eventData": {
                "outputActive": true,
                "outputState": "OBS_WEBSOCKET_OUTPUT_RECONNECTED"
            }
        }))
        .unwrap();
        assert_eq!(
            map_obs_event(stream),
            ObsSessionEvent::StreamStateChanged {
                active: true,
                state: ObsOutputState::Reconnected,
            }
        );

        let record: Event = serde_json::from_value(serde_json::json!({
            "eventType": "RecordStateChanged",
            "eventData": {
                "outputActive": false,
                "outputState": "OBS_WEBSOCKET_OUTPUT_STOPPED",
                "outputPath": "/sensitive/recording.mkv"
            }
        }))
        .unwrap();
        assert_eq!(
            map_obs_event(record),
            ObsSessionEvent::RecordStateChanged {
                active: false,
                state: ObsOutputState::Stopped,
                path: Some(ObsOutputPath::new("/sensitive/recording.mkv".to_string())),
            }
        );
        assert!(!format!(
            "{:?}",
            map_obs_event(
                serde_json::from_value::<Event>(serde_json::json!({
                    "eventType": "RecordStateChanged",
                    "eventData": {
                        "outputActive": false,
                        "outputState": "OBS_WEBSOCKET_OUTPUT_STOPPED",
                        "outputPath": "/sensitive/recording.mkv"
                    }
                }))
                .unwrap()
            )
        )
        .contains("/sensitive/recording.mkv"));
    }
}
