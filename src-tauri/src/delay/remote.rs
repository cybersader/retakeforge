use super::playhead::VerifiedBinding;
use super::remote_http::{
    is_allowed_ipv4, start_listener, CommandSink, RemoteServerCore, RunningServer,
    REMOTE_CAPABILITIES,
};
use super::remote_wire::{
    PublicRemoteState, RemoteAck, RemoteControlReply, RemoteControlRequest, RemotePairingInfo,
    RemoteSaveStatus,
};
use crate::AppState;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tauri::{Emitter, Manager};

pub const REMOTE_COMMAND_EVENT: &str = "remote:command";

struct Runtime {
    server: RunningServer,
    advertised_host: String,
    port: u16,
}

pub struct Service {
    core: Arc<RemoteServerCore>,
    runtime: Mutex<Option<Runtime>>,
    last_bind_error: Mutex<Option<String>>,
}

impl Service {
    pub fn new() -> Self {
        Self {
            core: Arc::new(RemoteServerCore::new()),
            runtime: Mutex::new(None),
            last_bind_error: Mutex::new(None),
        }
    }

    pub fn is_running(&self) -> bool {
        self.runtime.lock().ok().is_some_and(|g| g.is_some())
    }

    #[cfg(test)]
    pub fn core(&self) -> Arc<RemoteServerCore> {
        Arc::clone(&self.core)
    }

    pub async fn start_with_sink(
        &self,
        bind_override: Option<&str>,
        sink: CommandSink,
    ) -> Result<SocketAddr, String> {
        self.core.set_dispatcher(Some(sink));
        if let Ok(guard) = self.runtime.lock() {
            if let Some(rt) = guard.as_ref() {
                return Ok(rt.server.local_addr);
            }
        }

        let (bind_addr, allow_override, override_host) = parse_bind_target(bind_override)?;
        {
            let mut auth = self
                .core
                .auth
                .lock()
                .map_err(|_| "Remote auth lock poisoned".to_string())?;
            auth.ensure_pairing(Instant::now())?;
        }
        let running = match start_listener(
            bind_addr,
            allow_override,
            override_host.clone(),
            Arc::clone(&self.core),
        )
        .await
        {
            Ok(server) => {
                if let Ok(mut err) = self.last_bind_error.lock() {
                    *err = None;
                }
                server
            }
            Err(error) => {
                if let Ok(mut err) = self.last_bind_error.lock() {
                    *err = Some(error.clone());
                }
                return Err(error);
            }
        };

        let local_addr = running.local_addr;
        let advertised_host = resolve_advertised_host(local_addr.ip(), override_host.as_deref());
        let port = local_addr.port();

        let mut replaced: Option<RunningServer> = None;
        if let Ok(mut guard) = self.runtime.lock() {
            if let Some(prev) = guard.replace(Runtime {
                server: running,
                advertised_host,
                port,
            }) {
                replaced = Some(prev.server);
            }
        }
        if let Some(prev) = replaced {
            prev.shutdown();
        }
        Ok(local_addr)
    }

    pub fn stop(&self) {
        let _ = self.core.revoke_all(false);
        self.core.set_dispatcher(None);
        if let Ok(mut guard) = self.runtime.lock() {
            if let Some(rt) = guard.take() {
                rt.server.shutdown();
            }
        }
    }

    pub fn shutdown(&self) {
        self.stop();
    }

    pub fn rotate_pairing(&self) -> Result<(), String> {
        let mut auth = self
            .core
            .auth
            .lock()
            .map_err(|_| "Remote auth lock poisoned".to_string())?;
        auth.rotate_pairing(Instant::now())?;
        Ok(())
    }

    pub fn revoke_all(&self) -> Result<u64, String> {
        let keep_pairing = self.is_running();
        self.core.revoke_all(keep_pairing)
    }

    pub fn publish_state(&self, state: PublicRemoteState) -> Result<(), String> {
        self.core.publish_state(state)
    }

    pub fn ack_command(&self, ack: RemoteAck) -> Result<(), String> {
        self.core.ack_command(ack)
    }

    pub fn report_save_outcome(&self, status: RemoteSaveStatus) -> Result<(), String> {
        self.core.report_save_outcome(status).map(|_| ())
    }

