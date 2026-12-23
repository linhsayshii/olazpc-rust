//! Microphone, loudspeaker, echo cancelling, camera and video codec for `olaz-call` (ADR-039).
//!
//! [`CallDevices`] is a complete `CallHost`: an app gives it a [`CallScreen`] to draw on and a
//! [`Camera`]. Without the feature `video` only the sound is left ([`Sound`], [`Voice`]), for an
//! app whose system has a camera and an H.264 codec of its own, like the macOS app.
//!
//! `cargo run -p olaz-call-devices --example try_devices` tries the devices of this machine
//! without calling anybody.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

#[cfg(feature = "video")]
mod camera;
#[cfg(feature = "video")]
mod codec;
#[cfg(feature = "video")]
mod devices;
#[cfg(feature = "video")]
mod picture;
mod sound;
mod voice;

use std::sync::{Mutex, MutexGuard, PoisonError};

#[cfg(all(feature = "video", target_os = "linux"))]
pub use camera::V4lCamera;
#[cfg(feature = "video")]
pub use camera::{Camera, Pictures};
#[cfg(feature = "video")]
pub use codec::{VideoDecoder, VideoEncoder};
#[cfg(feature = "video")]
pub use devices::{CallDevices, CallScreen, DeviceKind};
#[cfg(feature = "video")]
pub use picture::Picture;
pub use sound::{Sound, SoundKind};
pub use voice::{Loudspeaker, Microphone, Voice};

/// A device the person can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The same after a restart.
    pub id: String,
    /// The system's name for it, which can hold a person's name: not for the log.
    pub name: String,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
