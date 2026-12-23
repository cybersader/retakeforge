//! Monitor-follow policy adapter over the shared OBS transport foundation.

use super::controller::{SafetyState, StreamSafety};
use crate::obs_session::{
    ConnectFuture, ConnectedObsSession, ObsConnector, ObsMutationTransport, ObsReadTransport,
    ProductionObsConnector, ProductionObsTransport, SceneCollectionIdentity, SceneIdentity,
    TransportFuture,
};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReconciliationSnapshot {
    pub scene_collection_identity: SceneCollectionIdentity,
    pub current_scene: SceneIdentity,
    pub available_scenes: BTreeSet<String>,
    pub safety: SafetyState,
}

pub(crate) trait ObsTransport: ObsReadTransport + ObsMutationTransport {
    fn reconcile(
        &self,
        assignment_active: bool,
    ) -> TransportFuture<'_, Result<ReconciliationSnapshot, String>>;
    fn safety(&self, assignment_active: bool) -> TransportFuture<'_, Result<SafetyState, String>>;
    fn stream_safety(&self) -> TransportFuture<'_, StreamSafety>;
}

impl ObsTransport for ProductionObsTransport {
    fn reconcile(
        &self,
        assignment_active: bool,
    ) -> TransportFuture<'_, Result<ReconciliationSnapshot, String>> {
        Box::pin(async move {
            let scene_collection_identity = self.current_scene_collection().await?;
            let current_scene = self.current_scene().await?;
            let available_scenes = self.available_scenes().await?;
            let safety = self.safety(assignment_active).await?;
            Ok(ReconciliationSnapshot {
                scene_collection_identity,
                current_scene,
                available_scenes,
                safety,
            })
        })
    }

    fn safety(&self, assignment_active: bool) -> TransportFuture<'_, Result<SafetyState, String>> {
        Box::pin(async move {
            let recording = crate::obs_session::request_with_deadline(
                "recording status",
                self.client.recording().status(),
            )
            .await?;
            let streaming = crate::obs_session::request_with_deadline(
                "streaming status",
                self.client.streaming().status(),
            )
            .await?;
            let stream = if streaming.active {
                stream_safety(&self.client, self.rtmp_port).await
            } else {
                StreamSafety::Inactive
            };
            Ok(SafetyState {
                assignment_active,
                obs_file_recording: recording.active,
                stream,
            })
        })
    }

    fn stream_safety(&self) -> TransportFuture<'_, StreamSafety> {
        Box::pin(async move { stream_safety(&self.client, self.rtmp_port).await })
    }
}

impl ObsConnector<dyn ObsTransport> for ProductionObsConnector {
    fn connect(&self) -> ConnectFuture<dyn ObsTransport> {
        let hub = Arc::clone(&self.hub);
        let rtmp_port = self.rtmp_port;
        Box::pin(async move {
            let connector = ProductionObsConnector::new(hub, rtmp_port);
            let transport = ProductionObsTransport::connect(&connector).await?;
            let events = transport.events()?;
            let transport: Arc<dyn ObsTransport> = transport;
            Ok(ConnectedObsSession { transport, events })
        })
    }
}

async fn stream_safety(client: &obws::Client, rtmp_port: u16) -> StreamSafety {
    let settings = crate::obs_session::request_with_deadline(
        "stream service settings",
        client
            .config()
            .stream_service_settings::<serde_json::Value>(),
    )
    .await;
    let Ok(settings) = settings else {
        return StreamSafety::Unknown;
    };
    if settings.r#type != "rtmp_custom" {
        return StreamSafety::External;
    }
    let Some(server) = settings
        .settings
        .get("server")
        .and_then(|value| value.as_str())
    else {
        return StreamSafety::Unknown;
    };
    if is_local_retakeforge_endpoint(server, rtmp_port) {
        StreamSafety::VerifiedLocal
    } else {
        StreamSafety::External
    }
}

pub(crate) fn is_local_retakeforge_endpoint(server: &str, rtmp_port: u16) -> bool {
    let normalized = server.trim().trim_end_matches('/').to_ascii_lowercase();
    [
        format!("rtmp://localhost:{rtmp_port}/live"),
        format!("rtmp://127.0.0.1:{rtmp_port}/live"),
        format!("rtmp://[::1]:{rtmp_port}/live"),
    ]
    .contains(&normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_stream_endpoint_requires_exact_loopback_ingest_path() {
        assert!(is_local_retakeforge_endpoint(
            "rtmp://localhost:1935/live",
            1935
        ));
        assert!(is_local_retakeforge_endpoint(
            "RTMP://127.0.0.1:1940/live/",
            1940
        ));
        assert!(!is_local_retakeforge_endpoint(
            "rtmp://localhost:1935/other",
            1935
        ));
        assert!(!is_local_retakeforge_endpoint(
            "rtmp://example.test:1935/live",
            1935
        ));
    }
}
