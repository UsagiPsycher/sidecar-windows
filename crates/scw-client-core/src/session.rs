//! One connection to a host: control channel, UDP video, keepalives.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use scw_proto::control::{self, ClientMessage, ErrorCode, FrameReader, HostMessage};
use scw_proto::video::{self, Datagram, Frame, Reassembler};
use scw_proto::PROTOCOL_VERSION;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_INTERVAL: Duration = Duration::from_secs(1);
const PING_INTERVAL: Duration = Duration::from_secs(1);
const STATS_INTERVAL: Duration = Duration::from_secs(2);
const EXPIRE_INTERVAL: Duration = Duration::from_millis(10);
const KEYFRAME_REQUEST_MIN_GAP: Duration = Duration::from_millis(200);
/// Frames waiting for the consumer. Past this the consumer is too slow: drop and resync.
const FRAME_QUEUE: usize = 32;

#[derive(Debug, Clone)]
pub struct ClientIdentity {
    pub client_id: String,
    pub client_name: String,
    pub app_version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEvent {
    DisplayReady {
        width: u32,
        height: u32,
        scale: u32,
        refresh_hz: u32,
    },
    /// Round-trip time of the control channel, from ping/pong.
    Rtt {
        ms: f64,
    },
    Stats {
        delivered: u64,
        lost: u64,
        discarded: u64,
        dropped_by_consumer: u64,
    },
    /// A non-fatal error reported by the host.
    HostError {
        code: ErrorCode,
        message: String,
    },
    /// The session is over. No more events follow.
    Closed {
        reason: String,
    },
}

#[derive(Debug)]
pub enum ConnectError {
    Io(std::io::Error),
    Timeout,
    /// The host refused the session (wrong PIN, busy, version).
    Refused {
        code: ErrorCode,
        message: String,
    },
    Protocol(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectError::Io(e) => write!(f, "{e}"),
            ConnectError::Timeout => write!(f, "the host did not answer"),
            ConnectError::Refused { message, .. } => write!(f, "{message}"),
            ConnectError::Protocol(m) => write!(f, "protocol error: {m}"),
        }
    }
}

impl std::error::Error for ConnectError {}

impl From<std::io::Error> for ConnectError {
    fn from(e: std::io::Error) -> Self {
        ConnectError::Io(e)
    }
}

pub struct Connected {
    pub session: Session,
    pub host_name: String,
    pub session_id: u32,
    /// Decodable frames, in order. The first one is a keyframe.
    pub frames: mpsc::Receiver<Frame>,
    pub events: mpsc::UnboundedReceiver<SessionEvent>,
}

/// Handle to a live session. Dropping it does not close the session; call [`Session::close`].
#[derive(Clone)]
pub struct Session {
    tx: mpsc::UnboundedSender<ClientMessage>,
}

impl Session {
    /// Queues a message on the control channel. Returns `false` once the session is closed.
    pub fn send(&self, msg: ClientMessage) -> bool {
        self.tx.send(msg).is_ok()
    }

    pub fn close(&self) {
        let _ = self.tx.send(ClientMessage::Bye { reason: "user".into() });
    }
}

async fn read_message(reader: &mut OwnedReadHalf, frames: &mut FrameReader) -> Result<HostMessage, ConnectError> {
    let mut buf = [0u8; 4096];
    loop {
        if let Some(body) = frames.next_body().map_err(|e| ConnectError::Protocol(e.to_string()))? {
            return control::decode(&body).map_err(|e| ConnectError::Protocol(e.to_string()));
        }
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            return Err(ConnectError::Io(std::io::ErrorKind::UnexpectedEof.into()));
        }
        frames.push(&buf[..n]);
    }
}

