//! `PipeWire` native-protocol codec for the `FlameWM` `ScreenCast` producer.
//!
//! This crate is pure byte-level encoding and decoding. It links no libpipewire, so
//! host builds do not depend on `libpipewire-0.3` being installed. It provides:
//!
//! - [`pod`]: SPA pod builder and parser (the value format used inside every message).
//! - [`frame`]: the 16-byte message header that precedes each native message body.
//! - [`param`]: the video `EnumFormat` and `Buffers` parameter objects a producer offers
//!   and then publishes once a consumer has negotiated a format.
//!
//! Not here yet: the unix-socket handshake (core hello, registry, client-node create),
//! `SCM_RIGHTS` fd passing, and the stream state machine. Until those exist, a portal
//! `Start` must keep answering response 2 with no streams.
//!
//! Wire constants are taken from the PipeWire/SPA headers as mirrored in the vendored
//! jay reference (`.vendor/jay/src/pipewire/pw_pod.rs`); the code is written here from the
//! layout, not copied from that GPL-3.0 source.

pub mod frame;
pub mod param;
pub mod pod;

#[cfg(test)]
mod bench_frame;
