//! Zalo's voice and video calls in Rust, 1-1 and in groups, without VNG's `ZaloCall` program
//! (ADR-039).
//!
//! [`CallEngine`] places and takes calls: signals through `olaz-api`, media over UDP. The app
//! supplies [`CallHost`]: microphone and loudspeaker as 16 kHz mono samples with the echo
//! cancelled, and for video a camera with an H.264 encoder and a decoder. `olaz-call-devices`
//! has a ready one.
//!
//! The protocol comes from zalux-r (GPL-3.0-only, see NOTICE.md), the tests from copies of the
//! servers and peers built here. Real 1-1 calls work; no real group call has been made yet.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod audio;
mod engine;
mod event;
mod group;
mod h264;
mod link;
mod media;
mod outbox;
mod pace;
mod packet;
mod rtcp;
mod rtp;
mod srtp;
mod talk;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod tests;

pub use audio::CallAudio;
pub use engine::{
    CallCamera, CallEngine, CallError, CallHost, CallPhase, CallUpdate, EndReason, Signals,
};
pub use group::room::{Group, GroupMember, MemberState, Person};
pub use h264::VideoFrame;
