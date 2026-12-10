//! Control channel: length-prefixed JSON messages over TCP.

use serde::{Deserialize, Serialize};

/// Largest accepted message body, in bytes.
pub const MAX_MESSAGE_LEN: usize = 1 << 20;

pub const MIN_WIDTH: u32 = 640;
pub const MAX_WIDTH: u32 = 7680;
pub const MIN_HEIGHT: u32 = 480;
pub const MAX_HEIGHT: u32 = 4320;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollUnit {
    Pixel,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayConfig {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub refresh_hz: u32,
    pub bitrate_kbps: u32,
}

impl DisplayConfig {
    /// Builds a valid config from a window's client area in physical pixels: clamps to the
    /// protocol limits and rounds down to even numbers (H.264 4:2:0 needs even sizes).
    pub fn from_window(width_px: u32, height_px: u32, scale: u32, refresh_hz: u32, bitrate_kbps: u32) -> Self {
        let even = |v: u32| v & !1;
        DisplayConfig {
            width: even(width_px.clamp(MIN_WIDTH, MAX_WIDTH)),
            height: even(height_px.clamp(MIN_HEIGHT, MAX_HEIGHT)),
            scale: if scale >= 2 { 2 } else { 1 },
            refresh_hz: match refresh_hz {
                0..=44 => 30,
                45..=90 => 60,
                _ => 120,
            },
            bitrate_kbps: bitrate_kbps.clamp(1_000, 200_000),
        }
    }

    /// Checks the ranges from PROTOCOL.md.
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_WIDTH..=MAX_WIDTH).contains(&self.width) || !self.width.is_multiple_of(2) {
            return Err(format!("width {} out of range or odd", self.width));
        }
        if !(MIN_HEIGHT..=MAX_HEIGHT).contains(&self.height) || !self.height.is_multiple_of(2) {
            return Err(format!("height {} out of range or odd", self.height));
        }
        if self.scale != 1 && self.scale != 2 {
            return Err(format!("scale {} must be 1 or 2", self.scale));
        }
        if ![30, 60, 120].contains(&self.refresh_hz) {
            return Err(format!("refresh_hz {} must be 30, 60 or 120", self.refresh_hz));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello {
        protocol: u32,
        client_id: String,
        client_name: String,
        app_version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pin: Option<String>,
    },
    DisplayConfig(DisplayConfig),
    KeyframeRequest,
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseButton {
        button: MouseButton,
        down: bool,
        x: f64,
        y: f64,
    },
    Scroll {
        dx: f64,
        dy: f64,
        unit: ScrollUnit,
    },
    Key {
        code: u16,
        down: bool,
    },
    ReleaseAll,
    Ping {
        id: u32,
        t_us: u64,
    },
    Stats {
        received_frames: u64,
        dropped_frames: u64,
        decode_ms: f64,
        rtt_ms: f64,
    },
    Bye {
        reason: String,
    },
    /// Any message type this version does not know. Never sent.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    VersionMismatch,
    PinRequired,
    PinInvalid,
    Busy,
    BadRequest,
    DisplayFailed,
    CaptureDenied,
    #[serde(other)]
    Internal,
}

impl ErrorCode {
    /// Errors after which the host closes the connection.
    pub fn is_fatal(self) -> bool {
        matches!(self, ErrorCode::VersionMismatch | ErrorCode::PinRequired | ErrorCode::PinInvalid | ErrorCode::Busy)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    HelloAck {
        protocol: u32,
        host_name: String,
        session_id: u32,
        udp_port: u16,
        codecs: Vec<String>,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
    DisplayReady {
        width: u32,
        height: u32,
        scale: u32,
        refresh_hz: u32,
        codec: String,
    },
    Pong {
        id: u32,
        t_us: u64,
    },
    Bye {
        reason: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug)]
pub enum FrameError {
    /// Declared length is 0 or above [`MAX_MESSAGE_LEN`]. The connection must be closed.
    BadLength(usize),
    Json(serde_json::Error),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::BadLength(n) => write!(f, "invalid control message length {n}"),
            FrameError::Json(e) => write!(f, "invalid control message: {e}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Serializes a message with its 4-byte big-endian length prefix.
pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    let body = serde_json::to_vec(msg).expect("protocol messages always serialize");
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

/// Parses one message body (without the length prefix).
pub fn decode<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, FrameError> {
    serde_json::from_slice(body).map_err(FrameError::Json)
}

/// Splits a TCP byte stream into message bodies.
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Next complete body, if one is buffered.
    pub fn next_body(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len == 0 || len > MAX_MESSAGE_LEN {
            return Err(FrameError::BadLength(len));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let body = self.buf[4..4 + len].to_vec();
        self.buf.drain(..4 + len);
        Ok(Some(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_through_reader_in_small_pieces() {
        let msgs = vec![
            ClientMessage::Hello {
                protocol: 1,
                client_id: "id".into(),
                client_name: "pc".into(),
                app_version: "0.1.0".into(),
                pin: Some("123456".into()),
            },
            ClientMessage::DisplayConfig(DisplayConfig { width: 1920, height: 1080, scale: 1, refresh_hz: 60, bitrate_kbps: 15000 }),
            ClientMessage::KeyframeRequest,
            ClientMessage::Key { code: 4, down: true },
        ];
        let mut stream = Vec::new();
        for m in &msgs {
            stream.extend(encode(m));
        }
        let mut reader = FrameReader::new();
        let mut out = Vec::new();
        for chunk in stream.chunks(3) {
            reader.push(chunk);
            while let Some(body) = reader.next_body().unwrap() {
                out.push(decode::<ClientMessage>(&body).unwrap());
            }
        }
        assert_eq!(out, msgs);
    }

    #[test]
    fn unit_variant_shape() {
        assert_eq!(serde_json::to_string(&ClientMessage::KeyframeRequest).unwrap(), r#"{"type":"keyframe_request"}"#);
        let dc = ClientMessage::DisplayConfig(DisplayConfig { width: 640, height: 480, scale: 1, refresh_hz: 30, bitrate_kbps: 1000 });
        assert_eq!(
            serde_json::to_string(&dc).unwrap(),
            r#"{"type":"display_config","width":640,"height":480,"scale":1,"refresh_hz":30,"bitrate_kbps":1000}"#
        );
    }

    #[test]
    fn unknown_types_and_fields_are_tolerated() {
        let m: HostMessage = decode(br#"{"type":"cursor_shape","png":"..."}"#).unwrap();
        assert_eq!(m, HostMessage::Unknown);
        let m: HostMessage = decode(br#"{"type":"pong","id":3,"t_us":9,"extra":true}"#).unwrap();
        assert_eq!(m, HostMessage::Pong { id: 3, t_us: 9 });
        let m: HostMessage = decode(br#"{"type":"error","code":"future_code","message":"x"}"#).unwrap();
        assert_eq!(m, HostMessage::Error { code: ErrorCode::Internal, message: "x".into() });
    }

    #[test]
    fn rejects_bad_lengths() {
        let mut r = FrameReader::new();
        r.push(&[0, 0, 0, 0]);
        assert!(matches!(r.next_body(), Err(FrameError::BadLength(0))));
        let mut r = FrameReader::new();
        r.push(&((MAX_MESSAGE_LEN as u32) + 1).to_be_bytes());
        assert!(r.next_body().is_err());
    }

    #[test]
    fn display_config_from_window() {
        let c = DisplayConfig::from_window(1917, 1013, 1, 59, 20_000);
        assert_eq!((c.width, c.height, c.refresh_hz), (1916, 1012, 60));
        assert!(c.validate().is_ok());
        let c = DisplayConfig::from_window(300, 200, 3, 144, 0);
        assert_eq!((c.width, c.height, c.scale, c.refresh_hz, c.bitrate_kbps), (640, 480, 2, 120, 1000));
        assert!(DisplayConfig { width: 641, height: 480, scale: 1, refresh_hz: 60, bitrate_kbps: 1 }.validate().is_err());
    }
}
