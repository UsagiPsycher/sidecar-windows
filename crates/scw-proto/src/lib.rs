//! Wire protocol between the Windows client and the Mac host. See `docs/PROTOCOL.md`.

pub mod control;
pub mod keymap;
pub mod video;

/// Highest protocol version this crate speaks.
pub const PROTOCOL_VERSION: u32 = 1;
/// DNS-SD service type advertised by the host.
pub const SERVICE_TYPE: &str = "_scw._tcp.local.";
pub const DEFAULT_CONTROL_PORT: u16 = 47800;
pub const DEFAULT_VIDEO_PORT: u16 = 47801;

/// `true` when frame id `a` is newer than `b` (serial number arithmetic, RFC 1982 style).
pub fn is_newer(a: u32, b: u32) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < 0x8000_0000
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn serial_comparison_wraps() {
        assert!(is_newer(1, 0));
        assert!(!is_newer(0, 1));
        assert!(!is_newer(5, 5));
        assert!(is_newer(0, u32::MAX));
        assert!(is_newer(3, u32::MAX - 2));
        assert!(!is_newer(u32::MAX, 3));
    }
}
