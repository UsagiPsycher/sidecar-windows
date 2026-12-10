//! User settings, stored as JSON in the app config folder
//! (`%APPDATA%\dev.usagipsycher.sidecarwindows\settings.json`).

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

const RECENT_MAX: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Stable id sent in `hello`; the host trusts it after the first PIN.
    pub client_id: String,
    /// Ctrl on the PC keyboard acts as ⌘ on the Mac.
    pub swap_ctrl_cmd: bool,
    /// `auto`, `1` or `2`. Auto picks HiDPI when the Windows display scale is 150 % or more.
    pub scale_mode: String,
    pub refresh_hz: u32,
    pub bitrate_kbps: u32,
    /// Hide the Windows cursor over the stream (the Mac draws its own cursor in the image).
    pub hide_local_cursor: bool,
    /// Last addresses typed or picked, most recent first.
    pub recent: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            client_id: String::new(),
            swap_ctrl_cmd: true,
            scale_mode: "auto".into(),
            refresh_hz: 60,
            bitrate_kbps: 20_000,
            hide_local_cursor: true,
            recent: Vec::new(),
        }
    }
}

fn new_uuid() -> String {
    let a = RandomState::new().build_hasher().finish();
    let mut h = RandomState::new().build_hasher();
    h.write_u64(a);
    let b = h.finish();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a.to_be_bytes());
    bytes[8..].copy_from_slice(&b.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0F) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3F) | 0x80; // RFC 4122 variant
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn path(app: &AppHandle) -> Option<PathBuf> {
    // Tests point this elsewhere so they never touch the user's settings.
    if let Some(dir) = std::env::var_os("SCW_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("settings.json"));
    }
    app.path().app_config_dir().ok().map(|d| d.join("settings.json"))
}

impl Settings {
    pub fn load(app: &AppHandle) -> Self {
        let mut s: Settings =
            path(app).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        if s.client_id.is_empty() {
            s.client_id = new_uuid();
            let _ = s.save(app);
        }
        s
    }

    pub fn save(&self, app: &AppHandle) -> std::io::Result<()> {
        let p = path(app).ok_or_else(|| std::io::Error::other("no config folder"))?;
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(p, serde_json::to_string_pretty(self).unwrap())
    }

    pub fn remember(&mut self, target: &str) {
        self.recent.retain(|r| r != target);
        self.recent.insert(0, target.to_string());
        self.recent.truncate(RECENT_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_shape() {
        let u = new_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert_ne!(u, new_uuid());
    }

    #[test]
    fn recent_is_deduplicated_and_bounded() {
        let mut s = Settings::default();
        for t in ["a", "b", "a", "c", "d", "e", "f"] {
            s.remember(t);
        }
        assert_eq!(s.recent, vec!["f", "e", "d", "c", "a"]);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let s: Settings = serde_json::from_str(r#"{"client_id":"x"}"#).unwrap();
        assert!(s.swap_ctrl_cmd);
        assert_eq!(s.refresh_hz, 60);
    }
}
