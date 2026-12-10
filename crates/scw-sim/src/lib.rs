//! Host simulator. It implements the host side of PROTOCOL.md like the Mac app will, but streams
//! a synthetic test pattern encoded in software (OpenH264) instead of a virtual display.
//! It lets the Windows client be developed and tested without a Mac.

pub mod pattern;

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, FrameType, UsageType};
use openh264::formats::YUVSlices;
use openh264::OpenH264API;
use pattern::{InputState, Pattern};
use scw_proto::control::{self, ClientMessage, DisplayConfig, ErrorCode, FrameReader, HostMessage, MouseButton, ScrollUnit};
use scw_proto::video::{self, Datagram};
use scw_proto::{PROTOCOL_VERSION, SERVICE_TYPE};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct SimOptions {
    pub bind: IpAddr,
    /// 0 picks a free port.
    pub control_port: u16,
    /// 0 picks a free port.
    pub video_port: u16,
    pub name: String,
    /// When set, every client must send this PIN.
    pub pin: Option<String>,
    /// Advertise over mDNS.
    pub advertise: bool,
    /// Fraction of video datagrams dropped on purpose, to exercise loss recovery.
    pub loss: f64,
    /// Upper bound on the frame rate, whatever the client asks.
    pub max_fps: u32,
}

impl Default for SimOptions {
    fn default() -> Self {
        SimOptions {
            bind: IpAddr::from([0, 0, 0, 0]),
            control_port: scw_proto::DEFAULT_CONTROL_PORT,
            video_port: scw_proto::DEFAULT_VIDEO_PORT,
            name: "scw-sim".into(),
            pin: None,
            advertise: true,
            loss: 0.0,
            max_fps: 60,
        }
    }
}

/// What the simulator reports to its owner (the CLI prints these, tests assert on them).
#[derive(Debug, Clone, PartialEq)]
pub enum SimEvent {
    ClientConnected { client_name: String },
    ClientMessage(ClientMessage),
    ClientEndpoint(SocketAddr),
    FrameSent { frame_id: u32, keyframe: bool, bytes: usize },
    ClientGone,
}

pub struct SimHandle {
    pub control_addr: SocketAddr,
    pub video_port: u16,
    pub events: mpsc::UnboundedReceiver<SimEvent>,
    shared: Arc<Shared>,
    _mdns: Option<mdns_sd::ServiceDaemon>,
}

impl Drop for SimHandle {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    busy: AtomicBool,
    session_id: AtomicU32,
    force_key: AtomicBool,
    /// (generation, config). The encoder thread rebuilds when the generation changes.
    config: Mutex<(u64, Option<DisplayConfig>)>,
    endpoint: Mutex<Option<SocketAddr>>,
    input: Mutex<InputState>,
}

fn random_u32() -> u32 {
    let mut h = RandomState::new().build_hasher();
    h.write_u128(Instant::now().elapsed().as_nanos());
    (h.finish() as u32).max(1)
}

pub async fn start(opts: SimOptions) -> std::io::Result<SimHandle> {
    let listener = TcpListener::bind((opts.bind, opts.control_port)).await?;
    let control_addr = listener.local_addr()?;
    let udp_std = StdUdpSocket::bind((opts.bind, opts.video_port))?;
    let video_port = udp_std.local_addr()?.port();
    let udp_send = udp_std.try_clone()?;
    udp_std.set_nonblocking(true)?;
    let udp = Arc::new(UdpSocket::from_std(udp_std)?);

    let shared = Arc::new(Shared::default());
    let (event_tx, events) = mpsc::unbounded_channel();

    let mdns = if opts.advertise { advertise(&opts, control_addr.port(), video_port).ok() } else { None };

    {
        let shared = shared.clone();
        let event_tx = event_tx.clone();
        let opts = opts.clone();
        std::thread::Builder::new().name("scw-sim-encoder".into()).spawn(move || encoder_thread(shared, udp_send, opts, event_tx))?;
    }

    let accept_shared = shared.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            if accept_shared.stop.load(Ordering::Relaxed) {
                return;
            }
            let _ = stream.set_nodelay(true);
            let shared = accept_shared.clone();
            let opts = opts.clone();
            let udp = udp.clone();
            let event_tx = event_tx.clone();
            tokio::spawn(async move {
                let _ = serve(stream, shared, opts, udp, video_port, event_tx).await;
            });
        }
    });

    Ok(SimHandle { control_addr, video_port, events, shared, _mdns: mdns })
}

