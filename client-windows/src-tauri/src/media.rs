//! Local WebSocket between the backend and the WebView.
//!
//! Backend → WebView, binary messages, one per video frame:
//!
//! ```text
//! offset 0  u8   flags (bit 0 = keyframe)
//! offset 1  u32  frame_id, big-endian
//! offset 5  u64  capture_ts_us (host clock), big-endian
//! offset 13 ...  H.264 Annex B access unit
//! ```
//!
//! WebView → backend, text messages: the input JSON described in `scw_client_core::input`, plus
//! `{"t":"keyframe"}` when the decoder needs one (after a reset or a reconnect of the socket).

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use scw_client_core::input::{to_message, InputOptions, UiInput};
use scw_client_core::Session;
use scw_proto::control::ClientMessage;
use scw_proto::video::Frame;
use tauri::async_runtime::JoinHandle;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;

pub const FRAME_HEADER_LEN: usize = 13;
/// Frames queued towards the WebView. The decoder normally keeps up; if it does not, older
/// frames are useless anyway and the WebView asks for a keyframe.
const WS_QUEUE: usize = 8;

#[derive(Default)]
struct Inner {
    session: Mutex<Option<Session>>,
    swap_ctrl_cmd: AtomicBool,
    /// Sender of the WebView connection currently attached, with its id.
    ws: Mutex<Option<(u64, mpsc::Sender<Message>)>>,
    forwarder: Mutex<Option<JoinHandle<()>>>,
}

pub struct MediaServer {
    pub port: u16,
    pub token: String,
    inner: Arc<Inner>,
}

fn random_token() -> String {
    let a = RandomState::new().build_hasher().finish();
    let mut h = RandomState::new().build_hasher();
    h.write_u64(a);
    format!("{a:016x}{:016x}", h.finish())
}

pub fn encode_frame(frame: &Frame) -> Vec<u8> {
    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + frame.data.len());
    out.push(if frame.keyframe { 1 } else { 0 });
    out.extend_from_slice(&frame.frame_id.to_be_bytes());
    out.extend_from_slice(&frame.capture_ts_us.to_be_bytes());
    out.extend_from_slice(&frame.data);
    out
}

impl MediaServer {
    pub async fn start(swap_ctrl_cmd: bool) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let token = random_token();
        let inner = Arc::new(Inner::default());
        inner.swap_ctrl_cmd.store(swap_ctrl_cmd, Ordering::Relaxed);

        let accept_inner = inner.clone();
        let accept_token = token.clone();
        tauri::async_runtime::spawn(async move {
            let mut next_id = 0u64;
            loop {
                let Ok((stream, _)) = listener.accept().await else { continue };
                let _ = stream.set_nodelay(true);
                next_id += 1;
                let id = next_id;
                let inner = accept_inner.clone();
                let expected = format!("token={accept_token}");
                tauri::async_runtime::spawn(async move {
                    let check = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                        if req.uri().query().is_some_and(|q| q.split('&').any(|kv| kv == expected)) {
                            Ok(resp)
                        } else {
                            let mut r = ErrorResponse::new(Some("forbidden".into()));
                            *r.status_mut() = StatusCode::FORBIDDEN;
                            Err(r)
                        }
                    };
                    let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, check).await else { return };
                    serve(ws, id, inner).await;
                });
            }
        });
        Ok(MediaServer { port, token, inner })
    }

    pub fn set_swap_ctrl_cmd(&self, on: bool) {
        self.inner.swap_ctrl_cmd.store(on, Ordering::Relaxed);
    }

    /// Starts forwarding a session's frames to the WebView and its input to the session.
    pub fn attach(&self, session: Session, mut frames: mpsc::Receiver<Frame>) {
        self.detach();
        *self.inner.session.lock().unwrap() = Some(session);
        let inner = self.inner.clone();
        let task = tauri::async_runtime::spawn(async move {
            while let Some(frame) = frames.recv().await {
                let sender = inner.ws.lock().unwrap().as_ref().map(|(_, tx)| tx.clone());
                if let Some(tx) = sender {
                    // Full queue: the frame is dropped and the WebView will see a gap in
                    // frame ids, then ask for a keyframe.
                    let _ = tx.try_send(Message::Binary(encode_frame(&frame).into()));
                }
            }
        });
        *self.inner.forwarder.lock().unwrap() = Some(task);
    }

    pub fn detach(&self) {
        *self.inner.session.lock().unwrap() = None;
        if let Some(h) = self.inner.forwarder.lock().unwrap().take() {
            h.abort();
        }
    }
}

async fn serve(ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>, id: u64, inner: Arc<Inner>) {
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::channel::<Message>(WS_QUEUE);
    // Only one WebView connection at a time: a reload replaces the previous one.
    *inner.ws.lock().unwrap() = Some((id, tx));

    let writer = tauri::async_runtime::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if sink.send(msg).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        let Message::Text(text) = msg else { continue };
        let session = inner.session.lock().unwrap().clone();
        let Some(session) = session else { continue };
        if text.as_str() == r#"{"t":"keyframe"}"# {
            session.send(ClientMessage::KeyframeRequest);
            continue;
        }
        let Ok(input) = serde_json::from_str::<UiInput>(text.as_str()) else { continue };
        let opts = InputOptions { swap_ctrl_cmd: inner.swap_ctrl_cmd.load(Ordering::Relaxed) };
        if let Some(m) = to_message(input, opts) {
            session.send(m);
        }
    }

    {
        let mut ws = inner.ws.lock().unwrap();
        if ws.as_ref().is_some_and(|(i, _)| *i == id) {
            *ws = None;
        }
    }
    writer.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_header() {
        let f = Frame { frame_id: 0x01020304, capture_ts_us: 5, keyframe: true, data: vec![0, 0, 0, 1, 0x67] };
        assert_eq!(encode_frame(&f), vec![1, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 1, 0x67]);
    }
}
