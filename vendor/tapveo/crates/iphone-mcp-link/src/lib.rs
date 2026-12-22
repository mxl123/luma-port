//! Link layer: talks the firmware line protocol (see `docs/protocol.md`).
//!
//! * [`transport`]: how lines get to the board. [`SerialTransport`] (USB CDC, implemented),
//!   [`TcpTransport`] (authenticated Wi-Fi TCP, firmware mode B).
//! * [`discover`]: find the board's serial port by USB id `2886:0056`.
//! * [`client`]: request/response client. Parses `ok …` / `err …` replies and `# …` events,
//!   applies per-command timeouts, and reconnects lazily (never re-sends a command that may
//!   already have reached the board).
//! * [`status`]: typed view of the `status` line.

pub mod client;
pub mod discover;
pub mod mock;
pub mod status;
pub mod transport;

/// Read an `IPHONE_MCP_*` environment variable. Empty values count as unset.
pub fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub use client::{Client, Event, LinkError};
pub use status::Status;
pub use transport::{LineTransport, SerialTransport, TcpTransport};