/// Connects, performs the hello exchange and starts the session tasks.
pub async fn connect(addr: SocketAddr, pin: Option<String>, identity: &ClientIdentity) -> Result<Connected, ConnectError> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await.map_err(|_| ConnectError::Timeout)??;
    stream.set_nodelay(true)?;
    let (mut reader, mut writer) = stream.into_split();
    let hello = ClientMessage::Hello {
        protocol: PROTOCOL_VERSION,
        client_id: identity.client_id.clone(),
        client_name: identity.client_name.clone(),
        app_version: identity.app_version.clone(),
        pin,
    };
    writer.write_all(&control::encode(&hello)).await?;

    let mut frames = FrameReader::new();
    let reply = tokio::time::timeout(CONNECT_TIMEOUT, async {
        loop {
            match read_message(&mut reader, &mut frames).await? {
                HostMessage::Unknown => continue,
                other => return Ok::<_, ConnectError>(other),
            }
        }
    })
    .await
    .map_err(|_| ConnectError::Timeout)??;

    let (host_name, session_id, udp_port) = match reply {
        HostMessage::HelloAck { protocol, host_name, session_id, udp_port, .. } => {
            if protocol != PROTOCOL_VERSION {
                return Err(ConnectError::Protocol(format!("host speaks protocol {protocol}")));
            }
            (host_name, session_id, udp_port)
        }
        HostMessage::Error { code, message } => return Err(ConnectError::Refused { code, message }),
        other => return Err(ConnectError::Protocol(format!("unexpected reply {other:?}"))),
    };

    let udp = Arc::new(bind_video_socket(addr.is_ipv4())?);
    let video_addr = SocketAddr::new(addr.ip(), udp_port);

    let (tx, rx) = mpsc::unbounded_channel();
    let (frame_tx, frame_rx) = mpsc::channel(FRAME_QUEUE);
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let started = Instant::now();

    let session = Session { tx: tx.clone() };
    tokio::spawn(run(Tasks { reader, frames, writer, rx, tx, udp, video_addr, session_id, frame_tx, event_tx, started }));
    Ok(Connected { session, host_name, session_id, frames: frame_rx, events: event_rx })
}

/// Keyframes arrive as a burst of hundreds of datagrams. Windows' default receive buffer
/// (64 KiB) overflows on them, so ask for a large one.
const UDP_RECV_BUFFER: usize = 8 << 20;

fn bind_video_socket(ipv4: bool) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let (domain, local): (Domain, IpAddr) =
        if ipv4 { (Domain::IPV4, Ipv4Addr::UNSPECIFIED.into()) } else { (Domain::IPV6, Ipv6Addr::UNSPECIFIED.into()) };
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if let Err(e) = socket.set_recv_buffer_size(UDP_RECV_BUFFER) {
        log::warn!("cannot enlarge the UDP receive buffer: {e}");
    }
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddr::new(local, 0).into())?;
    UdpSocket::from_std(socket.into())
}

struct Tasks {
    reader: OwnedReadHalf,
    frames: FrameReader,
    writer: OwnedWriteHalf,
    rx: mpsc::UnboundedReceiver<ClientMessage>,
    tx: mpsc::UnboundedSender<ClientMessage>,
    udp: Arc<UdpSocket>,
    video_addr: SocketAddr,
    session_id: u32,
    frame_tx: mpsc::Sender<Frame>,
    event_tx: mpsc::UnboundedSender<SessionEvent>,
    started: Instant,
}

fn micros(since: Instant) -> u64 {
    since.elapsed().as_micros() as u64
}

