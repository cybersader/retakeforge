// RetakeForge KWin sensor. Emit-only: no OBS names, credentials, mappings, or scene actions.
var rfProtocolVersion = 1;
var rfService = "com.retakeforge.MonitorFollow";
var rfPath = "/com/retakeforge/MonitorFollow";
var rfInterface = "com.retakeforge.MonitorFollow";
var rfAdapterInstance = "kwin-script-v1";
var rfSessionNonce = "0";
var rfSensorNonce = "0";
var rfTopologyRevision = "0";
var rfSequence = 0;
var rfReady = false;
var rfTopologyPending = false;
var rfHeartbeatTimer;
var rfConnectedScreens = [];

function rfTopology() {
    return JSON.stringify({
        protocolVersion: rfProtocolVersion,
        outputs: workspace.screens.map(function (screen) {
            return {
                outputId: String(screen.name || ""),
                manufacturer: screen.manufacturer ? String(screen.manufacturer) : null,
                model: screen.model ? String(screen.model) : null,
                serialNumber: screen.serialNumber ? String(screen.serialNumber) : null,
                logicalBounds: {
                    x: screen.geometry.x,
                    y: screen.geometry.y,
                    width: screen.geometry.width,
                    height: screen.geometry.height
                },
                devicePixelRatio: screen.devicePixelRatio
            };
        })
    });
}

function rfApplyHandshake(responseJson) {
    try {
        var response = JSON.parse(responseJson);
        if (!response.accepted) {
            rfReady = false;
            return;
        }
        rfSessionNonce = response.sessionNonce;
        rfSensorNonce = response.sensorNonce;
        rfTopologyRevision = response.topologyRevision;
        rfSequence = 0;
        rfReady = true;
        if (rfHeartbeatTimer) {
            rfHeartbeatTimer.interval = response.heartbeatIntervalMs;
        }
    } catch (error) {
        rfReady = false;
    }
}

function rfBegin() {
    rfReady = false;
    callDBus(
        rfService,
        rfPath,
        rfInterface,
        "Begin",
        rfProtocolVersion,
        rfAdapterInstance,
        rfTopology(),
        function (responseJson) {
            rfApplyHandshake(responseJson);
        }
    );
}

function rfObserve() {
    if (!rfReady || rfTopologyPending) {
        return;
    }
    rfSequence += 1;
    callDBus(
        rfService,
        rfPath,
        rfInterface,
        "Observe",
        String(rfSessionNonce),
        String(rfSensorNonce),
        String(rfSequence),
        String(rfTopologyRevision),
        workspace.cursorPos.x,
        workspace.cursorPos.y,
        function () {}
    );
}

function rfHeartbeat() {
    if (rfTopologyPending) {
        rfRequestTopologyChanged();
        return;
    }
    if (!rfReady) {
        rfBegin();
        return;
    }
    callDBus(
        rfService,
        rfPath,
        rfInterface,
        "Heartbeat",
        String(rfSessionNonce),
        String(rfSensorNonce),
        String(rfTopologyRevision),
        function (accepted) {
            if (accepted !== true) {
                rfReady = false;
            }
        }
    );
}

function rfConnectScreenSignals() {
    rfConnectedScreens = workspace.screens.slice();
    rfConnectedScreens.forEach(function (screen) {
        if (screen.changed) {
            screen.changed.connect(rfTopologyChanged);
        }
        if (screen.geometryChanged) {
            screen.geometryChanged.connect(rfTopologyChanged);
        }
        if (screen.scaleChanged) {
            screen.scaleChanged.connect(rfTopologyChanged);
        }
    });
}

function rfRequestTopologyChanged() {
    callDBus(
        rfService,
        rfPath,
        rfInterface,
        "TopologyChanged",
        String(rfSessionNonce),
        String(rfSensorNonce),
        String(rfTopologyRevision),
        rfTopology(),
        function (responseJson) {
            rfConnectScreenSignals();
            rfApplyHandshake(responseJson);
            rfTopologyPending = false;
        }
    );
}

function rfTopologyChanged() {
    if (rfTopologyPending) {
        return;
    }
    rfTopologyPending = true;
    rfReady = false;
    rfRequestTopologyChanged();
}

workspace.cursorPosChanged.connect(rfObserve);
workspace.screensChanged.connect(rfTopologyChanged);
rfConnectScreenSignals();

rfHeartbeatTimer = new QTimer();
rfHeartbeatTimer.interval = 400;
rfHeartbeatTimer.singleShot = false;
rfHeartbeatTimer.timeout.connect(rfHeartbeat);
rfHeartbeatTimer.start();
rfBegin();
