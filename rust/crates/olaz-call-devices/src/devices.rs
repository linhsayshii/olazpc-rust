//! The devices as one [`CallHost`], with the camera and H.264 in software.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use olaz_call::{
    CallAudio, CallCamera, CallHost, CallUpdate, GroupMember, MemberState, VideoFrame,
};

use crate::{
    Camera, Device, Picture, Pictures, Sound, SoundKind, VideoDecoder, VideoEncoder, lock,
};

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

    /// The rest is for group calls. See the methods of the same names in [`CallHost`].
    fn group_calls(&self) -> bool {
        false
    }
    fn members(&self, _call_id: u32, _members: Vec<GroupMember>) {}
    fn speaking(&self, _call_id: u32, _member: u32, _on: bool) {}
    /// [`Self::peer_picture`] of one member.
    fn member_picture(&self, _member: u32, _picture: Picture) {}
}

/// Stands for the peer of a 1-1 call among the ids of members, which are never 0.
const PEER: u32 = 0;

/// Frames that may wait for the decoder; more means that it cannot keep up.
const WAITING_FRAMES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Microphone,
    Speaker,
    Camera,
}

struct Filming {
    camera: Arc<CallCamera>,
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
    /// The camera the person chose. Stays when it is away.
    chosen_camera: Mutex<Option<String>>,
    sound: Sound,
    filming: Mutex<Option<Filming>>,
    /// One decoder per sender: each stream builds on its own pictures.
    decoding: Mutex<BTreeMap<u32, Decoding>>,
}

impl CallDevices {
    pub fn new(screen: Arc<dyn CallScreen>, camera: impl Camera) -> Self {
        Self {
            screen,
            camera: Box::new(camera),
            chosen_camera: Mutex::default(),
            sound: Sound::default(),
            filming: Mutex::default(),
            decoding: Mutex::default(),
        }
    }

    fn decode(&self, from: u32, frame: VideoFrame) -> bool {
        let mut all = lock(&self.decoding);
        let decoding = match all.entry(from) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => match start_decoder(Arc::clone(&self.screen), from) {
                Ok(decoding) => new.insert(decoding),
                Err(error) => {
                    tracing::error!(error, "no video decoder");
                    return true;
                }
            },
        };
        let failed = decoding.failed.swap(false, Ordering::Relaxed);
        if decoding.skipping && !frame.key {
            return false;
        }
        let sent = decoding.frames.try_send(frame);
        decoding.skipping = matches!(sent, Err(TrySendError::Full(_)));
        !decoding.skipping && !failed
    }

    /// The devices there are now, without switching one on. Can be slow.
    pub fn list(&self, kind: DeviceKind) -> Vec<Device> {
        match kind {
            DeviceKind::Microphone => Sound::list(SoundKind::Microphone),
            DeviceKind::Speaker => Sound::list(SoundKind::Speaker),
            DeviceKind::Camera => self.camera.list(),
        }
    }

    /// Uses this device from now on, `None` for the system's choice, which also stands in while the
    /// device is away. A running call changes at once; that can take seconds for a camera.
    ///
    /// A new camera that shows nothing is reported by [`CallScreen::camera_lost`].
    pub fn choose(&self, kind: DeviceKind, id: Option<String>) {
        match kind {
            DeviceKind::Microphone => self.sound.choose(SoundKind::Microphone, id),
            DeviceKind::Speaker => self.sound.choose(SoundKind::Speaker, id),
            DeviceKind::Camera => {
                *lock(&self.chosen_camera) = id;
                let started = {
                    let mut filming = lock(&self.filming);
                    let runs =
                        |f: &Filming| !f.stop.load(Ordering::Relaxed) && !f.thread.is_finished();
                    let camera = filming
                        .as_ref()
                        .filter(|f| runs(f))
                        .map(|f| Arc::clone(&f.camera));
                    camera.map_or(Ok(()), |camera| self.start_filming(&mut filming, camera))
                };
                if let Err(error) = started {
                    tracing::warn!(error, "chosen camera");
                    self.screen.camera_lost();
                }
            }
        }
    }

    pub fn chosen(&self, kind: DeviceKind) -> Option<String> {
        match kind {
            DeviceKind::Microphone => self.sound.chosen(SoundKind::Microphone),
            DeviceKind::Speaker => self.sound.chosen(SoundKind::Speaker),
            DeviceKind::Camera => lock(&self.chosen_camera).clone(),
        }
    }

    fn start_filming(
        &self,
        filming: &mut Option<Filming>,
        camera: Arc<CallCamera>,
    ) -> Result<(), String> {
        // The old one may still hold the device.
        if let Some(old) = filming.take() {
            old.stop.store(true, Ordering::Relaxed);
            let _ = old.thread.join();
        }
        let encoder = VideoEncoder::new(camera.bit_rate())?;
        let pictures = self
            .camera
            .open(self.chosen(DeviceKind::Camera).as_deref())?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, screen) = (Arc::clone(&stop), Arc::clone(&self.screen));
        let sender = Arc::clone(&camera);
        let thread = std::thread::Builder::new()
            .name("call-camera".to_owned())
            .spawn(move || {
                if let Err(error) = film(pictures, encoder, &sender, &*screen, &stopped) {
                    tracing::warn!(error, "call camera stopped");
                    screen.camera_lost();
                }
            })
            .map_err(|e| e.to_string())?;
        *filming = Some(Filming {
            camera,
            stop,
            thread,
        });
        Ok(())
    }
}

impl CallHost for CallDevices {
    fn changed(&self, update: CallUpdate) {
        self.screen.changed(update);
    }

    fn start_audio(&self, audio: Arc<CallAudio>) -> Result<(), String> {
        self.sound.start(audio)
    }

    fn stop_audio(&self) {
        self.sound.stop();
        // The call is over: without a sender the decoder's thread ends.
        lock(&self.decoding).clear();
    }

    fn start_camera(&self, camera: Arc<CallCamera>) -> Result<(), String> {
        self.start_filming(&mut lock(&self.filming), camera)
    }

    fn stop_camera(&self) {
        if let Some(filming) = &*lock(&self.filming) {
            filming.stop.store(true, Ordering::Relaxed);
        }
    }

    fn video_frame(&self, frame: VideoFrame) -> bool {
        self.decode(PEER, frame)
    }

    fn group_calls(&self) -> bool {
        self.screen.group_calls()
    }

    fn members(&self, call_id: u32, members: Vec<GroupMember>) {
        lock(&self.decoding).retain(|id, _| {
            let here = |m: &GroupMember| m.id == *id && m.state == MemberState::Joined;
            members.iter().any(here)
        });
        self.screen.members(call_id, members);
    }

    fn speaking(&self, call_id: u32, member: u32, on: bool) {
        self.screen.speaking(call_id, member, on);
    }

    fn member_frame(&self, member: u32, frame: VideoFrame) -> bool {
        self.decode(member, frame)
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

fn start_decoder(screen: Arc<dyn CallScreen>, from: u32) -> Result<Decoding, String> {
    let mut decoder = VideoDecoder::new()?;
    let (frames, waiting) = sync_channel::<VideoFrame>(WAITING_FRAMES);
    let failed = Arc::new(AtomicBool::new(false));
    let report = Arc::clone(&failed);
    std::thread::Builder::new()
        .name("call-video".to_owned())
        .spawn(move || {
            for frame in waiting {
                match decoder.decode(&frame) {
                    Ok(Some(picture)) if from == PEER => screen.peer_picture(picture),
                    Ok(Some(picture)) => screen.member_picture(from, picture),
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
