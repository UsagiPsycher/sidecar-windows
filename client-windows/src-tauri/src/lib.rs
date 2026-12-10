//! Tauri backend of the Windows client. Networking lives in `scw-client-core`; this file wires it
//! to the WebView:
//!
//! - Tauri commands for everything the UI asks for (hosts, connect, resize, settings);
//! - Tauri events `hosts` and `session` for what happens on the network;
//! - a WebSocket on 127.0.0.1 that carries video frames to the WebView and input back. It avoids
//!   the Tauri IPC for the two high-rate streams. A random token in the URL keeps other local
//!   processes out.

mod media;
mod settings;

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use scw_client_core::discovery::{self, DiscoveryEvent, HostInfo};
use scw_client_core::{connect, ClientIdentity, ConnectError, Session, SessionEvent};
use scw_proto::control::{ClientMessage, DisplayConfig};
use serde::Serialize;
use settings::Settings;
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Default)]
struct Active {
    session: Option<Session>,
    /// Bumped on every connect, so a late event from an old session is ignored.
    generation: u64,
}

pub struct AppState {
    settings: Mutex<Settings>,
    hosts: Mutex<BTreeMap<String, HostInfo>>,
    active: Mutex<Active>,
    media: media::MediaServer,
    /// Keeps the mDNS browser alive for the life of the app.
    mdns: Mutex<Option<mdns_sd::ServiceDaemon>>,
}

#[derive(Serialize, Clone)]
struct ErrorInfo {
    code: String,
    message: String,
}

impl From<ConnectError> for ErrorInfo {
    fn from(e: ConnectError) -> Self {
        let code = match &e {
            ConnectError::Refused { code, .. } => {
                serde_json::to_value(code).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
            }
            ConnectError::Timeout => "timeout".into(),
            ConnectError::Io(_) => "unreachable".into(),
            ConnectError::Protocol(_) => "protocol".into(),
        };
        ErrorInfo { code, message: e.to_string() }
    }
}

#[derive(Serialize, Clone)]
struct ConnectedInfo {
    host_name: String,
    address: String,
}

#[derive(Serialize, Clone)]
struct MediaInfo {
    port: u16,
    token: String,
}

#[tauri::command]
fn media_endpoint(state: State<'_, Arc<AppState>>) -> MediaInfo {
    MediaInfo { port: state.media.port, token: state.media.token.clone() }
}

#[tauri::command]
fn get_settings(state: State<'_, Arc<AppState>>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(app: AppHandle, state: State<'_, Arc<AppState>>, settings: Settings) -> Result<(), String> {
    let mut current = state.settings.lock().unwrap();
    let client_id = current.client_id.clone();
    *current = Settings { client_id, ..settings };
    state.media.set_swap_ctrl_cmd(current.swap_ctrl_cmd);
    current.save(&app).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_hosts(state: State<'_, Arc<AppState>>) -> Vec<HostInfo> {
    state.hosts.lock().unwrap().values().cloned().collect()
}

/// Turns what the user picked or typed into socket addresses to try, in order.
async fn resolve(state: &AppState, target: &str) -> Result<Vec<SocketAddr>, ErrorInfo> {
    if let Some(h) = state.hosts.lock().unwrap().get(target) {
        return Ok(h.addresses.iter().map(|ip| SocketAddr::new(*ip, h.port)).collect());
    }
    let target = target.trim();
    if let Ok(addr) = target.parse::<SocketAddr>() {
        return Ok(vec![addr]);
    }
    if let Ok(ip) = target.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, scw_proto::DEFAULT_CONTROL_PORT)]);
    }
    let with_port = if target.contains(':') { target.to_string() } else { format!("{target}:{}", scw_proto::DEFAULT_CONTROL_PORT) };
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host(with_port)
        .await
        .map_err(|e| ErrorInfo { code: "unreachable".into(), message: format!("{target}: {e}") })?
        .collect();
    if addrs.is_empty() {
        return Err(ErrorInfo { code: "unreachable".into(), message: format!("{target}: no address") });
    }
    Ok(addrs)
}