    pub fn status_reply(&self, include_pairing: bool) -> RemoteControlReply {
        let now = Instant::now();
        let (enabled, advertised_host, port) = match self.runtime.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(rt) => (true, Some(rt.advertised_host.clone()), rt.port),
                None => (false, None, 0),
            },
            Err(_) => (false, None, 0),
        };
        let bind_error = self.last_bind_error.lock().ok().and_then(|g| g.clone());
        let (connected_count, revocation_epoch, pairing_snap) = match self.core.auth.lock() {
            Ok(mut auth) => {
                let count = auth.connected_count(now);
                let epoch = auth.revocation_epoch();
                let snap = if enabled && include_pairing {
                    auth.ensure_pairing(now).ok()
                } else {
                    None
                };
                (count, epoch, snap)
            }
            Err(_) => (0, 0, None),
        };
        let pairing = match (advertised_host, pairing_snap) {
            (Some(host), Some(snap)) => {
                let base_url = format!("http://{host}:{port}");
                let url = format!("{base_url}/#t={}", snap.qr_token);
                Some(RemotePairingInfo {
                    url,
                    base_url,
                    manual_code: snap.manual_code,
                    token_expires_in_secs: snap.token_expires_in_secs,
                    code_expires_in_secs: snap.code_expires_in_secs,
                    capabilities: REMOTE_CAPABILITIES
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect(),
                })
            }
            _ => None,
        };
        RemoteControlReply::Status {
            enabled,
            connected_count,
            revocation_epoch,
            pairing,
            bind_error,
        }
    }
}

fn parse_bind_target(raw: Option<&str>) -> Result<(SocketAddr, bool, Option<String>), String> {
    let Some(spec) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            false,
            None,
        ));
    };
    let addr: SocketAddr = spec
        .parse()
        .map_err(|_| format!("Invalid RETAKEFORGE_REMOTE_BIND address: {spec}"))?;
    let override_host = match addr.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => None,
        IpAddr::V4(v4) => Some(v4.to_string()),
        IpAddr::V6(v6) if v6.is_unspecified() => None,
        IpAddr::V6(v6) => Some(format!("[{v6}]")),
    };
    Ok((addr, true, override_host))
}

fn resolve_advertised_host(bound_ip: IpAddr, override_host: Option<&str>) -> String {
    if let Some(h) = override_host {
        return h.to_string();
    }
    match bound_ip {
        IpAddr::V4(v4) if !v4.is_unspecified() => v4.to_string(),
        _ => discover_lan_ipv4().to_string(),
    }
}

fn ipv4_priority(ip: Ipv4Addr) -> u8 {
    let o = ip.octets();
    if o[0] == 192 && o[1] == 168 {
        4
    } else if o[0] == 10 {
        3
    } else if o[0] == 172 && (16..=31).contains(&o[1]) {
        3
    } else if o[0] == 100 && (64..=127).contains(&o[1]) {
        2
    } else if o[0] == 169 && o[1] == 254 {
        1
    } else {
        0
    }
}

#[cfg(target_os = "linux")]
pub fn discover_lan_ipv4() -> Ipv4Addr {
    let mut best: Option<(u8, Ipv4Addr)> = None;
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs allocates a linked list freed unconditionally by freeifaddrs below.
    if unsafe { libc::getifaddrs(&mut ifap) } == 0 && !ifap.is_null() {
        let mut cur = ifap;
        while !cur.is_null() {
            // SAFETY: cur is a valid node in the getifaddrs list.
            let ifa = unsafe { &*cur };
            let flags = ifa.ifa_flags as i32;
            let is_up = (flags & libc::IFF_UP) != 0;
            let is_loopback = (flags & libc::IFF_LOOPBACK) != 0;
            if is_up && !is_loopback && !ifa.ifa_addr.is_null() {
                // SAFETY: checking sa_family before casting to sockaddr_in.
                let family = unsafe { (*ifa.ifa_addr).sa_family as i32 };
                if family == libc::AF_INET {
                    // SAFETY: family == AF_INET guarantees sockaddr_in layout.
                    let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    let prio = ipv4_priority(ip);
                    if prio > 0 && best.is_none_or(|(bp, _)| prio > bp) {
                        best = Some((prio, ip));
                    }
                }
            }
            cur = ifa.ifa_next;
        }
        // SAFETY: freeing the list returned by getifaddrs.
        unsafe { libc::freeifaddrs(ifap) };
    }
    if let Some((_, ip)) = best {
        return ip;
    }
    udp_fallback_ipv4().unwrap_or(Ipv4Addr::LOCALHOST)
}

#[cfg(not(target_os = "linux"))]
pub fn discover_lan_ipv4() -> Ipv4Addr {
    udp_fallback_ipv4().unwrap_or(Ipv4Addr::LOCALHOST)
}

