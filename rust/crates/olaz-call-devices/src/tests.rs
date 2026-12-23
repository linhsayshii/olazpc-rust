//! Everything but the real devices: these need a machine with a microphone and a camera, see the
//! example `try_devices`.

use std::collections::VecDeque;
use std::time::Duration;

use olaz_call::testing::{ACCOUNT, FakeGroup, FakeRelay, FakeServer, call_audio, group_account};
use olaz_call::{CallEngine, CallPhase, Group, Person, Signals};
use openh264::formats::YUVSource;
use tokio::runtime::Handle;

use super::*;
use crate::Voice;

/// Something like speech: a voice of `pitch` Hz with overtones, `pitch / 40` syllables a second.
fn speech(pitch: f32, at: usize, rate: u32) -> f32 {
    #[expect(clippy::cast_precision_loss, reason = "test")]
    let t = at as f32 / rate as f32;
    let voice: f32 = (1u8..12)
        .map(|n| (std::f32::consts::TAU * pitch * f32::from(n) * t).sin() / f32::from(n))
        .sum();
    let syllable = (std::f32::consts::TAU * pitch / 40.0 * t).sin().max(0.0);
    0.2 * voice * syllable
}

fn loudness(samples: &[i16]) -> f64 {
    #[expect(clippy::cast_precision_loss, reason = "test")]
    let count = samples.len().max(1) as f64;
    (samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / count).sqrt()
}

/// Six seconds in a room where the microphone hears the loudspeaker 40 ms later at half volume.
/// Returns the loudness of what goes to the peer in the last two seconds.
fn room(rate: u32, peer_talks: bool, we_talk: bool) -> f64 {
    let audio = call_audio();
    let voice = Voice::new(Arc::clone(&audio));
    let mut speaker = voice.loudspeaker(rate).unwrap();
    let mut microphone = voice.microphone(rate).unwrap();
    let step = rate as usize / 100;
    let mut air = VecDeque::from(vec![0.0; 4 * step]);
    let mut sent = Vec::new();
    for tick in 0..600 {
        if peer_talks {
            #[expect(clippy::cast_possible_truncation, reason = "test")]
            let said: Vec<i16> = (0..160)
                .map(|i| (speech(210.0, tick * 160 + i, 16_000) * 32_768.0) as i16)
                .collect();
            audio.peer_says(&said);
        }
        air.extend((0..step).map(|_| speaker.next_sample() * 0.5));
        microphone.heard((0..step).map(|i| {
            let own = if we_talk {
                speech(120.0, tick * step + i, rate)
            } else {
                0.0
            };
            air.pop_front().unwrap() + own
        }));
        let out = audio.take_captured();
        if tick >= 400 {
            sent.extend(out);
        }
    }
    assert_eq!(sent.len(), 200 * 160, "nothing gets lost at {rate}");
    loudness(&sent)
}

#[test]
fn the_peer_hears_us_and_not_its_own_echo() {
    let own = room(48_000, false, true);
    let echo = room(48_000, true, false);
    let both = room(48_000, true, true);
    assert!(own > 1000.0, "own voice {own}");
    assert!(echo < own / 50.0, "echo {echo}, own voice {own}");
    assert!(
        both > own / 2.0,
        "own voice {own}, while the peer talks {both}"
    );
    for rate in [44_100, 16_000] {
        let same = room(rate, false, true);
        assert!(
            (same / own - 1.0).abs() < 0.1,
            "{same} at {rate}, not {own}"
        );
    }
    assert!(Voice::new(call_audio()).microphone(22_050 + 1).is_err());
}

/// The mean difference of brightness between two pictures.
fn difference(a: &Picture, b: &Picture) -> u64 {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let sum: u64 = a
        .y()
        .iter()
        .zip(b.y())
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    sum / a.y().len() as u64
}

/// A bright bar that moves to the right with `n`, from a camera that pads its lines.
fn moving(n: usize) -> Picture {
    let (width, height, stride) = (640, 480, 1300);
    let mut data = vec![0; stride * height];
    for line in data.chunks_exact_mut(stride) {
        for x in 0..width {
            let light = if (n * 8..n * 8 + 80).contains(&x) {
                220
            } else {
                40
            };
            line[2 * x] = light;
            line[2 * x + 1] = 128;
        }
    }
    Picture::from_yuyv(&data, width, height, stride).unwrap()
}