#[tauri::command]
async fn connect_host(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    target: String,
    pin: Option<String>,
) -> Result<ConnectedInfo, ErrorInfo> {
    let state = state.inner().clone();
    disconnect_inner(&state);
    let addrs = resolve(&state, &target).await?;
    let identity = {
        let s = state.settings.lock().unwrap();
        ClientIdentity {
            client_id: s.client_id.clone(),
            client_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into()),
            app_version: env!("CARGO_PKG_VERSION").into(),
        }
    };
    let pin = pin.filter(|p| !p.trim().is_empty()).map(|p| p.trim().to_string());

    let mut last_err = ErrorInfo { code: "unreachable".into(), message: "no address".into() };
    for addr in addrs {
        match connect(addr, pin.clone(), &identity).await {
            Ok(c) => {
                let generation = {
                    let mut active = state.active.lock().unwrap();
                    active.generation += 1;
                    active.session = Some(c.session.clone());
                    active.generation
                };
                {
                    let mut s = state.settings.lock().unwrap();
                    s.remember(&target);
                    let _ = s.save(&app);
                }
                state.media.attach(c.session.clone(), c.frames);
                spawn_event_forwarder(app.clone(), state.clone(), c.events, generation);
                return Ok(ConnectedInfo { host_name: c.host_name, address: addr.to_string() });
            }
            // A refusal is final; an unreachable address may have a sibling that works.
            Err(e @ ConnectError::Refused { .. }) => return Err(e.into()),
            Err(e) => last_err = e.into(),
        }
    }
    Err(last_err)
}

fn spawn_event_forwarder(
    app: AppHandle,
    state: Arc<AppState>,
    mut events: tokio::sync::mpsc::UnboundedReceiver<SessionEvent>,
    generation: u64,
) {
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = events.recv().await {
            let closed = matches!(ev, SessionEvent::Closed { .. });
            if state.active.lock().unwrap().generation != generation {
                return;
            }
            let _ = app.emit("session", &ev);
            if closed {
                let mut active = state.active.lock().unwrap();
                if active.generation == generation {
                    active.session = None;
                }
                return;
            }
        }
    });
}

fn disconnect_inner(state: &AppState) {
    if let Some(s) = state.active.lock().unwrap().session.take() {
        s.close();
    }
    state.media.detach();
}

#[tauri::command]
fn disconnect(state: State<'_, Arc<AppState>>) {
    disconnect_inner(&state);
}

/// Called by the UI when the stream area changes size (debounced on the UI side).
#[tauri::command]
fn set_display(state: State<'_, Arc<AppState>>, width: u32, height: u32, scale: u32) -> Result<DisplayConfig, String> {
    let (refresh, bitrate) = {
        let s = state.settings.lock().unwrap();
        (s.refresh_hz, s.bitrate_kbps)
    };
    let cfg = DisplayConfig::from_window(width, height, scale, refresh, bitrate);
    let active = state.active.lock().unwrap();
    let session = active.session.as_ref().ok_or("not connected")?;
    session.send(ClientMessage::DisplayConfig(cfg));
    Ok(cfg)
}

fn start_discovery(app: AppHandle, state: Arc<AppState>) {
    // For automated UI tests: browsing binds UDP 5353, which can make Windows ask about the firewall.
    if std::env::var_os("SCW_NO_MDNS").is_some() {
        return;
    }
    let Ok((daemon, mut rx)) = discovery::browse() else {
        log::warn!("mDNS browsing unavailable; manual addresses still work");
        return;
    };
    *state.mdns.lock().unwrap() = Some(daemon);
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = rx.recv().await {
            {
                let mut hosts = state.hosts.lock().unwrap();
                match ev {
                    DiscoveryEvent::Found(h) => {
                        hosts.insert(h.fullname.clone(), h);
                    }
                    DiscoveryEvent::Lost { fullname } => {
                        hosts.remove(&fullname);
                    }
                }
            }
            let list: Vec<HostInfo> = state.hosts.lock().unwrap().values().cloned().collect();
            let _ = app.emit("hosts", list);
        }
    });
}

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let settings = Settings::load(app.handle());
            let media = tauri::async_runtime::block_on(media::MediaServer::start(settings.swap_ctrl_cmd))?;
            let state = Arc::new(AppState {
                settings: Mutex::new(settings),
                hosts: Mutex::new(BTreeMap::new()),
                active: Mutex::new(Active::default()),
                media,
                mdns: Mutex::new(None),
            });
            app.manage(state.clone());
            start_discovery(app.handle().clone(), state);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                if let Some(state) = window.try_state::<Arc<AppState>>() {
                    disconnect_inner(&state);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            media_endpoint,
            get_settings,
            save_settings,
            list_hosts,
            connect_host,
            disconnect,
            set_display
        ])
        .run(tauri::generate_context!())
        .expect("error while running the app");
}