async fn run(t: Tasks) {
    let Tasks { mut reader, mut frames, mut writer, mut rx, tx, udp, video_addr, session_id, frame_tx, event_tx, started } = t;

    // Writer: everything queued on `tx` goes to the socket in order. A `bye` ends the session.
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let is_bye = matches!(msg, ClientMessage::Bye { .. });
            if writer.write_all(&control::encode(&msg)).await.is_err() {
                return "connection lost".to_string();
            }
            if is_bye {
                let _ = writer.shutdown().await;
                return "disconnected".to_string();
            }
        }
        "disconnected".to_string()
    });

    // Reader: host messages become events.
    let events = event_tx.clone();
    let rtt_bits = Arc::new(AtomicU64::new(0f64.to_bits()));
    let rtt_store = rtt_bits.clone();
    let reader_task = tokio::spawn(async move {
        loop {
            match read_message(&mut reader, &mut frames).await {
                Ok(HostMessage::DisplayReady { width, height, scale, refresh_hz, .. }) => {
                    let _ = events.send(SessionEvent::DisplayReady { width, height, scale, refresh_hz });
                }
                Ok(HostMessage::Pong { t_us, .. }) => {
                    let rtt = micros(started).saturating_sub(t_us) as f64 / 1000.0;
                    rtt_store.store(rtt.to_bits(), Ordering::Relaxed);
                    let _ = events.send(SessionEvent::Rtt { ms: rtt });
                }
                Ok(HostMessage::Error { code, message }) => {
                    if code.is_fatal() {
                        return message;
                    }
                    let _ = events.send(SessionEvent::HostError { code, message });
                }
                Ok(HostMessage::Bye { reason }) => return format!("host closed the session ({reason})"),
                Ok(HostMessage::HelloAck { .. }) | Ok(HostMessage::Unknown) => {}
                Err(ConnectError::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return "host closed the connection".into(),
                Err(e) => return e.to_string(),
            }
        }
    });

    // Video: receive, reassemble, probe, request keyframes.
    let video_tx = tx.clone();
    let video_events = event_tx.clone();
    let video_task = tokio::spawn(async move {
        let mut reasm = Reassembler::new(session_id);
        let mut buf = vec![0u8; 2048];
        let mut probe = tokio::time::interval(PROBE_INTERVAL);
        let mut expire = tokio::time::interval(EXPIRE_INTERVAL);
        let mut stats = tokio::time::interval(STATS_INTERVAL);
        let mut ping = tokio::time::interval(PING_INTERVAL);
        let mut ping_id = 0u32;
        let mut last_kf_request: Option<Instant> = None;
        let mut dropped_by_consumer = 0u64;
        let mut seen_video = false;
        loop {
            tokio::select! {
                r = udp.recv_from(&mut buf) => {
                    let Ok((n, from)) = r else { continue };
                    if from.ip() != video_addr.ip() {
                        continue;
                    }
                    if let Ok(Datagram::Video(h, payload)) = video::parse(&buf[..n]) {
                        seen_video = seen_video || h.session_id == session_id;
                        if let Some(frame) = reasm.push(&h, payload, micros(started)) {
                            match frame_tx.try_send(frame) {
                                Ok(()) => {}
                                Err(mpsc::error::TrySendError::Full(_)) => {
                                    dropped_by_consumer += 1;
                                    reasm.force_resync();
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => return,
                            }
                        }
                    }
                }
                _ = probe.tick() => {
                    let _ = udp.send_to(&video::probe(session_id, micros(started)), video_addr).await;
                }
                _ = expire.tick() => {
                    reasm.expire(micros(started));
                }
                _ = ping.tick() => {
                    ping_id = ping_id.wrapping_add(1);
                    if video_tx.send(ClientMessage::Ping { id: ping_id, t_us: micros(started) }).is_err() { return; }
                }
                _ = stats.tick() => {
                    let s = reasm.stats;
                    let _ = video_events.send(SessionEvent::Stats {
                        delivered: s.delivered, lost: s.lost, discarded: s.discarded, dropped_by_consumer,
                    });
                    let _ = video_tx.send(ClientMessage::Stats {
                        received_frames: s.delivered,
                        dropped_frames: s.lost + s.discarded + dropped_by_consumer,
                        decode_ms: 0.0,
                        rtt_ms: f64::from_bits(rtt_bits.load(Ordering::Relaxed)),
                    });
                }
            }
            // Before the first packet the host has not started streaming: nothing to ask for.
            // After that, keep asking (rate-limited) until a keyframe gets through.
            reasm.take_keyframe_needed();
            if seen_video && reasm.waiting_for_keyframe() {
                let due = last_kf_request.is_none_or(|t| t.elapsed() >= KEYFRAME_REQUEST_MIN_GAP);
                if due {
                    last_kf_request = Some(Instant::now());
                    let _ = video_tx.send(ClientMessage::KeyframeRequest);
                }
            }
        }
    });

    let (writer_abort, reader_abort) = (writer_task.abort_handle(), reader_task.abort_handle());
    let reason = tokio::select! {
        r = writer_task => r.unwrap_or_else(|_| "internal error".into()),
        r = reader_task => r.unwrap_or_else(|_| "internal error".into()),
    };
    writer_abort.abort();
    reader_abort.abort();
    video_task.abort();
    let _ = event_tx.send(SessionEvent::Closed { reason });
}
