//! Message sync between the phone and this device, without any of VNG's files.
//!
//! - Phone → computer ("transfer-sync-v2", `zpw_ws` cmd 590/591): [`batch`] opens the encrypted blobs
//!   ([`zproto`]), [`proto`] reads the protobuf chunks, [`message`] turns them into [`olaz_wire::ChatMessage`],
//!   [`plan`] builds the requests, [`session`] keeps the state of the running requests and [`stats`] the log lines.
//! - Computer → phone ("Sao lưu tin nhắn từ máy tính"): [`backup`] writes and encrypts the backup file.
//!
//! No I/O here: `olaz-core` drives the WebSocket, the downloads and the store. Port of
//! `ZaloPhoneSync.swift` and `ZaloPCBackup.swift` (ADR-040).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod backup;
pub mod batch;
pub mod message;
mod pb;
pub mod plan;
pub mod proto;
mod seal;
pub mod session;
pub mod stats;
pub mod zproto;

/// Why a sync record or backup block could not be opened or made. Names the step, never the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("sync: {0}")]
pub struct SyncError(pub(crate) &'static str);