fn udp_fallback_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // Offline-safe route table lookup without transmitting any packet.
    sock.connect((Ipv4Addr::new(10, 255, 255, 255), 1)).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && is_allowed_ipv4(v4) => Some(v4),
        _ => None,
    }
}

pub fn make_tauri_sink(app: tauri::AppHandle) -> CommandSink {
    Arc::new(move |envelope| {
        let _ = app.emit(REMOTE_COMMAND_EVENT, &envelope);
    })
}

pub fn env_bind_override() -> Option<String> {
    std::env::var("RETAKEFORGE_REMOTE_BIND")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[tauri::command]
pub async fn remote_control(
    request: RemoteControlRequest,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> RemoteControlReply {
    let state = window.state::<AppState>();
    let Some(pilot) = &state.pilot else {
        return RemoteControlReply::Disabled {
            reason: "not_pilot".into(),
        };
    };

    match request {
        RemoteControlRequest::Stop {} => {
            if VerifiedBinding::verify(&window).is_none() {
                return RemoteControlReply::Blocked {
                    code: "denied".into(),
                };
            }
            pilot.remote.stop();
            pilot.remote.status_reply(false)
        }
        RemoteControlRequest::RevokeAll {} => {
            if VerifiedBinding::verify(&window).is_none() {
                return RemoteControlReply::Blocked {
                    code: "denied".into(),
                };
            }
            let _ = pilot.remote.revoke_all();
            let private =
                VerifiedBinding::verify_review(&window).is_some_and(|b| b.private_review_allowed());
            pilot.remote.status_reply(private)
        }
        RemoteControlRequest::Status {} => {
            let Some(binding) = VerifiedBinding::verify_review(&window) else {
                return RemoteControlReply::Blocked {
                    code: "denied".into(),
                };
            };
            if !binding.private_review_allowed() {
                let _ = pilot.remote.rotate_pairing();
                return RemoteControlReply::Blocked {
                    code: "mirrored_display".into(),
                };
            }
            pilot.remote.status_reply(true)
        }
        RemoteControlRequest::Start {} => {
            let Some(binding) = VerifiedBinding::verify_review(&window) else {
                return RemoteControlReply::Blocked {
                    code: "denied".into(),
                };
            };
            if !binding.private_review_allowed() {
                let _ = pilot.remote.rotate_pairing();
                return RemoteControlReply::Blocked {
                    code: "mirrored_display".into(),
                };
            }
            let bind_override = env_bind_override();
            let _ = pilot
                .remote
                .start_with_sink(bind_override.as_deref(), make_tauri_sink(app))
                .await
                .inspect_err(|_| tracing::warn!(name: "rf.remote_failed", code="listener"));
            pilot.remote.status_reply(true)
        }
        RemoteControlRequest::RotatePairing {} => {
            let Some(binding) = VerifiedBinding::verify_review(&window) else {
                return RemoteControlReply::Blocked {
                    code: "denied".into(),
                };
            };
            if !binding.private_review_allowed() {
                let _ = pilot.remote.rotate_pairing();
                return RemoteControlReply::Blocked {
                    code: "mirrored_display".into(),
                };
            }
            let _ = pilot.remote.rotate_pairing();
            pilot.remote.status_reply(true)
        }
    }
}

#[tauri::command]
pub async fn remote_publish_state(
    state: PublicRemoteState,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    if VerifiedBinding::verify(&window).is_none() {
        return Err("Untrusted pilot window".into());
    }
    let app_state = window.state::<AppState>();
    let Some(pilot) = &app_state.pilot else {
        return Err("Not pilot".into());
    };
    pilot.remote.publish_state(state)
}

#[tauri::command]
pub async fn remote_ack_command(
    ack: RemoteAck,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    if VerifiedBinding::verify(&window).is_none() {
        return Err("Untrusted pilot window".into());
    }
    let state = window.state::<AppState>();
    let Some(pilot) = &state.pilot else {
        return Err("Not pilot".into());
    };
    pilot.remote.ack_command(ack)
}

#[tauri::command]
pub async fn remote_report_save_outcome(
    status: RemoteSaveStatus,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    if VerifiedBinding::verify(&window).is_none() {
        return Err("Untrusted pilot window".into());
    }
    let state = window.state::<AppState>();
    let Some(pilot) = &state.pilot else {
        return Err("Not pilot".into());
    };
    pilot.remote.report_save_outcome(status)
}
