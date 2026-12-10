//! Client core against the host simulator over loopback: handshake, display config, video
//! frames that decode, input that reaches the host, loss recovery, resize, PIN and busy errors.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use scw_client_core::input::{to_message, InputOptions, UiInput};
use scw_client_core::{connect, ClientIdentity, ConnectError, SessionEvent};
use scw_proto::control::{ClientMessage, DisplayConfig, ErrorCode};
use scw_sim::{SimEvent, SimHandle, SimOptions};

fn identity() -> ClientIdentity {
    ClientIdentity { client_id: "test-client".into(), client_name: "test".into(), app_version: "0".into() }
}

async fn sim(pin: Option<&str>, loss: f64) -> SimHandle {
    scw_sim::start(SimOptions {
        bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
        control_port: 0,
        video_port: 0,
        name: "test-host".into(),
        pin: pin.map(String::from),
        advertise: false,
        loss,
        max_fps: 30,
    })
    .await
    .expect("start sim")
}

async fn wait_for<T>(rx: &mut tokio::sync::mpsc::UnboundedReceiver<T>, secs: u64, mut pred: impl FnMut(&T) -> bool) -> T {
    tokio::time::timeout(Duration::from_secs(secs), async {
        loop {
            let v = rx.recv().await.expect("channel closed");
            if pred(&v) {
                return v;
            }
        }
    })
    .await
    .expect("timed out")
}

#[tokio::test(flavor = "multi_thread")]
async fn streams_decodable_frames_and_forwards_input() {
    let mut sim = sim(Some("123456"), 0.0).await;
    let mut c = connect(sim.control_addr, Some("123456".into()), &identity()).await.expect("connect");
    assert_eq!(c.host_name, "test-host");

    assert!(c.session.send(ClientMessage::DisplayConfig(DisplayConfig::from_window(800, 600, 1, 30, 4000))));
    let ready = wait_for(&mut c.events, 5, |e| matches!(e, SessionEvent::DisplayReady { .. })).await;
    assert_eq!(ready, SessionEvent::DisplayReady { width: 800, height: 600, scale: 1, refresh_hz: 30 });

    let mut decoder = Decoder::new().unwrap();
    let mut decoded = 0;
    for i in 0..10 {
        let frame = tokio::time::timeout(Duration::from_secs(5), c.frames.recv()).await.expect("frame timeout").unwrap();
        if i == 0 {
            assert!(frame.keyframe, "first delivered frame must be a keyframe");
        }
        if let Some(yuv) = decoder.decode(&frame.data).expect("decodes") {
            assert_eq!(yuv.dimensions(), (800, 600));
            decoded += 1;
        }
    }
    assert!(decoded >= 9, "decoded {decoded} of 10");

    let key = to_message(
        serde_json::from_str::<UiInput>(r#"{"t":"key","code":"ControlLeft","down":true}"#).unwrap(),
        InputOptions { swap_ctrl_cmd: true },
    )
    .unwrap();
    c.session.send(key);
    let got = wait_for(&mut sim.events, 5, |e| matches!(e, SimEvent::ClientMessage(ClientMessage::Key { .. }))).await;
    assert_eq!(got, SimEvent::ClientMessage(ClientMessage::Key { code: 0xE3, down: true }));

    // Resize: a new display_ready, then frames at the new size starting with a keyframe.
    c.session.send(ClientMessage::DisplayConfig(DisplayConfig::from_window(1280, 720, 1, 30, 4000)));
    wait_for(&mut c.events, 5, |e| matches!(e, SessionEvent::DisplayReady { width: 1280, .. })).await;
    let mut saw_new_size = false;
    for _ in 0..30 {
        let frame = tokio::time::timeout(Duration::from_secs(5), c.frames.recv()).await.unwrap().unwrap();
        if let Ok(Some(yuv)) = decoder.decode(&frame.data) {
            if yuv.dimensions() == (1280, 720) {
                saw_new_size = true;
                break;
            }
        }
    }
    assert!(saw_new_size);

    wait_for(&mut c.events, 5, |e| matches!(e, SessionEvent::Rtt { .. })).await;
    c.session.close();
    wait_for(&mut c.events, 5, |e| matches!(e, SessionEvent::Closed { .. })).await;
    wait_for(&mut sim.events, 5, |e| matches!(e, SimEvent::ClientGone)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recovers_from_packet_loss() {
    let mut sim = sim(None, 0.03).await;
    let mut c = connect(sim.control_addr, None, &identity()).await.expect("connect");
    c.session.send(ClientMessage::DisplayConfig(DisplayConfig::from_window(1280, 720, 1, 30, 8000)));
    let mut decoder = Decoder::new().unwrap();
    let mut frames = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline && frames < 20 {
        if let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(500), c.frames.recv()).await {
            // Every delivered frame must decode: the reassembler holds frames after a loss until
            // a keyframe arrives.
            decoder.decode(&f.data).expect("delivered frames decode");
            frames += 1;
        }
    }
    assert!(frames >= 20, "only {frames} frames got through");
    let requested = wait_for(&mut sim.events, 5, |e| matches!(e, SimEvent::ClientMessage(ClientMessage::KeyframeRequest))).await;
    assert_eq!(requested, SimEvent::ClientMessage(ClientMessage::KeyframeRequest));
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_wrong_pin_and_second_client() {
    let sim = sim(Some("111111"), 0.0).await;
    match connect(sim.control_addr, None, &identity()).await {
        Err(ConnectError::Refused { code: ErrorCode::PinRequired, .. }) => {}
        other => panic!("expected pin_required, got {:?}", other.err()),
    }
    match connect(sim.control_addr, Some("000000".into()), &identity()).await {
        Err(ConnectError::Refused { code: ErrorCode::PinInvalid, .. }) => {}
        other => panic!("expected pin_invalid, got {:?}", other.err()),
    }
    let _first = connect(sim.control_addr, Some("111111".into()), &identity()).await.expect("first");
    match connect(sim.control_addr, Some("111111".into()), &identity()).await {
        Err(ConnectError::Refused { code: ErrorCode::Busy, .. }) => {}
        other => panic!("expected busy, got {:?}", other.err()),
    }
}