fn advertise(opts: &SimOptions, port: u16, video_port: u16) -> Result<mdns_sd::ServiceDaemon, mdns_sd::Error> {
    let daemon = mdns_sd::ServiceDaemon::new()?;
    let host = format!("{}.local.", opts.name.replace(|c: char| !c.is_ascii_alphanumeric(), "-"));
    let udp = video_port.to_string();
    let props = [("proto", "1"), ("udp", udp.as_str()), ("id", "scw-sim")];
    let info = mdns_sd::ServiceInfo::new(SERVICE_TYPE, &opts.name, &host, "", port, &props[..])?.enable_addr_auto();
    daemon.register(info)?;
    Ok(daemon)
}

async fn send(stream: &mut TcpStream, msg: &HostMessage) -> std::io::Result<()> {
    stream.write_all(&control::encode(msg)).await
}

async fn refuse(mut stream: TcpStream, code: ErrorCode, message: &str) -> std::io::Result<()> {
    send(&mut stream, &HostMessage::Error { code, message: message.into() }).await?;
    stream.shutdown().await
}

async fn serve(
    mut stream: TcpStream,
    shared: Arc<Shared>,
    opts: SimOptions,
    udp: Arc<UdpSocket>,
    video_port: u16,
    events: mpsc::UnboundedSender<SimEvent>,
) -> std::io::Result<()> {
    let mut reader = FrameReader::new();
    let mut buf = vec![0u8; 8192];

    // Hello.
    let hello = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(body) = reader.next_body().map_err(std::io::Error::other)? {
                return Ok::<_, std::io::Error>(control::decode::<ClientMessage>(&body).ok());
            }
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            reader.push(&buf[..n]);
        }
    })
    .await
    .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;

    let Some(ClientMessage::Hello { protocol, client_name, pin, .. }) = hello else {
        return refuse(stream, ErrorCode::BadRequest, "expected hello").await;
    };
    if protocol < 1 {
        return refuse(stream, ErrorCode::VersionMismatch, "unsupported protocol version").await;
    }
    if let Some(expected) = &opts.pin {
        match pin {
            None => return refuse(stream, ErrorCode::PinRequired, "Enter the PIN shown on the host").await,
            Some(p) if &p != expected => return refuse(stream, ErrorCode::PinInvalid, "Wrong PIN").await,
            _ => {}
        }
    }
    if shared.busy.swap(true, Ordering::SeqCst) {
        return refuse(stream, ErrorCode::Busy, "Another client is connected").await;
    }

    let session_id = random_u32();
    shared.session_id.store(session_id, Ordering::SeqCst);
    *shared.endpoint.lock().unwrap() = None;
    *shared.input.lock().unwrap() = InputState { x: 0.5, y: 0.5, ..Default::default() };
    let _ = events.send(SimEvent::ClientConnected { client_name });
    let result = session(&mut stream, &mut reader, &mut buf, &shared, &opts, &udp, video_port, session_id, &events).await;

    {
        let mut cfg = shared.config.lock().unwrap();
        cfg.0 += 1;
        cfg.1 = None;
    }
    *shared.endpoint.lock().unwrap() = None;
    shared.session_id.store(0, Ordering::SeqCst);
    shared.busy.store(false, Ordering::SeqCst);
    let _ = events.send(SimEvent::ClientGone);
    result
}