#[test]
fn video_survives_the_codec() {
    let mut encoder = VideoEncoder::new(1_000_000).unwrap();
    let mut decoder = VideoDecoder::new().unwrap();
    let (mut bytes, mut shown) = (0, 0);
    for n in 0..60 {
        let picture = moving(n);
        let at = Duration::from_millis(33 * n as u64);
        let Some(annexb) = encoder.encode(&picture, at, n == 30).unwrap() else {
            continue;
        };
        // A key frame carries its parameter sets: a decoder can begin there.
        let sets = annexb.windows(5).any(|w| w == [0, 0, 0, 1, 0x67]);
        assert_eq!(sets, n == 0 || n == 30, "frame {n}");
        bytes += annexb.len();
        let frame = VideoFrame {
            annexb,
            key: sets,
            hevc: false,
        };
        if n == 30 {
            decoder = VideoDecoder::new().unwrap();
        }
        let out = decoder.decode(&frame).unwrap().unwrap();
        assert!(difference(&picture, &out) < 6, "frame {n}");
        shown += 1;
    }
    assert!(shown > 45, "{shown} frames");
    assert!(bytes < 250_000, "{bytes} bytes in two seconds");
}

#[test]
fn camera_pictures_have_the_right_colours() {
    let picture = Picture::from_jpeg(include_bytes!("test.jpg")).unwrap();
    assert_eq!((picture.width(), picture.height()), (32, 16));
    let rgba = picture.to_rgba();
    let pixel = |x: usize, y: usize| rgba[4 * (y * 32 + x)..][..4].to_vec();
    for (at, wanted) in [((4, 8), [220, 30, 30]), ((28, 3), [30, 60, 200])] {
        let got = pixel(at.0, at.1);
        assert_eq!(got[3], 255);
        for (a, b) in got.iter().zip(wanted) {
            assert!(a.abs_diff(b) < 12, "{got:?} is not {wanted:?}");
        }
    }
    assert!(Picture::from_jpeg(&include_bytes!("test.jpg")[..100]).is_err());
    assert!(Picture::from_yuyv(&[0; 100], 640, 480, 1280).is_none());
}

