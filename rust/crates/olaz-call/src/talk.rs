//! The threads that carry one connected call: receiving, the microphone, and the upkeep of both
//! paths.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::audio::{CallAudio, PEER};
use crate::h264::{FrameAssembler, VideoFrame};
use crate::link::Incoming;
use crate::media::{Media, Received, VideoOut};
use crate::outbox;

pub const TICK: Duration = Duration::from_millis(100);
/// Without video for this long, ask for a key frame again.
const VIDEO_STALLED: Duration = Duration::from_millis(2500);
/// Pictures still on their way when the peer says that its camera is off.
const CAMERA_OFF_TAIL: Duration = Duration::from_millis(500);

/// What the peer tells through the media path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerNews {
    Camera(bool),
    Ended,
}

#[derive(Default)]
pub struct Flags {
    pub stop: AtomicBool,
    /// The call shows video, in either direction.
    pub video: AtomicBool,
    pub own_camera: AtomicBool,
    pub peer_camera: AtomicBool,
    /// The peer switched its video source.
    pub reset_video: AtomicBool,
}

pub struct Talk<M = Media> {
    pub media: Arc<M>,
    pub audio: Arc<CallAudio>,
    pub flags: Arc<Flags>,
    threads: Vec<JoinHandle<()>>,
}

impl Talk<Media> {
    pub fn start(
        media: Media,
        session: String,
        flags: Flags,
        news: impl Fn(PeerNews) + Send + 'static,
        frame: impl Fn(VideoFrame) -> bool + Send + 'static,
    ) -> Result<Self, String> {
        let mut talk = Self::new(media, flags)?;
        talk.media.link.register(&session);
        talk.spawn("call-receive", move |media, audio, flags| {
            receive(media, audio, flags, &news, &frame);
        })?;
        talk.spawn("call-microphone", |media, audio, flags| {
            if let Err(error) = audio.run_sender(&flags.stop, |opus| media.send_audio(opus)) {
                tracing::error!(error, "call encoder stopped");
            }
        })?;
        talk.spawn("call-video-out", send_video)?;
        talk.spawn("call-upkeep", move |media, _, flags| {
            upkeep(media, flags, &session);
        })?;
        Ok(talk)
    }
}

impl<M: Send + Sync + 'static> Talk<M> {
    pub fn new(media: M, flags: Flags) -> Result<Self, String> {
        Ok(Self {
            media: Arc::new(media),
            audio: Arc::new(CallAudio::new()?),
            flags: Arc::new(flags),
            threads: Vec::new(),
        })
    }

    pub fn spawn(
        &mut self,
        name: &str,
        run: impl FnOnce(&M, &CallAudio, &Flags) + Send + 'static,
    ) -> Result<(), String> {
        let (media, audio, flags) = (
            Arc::clone(&self.media),
            Arc::clone(&self.audio),
            Arc::clone(&self.flags),
        );
        let thread = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || run(&media, &audio, &flags))
            .map_err(|e| e.to_string())?;
        self.threads.push(thread);
        Ok(())
    }

    /// Stops everything and waits for it, up to a quarter of a second.
    pub fn stop(mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            if thread.join().is_err() {
                tracing::error!("a call thread crashed");
            }
        }
    }
}

impl<M> Drop for Talk<M> {
    fn drop(&mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
    }
}

/// Our own video, spread over time.
pub fn send_video(media: &impl VideoOut, _: &CallAudio, flags: &Flags) {
    let mut last = Instant::now();
    while !flags.stop.load(Ordering::Relaxed) {
        std::thread::sleep(outbox::STEP);
        let now = Instant::now();
        media.send_due_video(now - last);
        last = now;
    }
}

fn receive(
    media: &Media,
    audio: &CallAudio,
    flags: &Flags,
    news: &impl Fn(PeerNews),
    frame: &impl Fn(VideoFrame) -> bool,
) {
    let mut assembler = FrameAssembler::default();
    let mut buf = [0; 4096];
    let mut camera_off = None;
    while !flags.stop.load(Ordering::Relaxed) {
        if flags.reset_video.swap(false, Ordering::Relaxed) {
            assembler.reset();
        }
        if flags.peer_camera.load(Ordering::Relaxed) {
            camera_off = None;
        } else {
            camera_off.get_or_insert_with(Instant::now);
        }
        match media.link.receive(&mut buf) {
            Incoming::Media(srtp, direct) => match media.receive(srtp, direct) {
                Some(Received::Audio(index, opus)) => audio.receive(PEER, index, opus),
                Some(Received::Video(packet, roc)) => {
                    let (frames, mut lost) = assembler.push(packet, roc);
                    for f in frames {
                        media.pictures.fetch_add(1, Ordering::Relaxed);
                        // A phone that calls says "off" first and may never say "on".
                        if camera_off.is_some_and(|at| at.elapsed() > CAMERA_OFF_TAIL)
                            && !flags.peer_camera.swap(true, Ordering::Relaxed)
                        {
                            news(PeerNews::Camera(true));
                        }
                        lost |= !frame(f);
                    }
                    if lost {
                        media.request_key_frame();
                    }
                }
                Some(Received::Probe(index)) => assembler.note_probe(index),
                None => {}
            },
            Incoming::Rtcp { video, data } => media.receive_rtcp(video, data),
            Incoming::PeerCamera(on) => news(PeerNews::Camera(on)),
            Incoming::PeerEnded => news(PeerNews::Ended),
            Incoming::Nothing => {}
        }
    }
}

/// Keeps both paths open and the peer's congestion control informed. The rhythm is zalux-r's.
fn upkeep(media: &Media, flags: &Flags, session: &str) {
    let started = Instant::now();
    let link = &media.link;
    let mut announced = false;
    let mut hellos_left = 6;
    let (mut hello_at, mut hello_wait) = (started + TICK, TICK);
    for tick in 1u64.. {
        std::thread::sleep(
            (started + TICK * u32::try_from(tick).unwrap_or(u32::MAX))
                .saturating_duration_since(Instant::now()),
        );
        if flags.stop.load(Ordering::Relaxed) {
            return;
        }
        let video = flags.video.load(Ordering::Relaxed);
        let elapsed = started.elapsed();

        if hellos_left > 0 && Instant::now() >= hello_at && link.send_direct_hellos() {
            hellos_left -= 1;
            hello_wait = (hello_wait * 2).min(16 * TICK);
            hello_at = Instant::now() + hello_wait;
        }
        announced = announced || link.announce_direct();
        link.ping_direct(elapsed);

        if tick == 2 {
            link.forward_camera(flags.own_camera.load(Ordering::Relaxed));
        }
        if tick % 2 == 0 {
            media.send_feedback();
            if video {
                media.send_video_report();
            }
        }
        if video {
            let missing = match media.video_silence() {
                None => matches!(tick, 3 | 10 | 20 | 35 | 55),
                Some(silence) => {
                    tick % 25 == 0
                        && silence >= VIDEO_STALLED
                        && flags.peer_camera.load(Ordering::Relaxed)
                }
            };
            if missing {
                media.request_key_frame();
            }
        }
        if tick % 10 == 0 {
            let pictures = media.pictures.swap(0, Ordering::Relaxed);
            link.forward_status(pictures, media.take_audio_packets());
            media.send_audio_report();
        }
        if tick % 20 == 0 {
            link.keepalive(elapsed);
        }
        if tick % 60 == 0 {
            link.register(session);
        }
    }
}
