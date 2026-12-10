//! Input events coming from the WebView, translated into protocol messages.
//!
//! The WebView sends compact JSON objects over the local WebSocket:
//!
//! ```text
//! {"t":"move","x":0.5,"y":0.5}
//! {"t":"button","b":0,"down":true,"x":0.5,"y":0.5}   b = DOM MouseEvent.button
//! {"t":"scroll","dx":0,"dy":12.5,"unit":"pixel"}     deltas already in host points
//! {"t":"key","code":"KeyA","down":true}              code = DOM KeyboardEvent.code
//! {"t":"release_all"}
//! ```

use scw_proto::control::{ClientMessage, MouseButton, ScrollUnit};
use scw_proto::keymap;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum UiInput {
    Move { x: f64, y: f64 },
    Button { b: u8, down: bool, x: f64, y: f64 },
    Scroll { dx: f64, dy: f64, unit: ScrollUnit },
    Key { code: String, down: bool },
    ReleaseAll,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct InputOptions {
    /// Ctrl on the PC keyboard acts as ⌘ on the Mac, and the Windows key as Control.
    pub swap_ctrl_cmd: bool,
}

fn clamp01(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn finite(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// `None` for events that have no protocol equivalent (unknown key, unknown button).
pub fn to_message(input: UiInput, opts: InputOptions) -> Option<ClientMessage> {
    Some(match input {
        UiInput::Move { x, y } => ClientMessage::MouseMove { x: clamp01(x), y: clamp01(y) },
        UiInput::Button { b, down, x, y } => ClientMessage::MouseButton {
            button: match b {
                0 => MouseButton::Left,
                1 => MouseButton::Middle,
                2 => MouseButton::Right,
                3 => MouseButton::Back,
                4 => MouseButton::Forward,
                _ => return None,
            },
            down,
            x: clamp01(x),
            y: clamp01(y),
        },
        UiInput::Scroll { dx, dy, unit } => ClientMessage::Scroll { dx: finite(dx), dy: finite(dy), unit },
        UiInput::Key { code, down } => {
            let hid = keymap::dom_code_to_hid(&code)?;
            let hid = if opts.swap_ctrl_cmd { keymap::swap_ctrl_cmd(hid) } else { hid };
            ClientMessage::Key { code: hid, down }
        }
        UiInput::ReleaseAll => ClientMessage::ReleaseAll,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> UiInput {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn maps_buttons_and_clamps() {
        let m = to_message(parse(r#"{"t":"button","b":2,"down":true,"x":1.4,"y":-3}"#), InputOptions::default());
        assert_eq!(m, Some(ClientMessage::MouseButton { button: MouseButton::Right, down: true, x: 1.0, y: 0.0 }));
        assert_eq!(to_message(parse(r#"{"t":"button","b":9,"down":true,"x":0,"y":0}"#), InputOptions::default()), None);
    }

    #[test]
    fn maps_keys_with_swap() {
        let swap = InputOptions { swap_ctrl_cmd: true };
        assert_eq!(
            to_message(parse(r#"{"t":"key","code":"ControlLeft","down":true}"#), swap),
            Some(ClientMessage::Key { code: 0xE3, down: true })
        );
        assert_eq!(
            to_message(parse(r#"{"t":"key","code":"ControlLeft","down":true}"#), InputOptions::default()),
            Some(ClientMessage::Key { code: 0xE0, down: true })
        );
        assert_eq!(
            to_message(parse(r#"{"t":"key","code":"KeyC","down":false}"#), swap),
            Some(ClientMessage::Key { code: 0x06, down: false })
        );
        assert_eq!(to_message(parse(r#"{"t":"key","code":"Nope","down":false}"#), swap), None);
    }

    #[test]
    fn scroll_and_release() {
        assert_eq!(
            to_message(parse(r#"{"t":"scroll","dx":0,"dy":3,"unit":"line"}"#), InputOptions::default()),
            Some(ClientMessage::Scroll { dx: 0.0, dy: 3.0, unit: ScrollUnit::Line })
        );
        assert_eq!(to_message(parse(r#"{"t":"release_all"}"#), InputOptions::default()), Some(ClientMessage::ReleaseAll));
    }
}
