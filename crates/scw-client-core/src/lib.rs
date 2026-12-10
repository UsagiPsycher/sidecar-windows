//! Client side of the protocol, without any UI: the Tauri app and the tests both use it.

pub mod discovery;
pub mod input;
pub mod session;

pub use session::{connect, ClientIdentity, ConnectError, Connected, Session, SessionEvent};