#[allow(clippy::too_many_arguments)]
async fn session(
    stream: &mut TcpStream,
    reader: &mut FrameReader,
    buf: &mut [u8],
    shared: &Shared,
    opts: &SimOptions,
    udp: &UdpSocket,
    video_port: u16,
    session_id: u32,
    events: &mpsc::UnboundedSender<SimEvent>,
) -> std::io::Result<()> {
    send(
        stream,
        &HostMessage::HelloAck {
            protocol: PROTOCOL_VERSION,
            host_name: opts.name.clone(),
            session_id,
            udp_port: video_port,
            codecs: vec!["h264".into()],
        },
    )
    .await?;

    let mut dgram = vec![0u8; 2048];
    loop {
        // Drain complete messages first.
        while let Some(body) = reader.next_body().map_err(std::io::Error::other)? {
            let Ok(msg) = control::decode::<ClientMessage>(&body) else {
                send(stream, &HostMessage::Error { code: ErrorCode::BadRequest, message: "invalid message".into() }).await?;
                continue;
            };
            let _ = events.send(SimEvent::ClientMessage(msg.clone()));
            match msg {
                ClientMessage::DisplayConfig(mut cfg) => {
                    if let Err(e) = cfg.validate() {
                        send(stream, &HostMessage::Error { code: ErrorCode::BadRequest, message: e }).await?;
                        continue;
                    }
                    cfg.refresh_hz = cfg.refresh_hz.min(opts.max_fps);
                    {
                        let mut c = shared.config.lock().unwrap();
                        c.0 += 1;
                        c.1 = Some(cfg);
                    }
                    send(
                        stream,
                        &HostMessage::DisplayReady {
                            width: cfg.width,
                            height: cfg.height,
                            scale: cfg.scale,
                            refresh_hz: cfg.refresh_hz,
                            codec: "h264".into(),
                        },
                    )
                    .await?;
                }
                ClientMessage::KeyframeRequest => shared.force_key.store(true, Ordering::Relaxed),
                ClientMessage::Ping { id, t_us } => send(stream, &HostMessage::Pong { id, t_us }).await?,
                ClientMessage::Bye { .. } => return Ok(()),
                other => apply_input(&mut shared.input.lock().unwrap(), &other),
            }
        }

        tokio::select! {
            n = stream.read(buf) => {
                let n = n?;
                if n == 0 {
                    return Ok(());
                }
                reader.push(&buf[..n]);
            }
            r = udp.recv_from(&mut dgram) => {
                let Ok((n, from)) = r else { continue };
                if let Ok(Datagram::Probe { session_id: sid, .. }) = video::parse(&dgram[..n]) {
                    if sid == session_id {
                        let mut ep = shared.endpoint.lock().unwrap();
                        if *ep != Some(from) {
                            *ep = Some(from);
                            let _ = events.send(SimEvent::ClientEndpoint(from));
                        }
                    }
                }
            }
        }
    }
}

fn apply_input(state: &mut InputState, msg: &ClientMessage) {
    match *msg {
        ClientMessage::MouseMove { x, y } => {
            state.x = x;
            state.y = y;
        }
        ClientMessage::MouseButton { button, down, x, y } => {
            state.x = x;
            state.y = y;
            let bit = match button {
                MouseButton::Left => 1,
                MouseButton::Right => 2,
                MouseButton::Middle => 4,
                _ => 0,
            };
            if down {
                state.buttons |= bit;
            } else {
                state.buttons &= !bit;
            }
        }
        ClientMessage::Scroll { dy, unit, .. } => {
            state.scroll_y += if unit == ScrollUnit::Line { dy * 16.0 } else { dy };
        }
        ClientMessage::Key { code, down } => {
            if down {
                state.last_key = code;
                state.keys_down += 1;
            } else {
                state.keys_down = state.keys_down.saturating_sub(1);
            }
        }
        ClientMessage::ReleaseAll => {
            state.buttons = 0;
            state.keys_down = 0;
        }
        _ => {}
    }
}