#[test]
fn reads_nv12_with_padded_lines() {
    #[rustfmt::skip]
    let data = [
        1, 2, 3, 4, 0, 0,
        5, 6, 7, 8, 0, 0,
        10, 20, 11, 21, 0, 0,
    ];
    let picture = Picture::from_nv12(&data, 4, 2, 6).unwrap();
    assert_eq!(picture.y(), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!((picture.u(), picture.v()), (&[10, 11][..], &[20, 21][..]));
    assert!(Picture::from_nv12(&data[..17], 4, 2, 6).is_none());
}

// ---------------------------------------------------------------- a whole call

/// Its cable is pulled once the flag is set, until the flag is taken.
struct FakeCamera(Arc<AtomicBool>);
struct FakePictures(usize, Arc<AtomicBool>);

impl Camera for FakeCamera {
    fn open(&self, id: Option<&str>) -> Result<Box<dyn Pictures>, String> {
        match id {
            Some("black") => Ok(Box::new(BlackPictures)),
            Some("silent") => Err("no picture".to_owned()),
            _ => Ok(Box::new(FakePictures(0, Arc::clone(&self.0)))),
        }
    }

    fn list(&self) -> Vec<Device> {
        Vec::new()
    }
}

struct BlackPictures;

fn black() -> Picture {
    Picture::from_yuyv(&[0, 128].repeat(640 * 480), 640, 480, 1280).unwrap()
}

impl Pictures for BlackPictures {
    fn next(&mut self) -> Result<Picture, String> {
        std::thread::sleep(Duration::from_millis(33));
        Ok(black())
    }
}

impl Pictures for FakePictures {
    fn next(&mut self) -> Result<Picture, String> {
        std::thread::sleep(Duration::from_millis(33));
        self.0 += 1;
        if self.1.swap(false, Ordering::Relaxed) {
            return Err("unplugged".to_owned());
        }
        Ok(moving(self.0 % 60))
    }
}

#[derive(Default)]
struct Screen {
    phases: Mutex<Vec<CallPhase>>,
    peer: Mutex<Vec<Picture>>,
    own: Mutex<usize>,
    lost: AtomicBool,
    members: Mutex<BTreeMap<u32, Vec<Picture>>>,
}

impl CallScreen for Screen {
    fn changed(&self, update: CallUpdate) {
        lock(&self.phases).push(update.phase);
    }
    fn peer_picture(&self, picture: Picture) {
        lock(&self.peer).push(picture);
    }
    fn own_picture(&self, _: Picture) {
        *lock(&self.own) += 1;
    }
    fn camera_lost(&self) {
        self.lost.store(true, Ordering::Relaxed);
    }
    fn group_calls(&self) -> bool {
        true
    }
    fn member_picture(&self, member: u32, picture: Picture) {
        lock(&self.members).entry(member).or_default().push(picture);
    }
}

/// [`CallDevices`] with a thread in place of the sound card.
struct Phone {
    devices: CallDevices,
    talking: Arc<AtomicBool>,
    heard: Arc<Mutex<Vec<f32>>>,
}

impl CallHost for Phone {
    fn changed(&self, update: CallUpdate) {
        self.devices.changed(update);
    }

    fn start_audio(&self, audio: Arc<CallAudio>) -> Result<(), String> {
        let voice = Voice::new(audio);
        let mut microphone = voice.microphone(48_000)?;
        let mut speaker = voice.loudspeaker(48_000)?;
        self.talking.store(true, Ordering::Relaxed);
        let (talking, heard) = (Arc::clone(&self.talking), Arc::clone(&self.heard));
        std::thread::spawn(move || {
            let started = Instant::now();
            for tick in 0u32.. {
                if !talking.load(Ordering::Relaxed) {
                    return;
                }
                let at = tick as usize * 480;
                microphone.heard((at..at + 480).map(|i| speech(120.0, i, 48_000)));
                lock(&heard).extend((0..480).map(|_| speaker.next_sample()));
                let next = started + Duration::from_millis(10) * tick;
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Ok(())
    }

    fn stop_audio(&self) {
        self.talking.store(false, Ordering::Relaxed);
        self.devices.stop_audio();
    }

    fn start_camera(&self, camera: Arc<CallCamera>) -> Result<(), String> {
        self.devices.start_camera(camera)
    }

    fn stop_camera(&self) {
        self.devices.stop_camera();
    }

    fn video_frame(&self, frame: VideoFrame) -> bool {
        self.devices.video_frame(frame)
    }

    fn group_calls(&self) -> bool {
        self.devices.group_calls()
    }

    fn members(&self, call_id: u32, members: Vec<GroupMember>) {
        self.devices.members(call_id, members);
    }

    fn member_frame(&self, member: u32, frame: VideoFrame) -> bool {
        self.devices.member_frame(member, frame)
    }
}

fn phone(
    signals: Arc<dyn Signals>,
    unplug: &Arc<AtomicBool>,
) -> (CallEngine, Arc<Phone>, Arc<Screen>) {
    let camera = FakeCamera(Arc::clone(unplug));
    let screen = Arc::new(Screen::default());
    let phone = Arc::new(Phone {
        devices: CallDevices::new(Arc::clone(&screen) as Arc<dyn CallScreen>, camera),
        talking: Arc::default(),
        heard: Arc::default(),
    });
    let host = Arc::clone(&phone) as Arc<dyn CallHost>;
    (
        CallEngine::new(signals, host, Handle::current()),
        phone,
        screen,
    )
}

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_phones_see_and_hear_each_other() {
    let relay = FakeRelay::start();
    let server = FakeServer::new(relay.addr, None);
    let unplug = [Arc::default(), Arc::default()];
    let [caller, callee] = [0, 1].map(|side| {
        let phone = phone(server.signals(side), &unplug[side]);
        server.connect(side, &phone.0);
        phone
    });

    let id = caller.0.start(ACCOUNT[1], true).unwrap();
    eventually("ringing", || !lock(&callee.2.phases).is_empty()).await;
    callee.0.answer(id, true);
    for (_, phone, screen) in [&caller, &callee] {
        eventually("video", || lock(&screen.peer).len() > 30).await;
        assert_clear(lock(&screen.peer).last().unwrap());
        assert!(*lock(&screen.own) > 30);
        eventually("voice", || lock(&phone.heard).iter().any(|s| s.abs() > 0.1)).await;
    }

    unplug[0].store(true, Ordering::Relaxed);
    eventually("lost camera", || caller.2.lost.load(Ordering::Relaxed)).await;
    // Off, and on again.
    caller.0.set_camera(id, false);
    caller.0.set_camera(id, true);
    let before = *lock(&caller.2.own);
    eventually("camera again", || *lock(&caller.2.own) > before + 10).await;

    let devices = &caller.1.devices;
    devices.choose(DeviceKind::Camera, Some("black".to_owned()));
    eventually("the other camera", || {
        let peer = lock(&callee.2.peer);
        peer.last().is_some_and(|p| difference(p, &black()) < 6)
    })
    .await;
    caller.2.lost.store(false, Ordering::Relaxed);
    devices.choose(DeviceKind::Camera, Some("silent".to_owned()));
    assert!(caller.2.lost.load(Ordering::Relaxed));
    caller.0.set_camera(id, false);
    let before = *lock(&caller.2.own);
    devices.choose(DeviceKind::Camera, None);
    assert_eq!(
        *lock(&caller.2.own),
        before,
        "choosing does not switch it on"
    );
    caller.0.set_camera(id, true);
    eventually("the first camera", || *lock(&caller.2.own) > before + 10).await;

    caller.0.hang_up(id);
    for (_, phone, screen) in [&caller, &callee] {
        eventually("end", || {
            matches!(lock(&screen.phases).last(), Some(CallPhase::Ended(_)))
        })
        .await;
        assert!(!phone.talking.load(Ordering::Relaxed));
        assert!(lock(&phone.devices.decoding).is_empty());
        eventually("camera off", || {
            lock(&phone.devices.filming)
                .as_ref()
                .is_none_or(|f| f.thread.is_finished())
        })
        .await;
    }
}

fn assert_clear(picture: &Picture) {
    assert_eq!((picture.width(), picture.height()), (640, 480));
    let best = (0..60).map(|n| difference(&moving(n), picture)).min();
    assert!(best.unwrap() < 6, "{best:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_sees_each_member_apart() {
    let server = FakeGroup::start(3);
    let phones = [0, 1, 2].map(|side| {
        let phone = phone(server.signals(side), &Arc::default());
        server.connect(side, &phone.0);
        phone
    });
    let people = [1, 2].map(|side| Person {
        user_id: group_account(side),
        ..Person::default()
    });
    let group = Group {
        people: people.to_vec(),
        ..Group::default()
    };
    let id = phones[0].0.start_group(group, true).unwrap();
    for (engine, _, screen) in &phones[1..] {
        eventually("ringing", || !lock(&screen.phases).is_empty()).await;
        engine.answer(id, true);
    }
    for (_, phone, screen) in &phones {
        eventually("two videos", || {
            let members = lock(&screen.members);
            members.len() == 2 && members.values().all(|p| p.len() > 30)
        })
        .await;
        for pictures in lock(&screen.members).values() {
            assert_clear(pictures.last().unwrap());
        }
        assert!(lock(&screen.peer).is_empty());
        assert_eq!(lock(&phone.devices.decoding).len(), 2);
    }
    // The decoder of somebody who left is not kept.
    phones[2].0.hang_up(id);
    eventually("one video less", || {
        lock(&phones[1].1.devices.decoding).len() == 1
    })
    .await;
    phones[0].0.hang_up(id);
    eventually("end", || {
        matches!(lock(&phones[1].2.phases).last(), Some(CallPhase::Ended(_)))
    })
    .await;
}
