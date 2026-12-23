//! The devices as one [`CallHost`], with the camera and H.264 in software.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use olaz_call::{CallAudio, CallCamera, CallHost, CallUpdate, VideoFrame};

use crate::{Camera, Picture, Pictures, Sound, VideoDecoder, VideoEncoder, lock};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

/// What the app draws. Called from the call's threads; must return quickly.
pub trait CallScreen: Send + Sync + 'static {
    fn changed(&self, update: CallUpdate);
    fn peer_picture(&self, picture: Picture);
    /// Our own camera, for the small preview.
    fn own_picture(&self, picture: Picture);
    /// The camera stopped by itself. The app switches it off with `CallEngine::set_camera`.
    fn camera_lost(&self);
}

/// Frames that may wait for the decoder; more means that it cannot keep up.
const WAITING_FRAMES: usize = 8;

struct Filming {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

struct Decoding {
    frames: SyncSender<VideoFrame>,
    /// The decoder failed since the last frame.
    failed: Arc<AtomicBool>,
    /// A frame was left out: nothing is of use before the next key frame.
    skipping: bool,
}

/// The devices of this machine as a call's [`CallHost`].
pub struct CallDevices {
    screen: Arc<dyn CallScreen>,
    camera: Box<dyn Camera>,
    sound: Mutex<Option<Sound>>,
    filming: Mutex<Option<Filming>>,
    decoding: Mutex<Option<Decoding>>,
}

impl CallDevices {
    pub fn new(screen: Arc<dyn CallScreen>, camera: impl Camera) -> Self {
        Self {
            screen,
            camera: Box::new(camera),
            sound: Mutex::default(),
            filming: Mutex::default(),
            decoding: Mutex::default(),
        }
    }
}

impl CallHost for CallDevices {
    fn changed(&self, update: CallUpdate) {
        self.screen.changed(update);
    }

    fn start_audio(&self, audio: Arc<CallAudio>) -> Result<(), String> {
        *lock(&self.sound) = Some(Sound::open(audio)?);
        Ok(())
    }

    fn stop_audio(&self) {
        *lock(&self.sound) = None;
        // The call is over: without a sender the decoder's thread ends.
        *lock(&self.decoding) = None;
    }

    fn start_camera(&self, camera: Arc<CallCamera>) -> Result<(), String> {
        let mut filming = lock(&self.filming);
        // The old one may still hold the device.
        if let Some(old) = filming.take() {
            old.stop.store(true, Ordering::Relaxed);
            let _ = old.thread.join();
        }
        let encoder = VideoEncoder::new(camera.bit_rate())?;
        let pictures = self.camera.open()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, screen) = (Arc::clone(&stop), Arc::clone(&self.screen));
        let thread = std::thread::Builder::new()
            .name("call-camera".to_owned())
            .spawn(move || {
                if let Err(error) = film(pictures, encoder, &camera, &*screen, &stopped) {
                    tracing::warn!(error, "call camera stopped");
                    screen.camera_lost();
                }
            })
            .map_err(|e| e.to_string())?;
        *filming = Some(Filming { stop, thread });
        Ok(())
    }

    fn stop_camera(&self) {
        if let Some(filming) = &*lock(&self.filming) {
            filming.stop.store(true, Ordering::Relaxed);
        }
    }

    fn video_frame(&self, frame: VideoFrame) -> bool {
        let mut decoding = lock(&self.decoding);
        if decoding.is_none() {
            match start_decoder(Arc::clone(&self.screen)) {
                Ok(new) => *decoding = Some(new),
                Err(error) => tracing::error!(error, "no video decoder"),
            }
        }
        let Some(decoding) = &mut *decoding else {
            return true;
        };
        let failed = decoding.failed.swap(false, Ordering::Relaxed);
        if decoding.skipping && !frame.key {
            return false;
        }
        let sent = decoding.frames.try_send(frame);
        decoding.skipping = matches!(sent, Err(TrySendError::Full(_)));
        !decoding.skipping && !failed
    }
}

/// Sends the camera's pictures until `stop`.
fn film(
    mut pictures: Box<dyn Pictures>,
    mut encoder: VideoEncoder,
    camera: &CallCamera,
    screen: &dyn CallScreen,
    stop: &AtomicBool,
) -> Result<(), String> {
    let started = Instant::now();
    let mut rate = camera.bit_rate();
    while !stop.load(Ordering::Relaxed) {
        let picture = pictures.next()?;
        // The crate cannot change the rate of a running encoder, and a new one begins with a key
        // frame, so only for a real difference.
        let wanted = camera.bit_rate();
        if wanted.abs_diff(rate) > rate / 4 {
            rate = wanted;
            encoder = VideoEncoder::new(rate)?;
        }
        let at = started.elapsed();
        if let Some(frame) = encoder.encode(&picture, at, camera.take_key_frame_wanted())? {
            camera.send(&frame, u64::try_from(at.as_micros()).unwrap_or_default());
        }
        screen.own_picture(picture);
    }
    Ok(())
}

fn start_decoder(screen: Arc<dyn CallScreen>) -> Result<Decoding, String> {
    let mut decoder = VideoDecoder::new()?;
    let (frames, waiting) = sync_channel::<VideoFrame>(WAITING_FRAMES);
    let failed = Arc::new(AtomicBool::new(false));
    let report = Arc::clone(&failed);
    std::thread::Builder::new()
        .name("call-video".to_owned())
        .spawn(move || {
            for frame in waiting {
                match decoder.decode(&frame) {
                    Ok(Some(picture)) => screen.peer_picture(picture),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::debug!(error, key = frame.key, "video frame not decoded");
                        report.store(true, Ordering::Relaxed);
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Decoding {
        frames,
        failed,
        skipping: false,
    })
}
