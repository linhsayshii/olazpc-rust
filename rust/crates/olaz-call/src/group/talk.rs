//! The threads that carry a group call.

use std::sync::atomic::Ordering;
use std::time::Instant;

use super::media::{GroupMedia, Received};
use crate::audio::CallAudio;
use crate::h264::VideoFrame;
use crate::link::Incoming;
use crate::talk::{Flags, PeerNews, TICK, Talk, send_video};

impl Talk<GroupMedia> {
    pub fn start_group(
        media: GroupMedia,
        flags: Flags,
        news: impl Fn(PeerNews) + Send + 'static,
        frame: impl Fn(u32, VideoFrame) -> bool + Send + 'static,
    ) -> Result<Self, String> {
        let mut talk = Self::new(media, flags)?;
        talk.media.begin();
        talk.spawn("call-receive", move |media, audio, flags| {
            receive(media, audio, flags, &news, &frame);
        })?;
        talk.spawn("call-microphone", |media, audio, flags| {
            if let Err(error) = audio.run_sender(&flags.stop, |opus| media.send_audio(opus)) {
                tracing::error!(error, "call encoder stopped");
            }
        })?;
        talk.spawn("call-video-out", send_video)?;
        talk.spawn("call-upkeep", |media, _, flags| upkeep(media, flags))?;
        Ok(talk)
    }
}

fn receive(
    media: &GroupMedia,
    audio: &CallAudio,
    flags: &Flags,
    news: &impl Fn(PeerNews),
    frame: &impl Fn(u32, VideoFrame) -> bool,
) {
    let mut buf = [0; 4096];
    while !flags.stop.load(Ordering::Relaxed) {
        match media.link.receive(&mut buf) {
            Incoming::Media(srtp, _) => match media.receive(srtp) {
                Some(Received::Audio { from, index, opus }) => audio.receive(from, index, opus),
                Some(Received::Video {
                    from,
                    frames,
                    mut lost,
                }) => {
                    for f in frames {
                        lost |= !frame(from, f);
                    }
                    if lost {
                        media.request_key_frame(from);
                    }
                }
                None => {}
            },
            Incoming::Rtcp { video, data } => media.receive_rtcp(video, data),
            Incoming::PeerEnded => news(PeerNews::Ended),
            Incoming::PeerCamera(_) | Incoming::Nothing => {}
        }
    }
}

/// Keeps the stream open and tells the server what we send, want and get. The rhythm is zalux-r's.
fn upkeep(media: &GroupMedia, flags: &Flags) {
    let started = Instant::now();
    let video = flags.video.load(Ordering::Relaxed);
    for tick in 1u64.. {
        let next = started + TICK * u32::try_from(tick).unwrap_or(u32::MAX);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        if flags.stop.load(Ordering::Relaxed) {
            return;
        }
        let camera = flags.own_camera.load(Ordering::Relaxed);
        if tick == 2 {
            media.tell_camera(camera);
        }
        if tick % 2 == 0 {
            media.send_feedback();
            if video {
                media.send_reports(true);
            }
        }
        if tick % 5 == 0 && camera {
            media.send_probe();
        }
        if tick % 10 == 0 {
            media.send_status();
            media.send_reports(false);
            media.send_layers();
            media.subscribe();
        }
        if tick % 20 == 0 {
            media.link.keepalive(started.elapsed());
        }
        if tick % 25 == 0 && video {
            media.request_missing_video();
        }
        if tick % 60 == 0 {
            media.ping();
        }
    }
}