struct Xorshift(u64);

impl Xorshift {
    fn next_f64(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn encoder_thread(shared: Arc<Shared>, udp: StdUdpSocket, opts: SimOptions, events: mpsc::UnboundedSender<SimEvent>) {
    let clock = Instant::now();
    let mut rng = Xorshift(random_u32() as u64 | 1);
    let mut generation = u64::MAX;
    let mut current: Option<(DisplayConfig, Encoder, Pattern)> = None;
    let mut frame_no = 0u64;
    let mut frame_id = random_u32();
    let mut bitstream = Vec::new();
    let mut next_deadline = Instant::now();

    while !shared.stop.load(Ordering::Relaxed) {
        {
            let cfg = shared.config.lock().unwrap();
            if cfg.0 != generation {
                generation = cfg.0;
                current = cfg.1.and_then(|c| {
                    let config = EncoderConfig::new()
                        .bitrate(BitRate::from_bps(c.bitrate_kbps.saturating_mul(1000)))
                        .max_frame_rate(FrameRate::from_hz(c.refresh_hz as f32))
                        .usage_type(UsageType::ScreenContentRealTime)
                        .skip_frames(false);
                    let enc = Encoder::with_api_config(OpenH264API::from_source(), config).ok()?;
                    Some((c, enc, Pattern::new(c.width as usize, c.height as usize)))
                });
            }
        }
        let Some((cfg, encoder, pattern)) = current.as_mut() else {
            std::thread::sleep(Duration::from_millis(10));
            next_deadline = Instant::now();
            continue;
        };

        let input = *shared.input.lock().unwrap();
        pattern.draw(frame_no, &input);
        frame_no += 1;
        let capture_ts = clock.elapsed().as_micros() as u64;
        if shared.force_key.swap(false, Ordering::Relaxed) {
            encoder.force_intra_frame();
        }
        let (w, h) = (pattern.width, pattern.height);
        let yuv = YUVSlices::new((&pattern.y, &pattern.u, &pattern.v), (w, h), (w, w / 2, w / 2));
        let Ok(bs) = encoder.encode(&yuv) else { continue };
        let keyframe = matches!(bs.frame_type(), FrameType::IDR | FrameType::I);
        bitstream.clear();
        bs.write_vec(&mut bitstream);

        let endpoint = *shared.endpoint.lock().unwrap();
        let session_id = shared.session_id.load(Ordering::SeqCst);
        if let (Some(to), false) = (endpoint, bitstream.is_empty()) {
            for pkt in video::packetize(session_id, frame_id, capture_ts, keyframe, &bitstream) {
                if opts.loss > 0.0 && rng.next_f64() < opts.loss {
                    continue;
                }
                let _ = udp.send_to(&pkt, to);
            }
            let _ = events.send(SimEvent::FrameSent { frame_id, keyframe, bytes: bitstream.len() });
            frame_id = frame_id.wrapping_add(1);
        }

        let interval = Duration::from_secs_f64(1.0 / cfg.refresh_hz.max(1) as f64);
        next_deadline += interval;
        let now = Instant::now();
        if next_deadline > now {
            std::thread::sleep(next_deadline - now);
        } else {
            next_deadline = now; // running late: do not try to catch up with a burst
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_state_tracks_buttons_and_keys() {
        let mut s = InputState::default();
        apply_input(&mut s, &ClientMessage::MouseButton { button: MouseButton::Left, down: true, x: 0.1, y: 0.2 });
        apply_input(&mut s, &ClientMessage::Key { code: 4, down: true });
        assert_eq!((s.buttons, s.last_key, s.keys_down, s.x), (1, 4, 1, 0.1));
        apply_input(&mut s, &ClientMessage::ReleaseAll);
        assert_eq!((s.buttons, s.keys_down), (0, 0));
    }
}
