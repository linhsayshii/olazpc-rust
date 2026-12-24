//! The voice of a call: Opus both ways, and a buffer that evens out late and lost packets.
//!
//! The platform supplies the microphone and the loudspeaker as 16 kHz mono samples, and cancels
//! the echo between them (macOS voice processing, PipeWire's echo-cancel on Linux).

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use opus_rs::{Application, OpusDecoder, OpusEncoder};

use crate::link::lock;
use crate::rtp::{AUDIO_CLOCK, FRAME_SAMPLES};

const RATE: i32 = AUDIO_CLOCK.cast_signed();
const FRAME: Duration = Duration::from_millis(20);
/// Without a sample from the microphone for this long, silence is sent instead: the phone takes
/// a stream that stops for a bad network.
const MICROPHONE_GAP: Duration = Duration::from_millis(60);
/// A silent stream that is later than this starts its pace anew.
const MAX_LATE: Duration = Duration::from_millis(500);
/// Microphone samples kept while the sender is late (200 ms).
const MAX_CAPTURED: usize = 10 * FRAME_SAMPLES;

/// Packets collected before playing starts.
const START_DEPTH: usize = 3;
/// More than this (240 ms) is delay nobody wants: skip ahead.
const MAX_DEPTH: usize = 12;
/// Longest gap that is filled in; a longer one is skipped.
const MAX_CONCEALED: u64 = 5;
/// Frames over which the buffer must stay too full before one is dropped.
const TRIM_WINDOW: u32 = 100;
/// The longest Opus packet, 120 ms.
const MAX_PACKET_SAMPLES: usize = 6 * FRAME_SAMPLES;

/// A voice louder than this counts as speaking, until it was quieter for a while.
const SPEAKING: u16 = 600;
const SPEAKING_TAIL: Duration = Duration::from_millis(500);

/// One person we hear.
struct Voice {
    playing: Playing,
    spoke: Option<Instant>,
}

/// The two ends the platform's audio devices plug into.
pub struct CallAudio {
    pub(crate) captured: Mutex<VecDeque<i16>>,
    capturing: Condvar,
    /// Samples came since the last [`Self::microphone_delivered`].
    captured_any: AtomicBool,
    muted: AtomicBool,
    /// By the id its packets carry; [`PEER`] in a 1-1 call.
    voices: Mutex<BTreeMap<u32, Voice>>,
}

/// The only voice of a 1-1 call.
pub(crate) const PEER: u32 = 0;

impl CallAudio {
    pub(crate) fn new() -> Result<Self, &'static str> {
        // Fails here instead of in the middle of the call.
        Playing::new()?;
        Ok(Self {
            captured: Mutex::default(),
            capturing: Condvar::new(),
            captured_any: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            voices: Mutex::default(),
        })
    }

    /// Takes microphone samples: 16 kHz, mono, any number at a time. Safe to call from the
    /// device's callback.
    pub fn capture(&self, samples: &[i16]) {
        let mut captured = lock(&self.captured);
        captured.extend(samples);
        let excess = captured.len().saturating_sub(MAX_CAPTURED);
        captured.drain(..excess);
        drop(captured);
        self.captured_any.store(true, Ordering::Relaxed);
        self.capturing.notify_one();
    }

    /// Whether the microphone delivered anything since the last call of this.
    pub(crate) fn microphone_delivered(&self) -> bool {
        self.captured_any.swap(false, Ordering::Relaxed)
    }

    /// Fills `out` with the voices of the others, or silence: 16 kHz, mono. Called by the loudspeaker's
    /// callback, whose pace is the pace of playing.
    pub fn playback(&self, out: &mut [i16]) {
        out.fill(0);
        let mut one = vec![0; out.len()];
        for voice in lock(&self.voices).values_mut() {
            voice.playing.pull(&mut one);
            if one.iter().any(|s| s.unsigned_abs() > SPEAKING) {
                voice.spoke = Some(Instant::now());
            }
            for (sum, sample) in out.iter_mut().zip(&one) {
                *sum = sum.saturating_add(*sample);
            }
        }
    }

    /// Who speaks right now.
    pub(crate) fn speakers(&self) -> Vec<u32> {
        let speaks = |v: &Voice| v.spoke.is_some_and(|at| at.elapsed() < SPEAKING_TAIL);
        let voices = lock(&self.voices);
        voices
            .iter()
            .filter(|(_, v)| speaks(v))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Changes the buffer of `from`, made on first use.
    pub(crate) fn with_voice(&self, from: u32, change: impl FnOnce(&mut Playing)) {
        let mut voices = lock(&self.voices);
        let voice = match voices.entry(from) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => match Playing::new() {
                Ok(playing) => new.insert(Voice {
                    playing,
                    spoke: None,
                }),
                Err(_) => return,
            },
        };
        change(&mut voice.playing);
    }

    /// Forgets the voices of all but `present`.
    pub(crate) fn keep_voices(&self, present: &[u32]) {
        lock(&self.voices).retain(|id, _| present.contains(id));
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    /// One Opus packet of `from`.
    pub(crate) fn receive(&self, from: u32, index: u64, opus: Vec<u8>) {
        self.with_voice(from, |playing| playing.push(index, opus));
    }

    /// The next 20 ms of microphone, or `None` when there is nothing by `deadline`.
    fn next_frame(&self, deadline: Instant) -> Option<Vec<i16>> {
        let mut captured = lock(&self.captured);
        while captured.len() < FRAME_SAMPLES {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            captured = self
                .capturing
                .wait_timeout(captured, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Some(captured.drain(..FRAME_SAMPLES).collect())
    }

    /// Encodes the microphone until `stop`, handing over 50 packets a second.
    pub(crate) fn run_sender(
        &self,
        stop: &AtomicBool,
        mut send: impl FnMut(&[u8]),
    ) -> Result<(), &'static str> {
        let mut encoder = voice_encoder()?;
        let silence = vec![0; FRAME_SAMPLES];
        let mut packet = [0; 1275];
        let mut deadline = Instant::now() + FRAME;
        while !stop.load(Ordering::Relaxed) {
            let frame = self.next_frame(deadline);
            deadline = match frame {
                Some(_) => Instant::now() + MICROPHONE_GAP,
                None => after_silence(deadline, Instant::now()),
            };
            let frame = frame
                .filter(|_| !self.muted.load(Ordering::Relaxed))
                .unwrap_or_else(|| silence.clone());
            let len = encoder.encode_i16(&frame, FRAME_SAMPLES, &mut packet)?;
            send(&packet[..len]);
        }
        Ok(())
    }
}

/// The next deadline when nothing came by the last one. Counted from that one, so that silence
/// keeps the pace too. A thread that woke late catches up, but not on a whole pause of the machine.
fn after_silence(deadline: Instant, now: Instant) -> Instant {
    if now.saturating_duration_since(deadline) < MAX_LATE {
        deadline + FRAME
    } else {
        now
    }
}

fn voice_encoder() -> Result<OpusEncoder, &'static str> {
    let mut encoder = OpusEncoder::new(RATE, 1, Application::Voip)?;
    // Below about 19 kbit/s the encoder drops the copy that lets the peer rebuild a lost packet
    // from the next one.
    encoder.bitrate_bps = 24_000;
    encoder.use_inband_fec = true;
    encoder.packet_loss_perc = 10;
    Ok(encoder)
}

pub(crate) struct Playing {
    decoder: OpusDecoder,
    packets: BTreeMap<u64, Vec<u8>>,
    /// Index to play next, `None` while the buffer fills.
    next: Option<u64>,
    /// Frames made up since the last packet.
    concealed: u64,
    pub(crate) decoded: VecDeque<i16>,
    /// Fewest packets waiting in this window, and frames played in it.
    lowest: usize,
    played: u32,
}

impl Playing {
    fn new() -> Result<Self, &'static str> {
        Ok(Self {
            decoder: OpusDecoder::new(RATE, 1)?,
            packets: BTreeMap::new(),
            next: None,
            concealed: 0,
            decoded: VecDeque::new(),
            lowest: usize::MAX,
            played: 0,
        })
    }

    fn push(&mut self, index: u64, opus: Vec<u8>) {
        if self.next.is_some_and(|next| index < next) {
            return;
        }
        self.packets.insert(index, opus);
        if self.packets.len() > MAX_DEPTH {
            self.packets.pop_first();
            if self.next.is_some() {
                self.next = self.packets.first_key_value().map(|(i, _)| *i);
            }
        }
    }

    fn pull(&mut self, out: &mut [i16]) {
        while self.decoded.len() < out.len() {
            self.play_one();
        }
        let len = out.len();
        for (slot, sample) in out.iter_mut().zip(self.decoded.drain(..len)) {
            *slot = sample;
        }
    }

    /// Appends one packet's worth of sound, always something.
    fn play_one(&mut self) {
        if self.next.is_none() && self.packets.len() >= START_DEPTH {
            self.next = self.packets.first_key_value().map(|(i, _)| *i);
        }
        if self.next.is_some() {
            self.trim();
        }
        let Some(next) = self.next else {
            self.decoded.extend([0; FRAME_SAMPLES]);
            return;
        };
        if let Some(packet) = self.packets.remove(&next) {
            self.next = Some(next + 1);
            self.concealed = 0;
            self.decode(|d, out| d.decode(&packet, MAX_PACKET_SAMPLES, out));
            return;
        }
        match self.packets.first_key_value() {
            Some((&after, _)) if after - next > MAX_CONCEALED => {
                self.next = Some(after);
                self.play_one();
            }
            Some((&after, packet)) => {
                // Lost: the packet right after carries a rough copy.
                let packet = (after == next + 1).then(|| packet.clone());
                self.next = Some(next + 1);
                self.decode(|d, out| d.decode_fec(&packet.unwrap_or_default(), FRAME_SAMPLES, out));
            }
            // Nothing has arrived: stretch the sound a little, then wait for the buffer to fill.
            None if self.concealed < MAX_CONCEALED => {
                self.concealed += 1;
                self.decode(|d, out| d.decode(&[], FRAME_SAMPLES, out));
            }
            None => {
                self.next = None;
                self.concealed = 0;
                self.decoded.extend([0; FRAME_SAMPLES]);
            }
        }
    }

    /// After a slow spell the buffer stays fuller than needed: drops one frame every two seconds
    /// until the delay is back to normal.
    fn trim(&mut self) {
        self.lowest = self.lowest.min(self.packets.len());
        self.played += 1;
        if self.played < TRIM_WINDOW {
            return;
        }
        if self.lowest > START_DEPTH
            && let Some((index, packet)) = self.packets.pop_first()
        {
            let before = self.decoded.len();
            self.decode(|d, out| d.decode(&packet, MAX_PACKET_SAMPLES, out));
            self.decoded.truncate(before);
            self.next = Some(index + 1);
        }
        (self.lowest, self.played) = (usize::MAX, 0);
    }

    fn decode(
        &mut self,
        run: impl FnOnce(&mut OpusDecoder, &mut [f32]) -> Result<usize, &'static str>,
    ) {
        let mut pcm = [0f32; MAX_PACKET_SAMPLES];
        let len = match run(&mut self.decoder, &mut pcm) {
            Ok(len) if len > 0 => len.min(pcm.len()),
            // A broken packet is 20 ms of silence.
            _ => {
                pcm.fill(0.0);
                FRAME_SAMPLES
            }
        };
        #[expect(clippy::cast_possible_truncation, reason = "a float cast saturates")]
        self.decoded
            .extend(pcm[..len].iter().map(|s| (s * 32_768.0) as i16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 20 ms pieces of a 400 Hz tone.
    fn tone(frames: usize) -> Vec<Vec<i16>> {
        let samples: Vec<i16> = (0..frames * FRAME_SAMPLES)
            .map(|i| {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_precision_loss,
                    reason = "test"
                )]
                let s =
                    ((i as f32 * 400.0 * std::f32::consts::TAU / 16_000.0).sin() * 8000.0) as i16;
                s
            })
            .collect();
        samples.chunks(FRAME_SAMPLES).map(<[i16]>::to_vec).collect()
    }

    fn encoded(frames: usize) -> Vec<Vec<u8>> {
        let mut encoder = voice_encoder().unwrap();
        tone(frames)
            .iter()
            .map(|f| {
                let mut out = [0; 1275];
                let len = encoder.encode_i16(f, FRAME_SAMPLES, &mut out).unwrap();
                out[..len].to_vec()
            })
            .collect()
    }

    fn loudness(samples: &[i16]) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "test")]
        let count = samples.len() as f64;
        (samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / count).sqrt()
    }

    /// Share of the energy at 400 Hz.
    fn tone_share(samples: &[i16]) -> f64 {
        let (mut re, mut im, mut all) = (0.0, 0.0, 0.0);
        for (i, s) in (0u32..).zip(samples) {
            let angle = f64::from(i) * 400.0 * std::f64::consts::TAU / 16_000.0;
            re += f64::from(*s) * angle.cos();
            im += f64::from(*s) * angle.sin();
            all += f64::from(*s).powi(2);
        }
        #[expect(clippy::cast_precision_loss, reason = "test")]
        let count = samples.len() as f64;
        2.0 * (re * re + im * im) / (count * all)
    }

    fn play(p: &mut Playing, frames: usize) -> Vec<i16> {
        let mut out = vec![0; frames * FRAME_SAMPLES];
        p.pull(&mut out);
        out
    }

    #[test]
    fn a_tone_survives_the_codec() {
        let mut p = Playing::new().unwrap();
        let mut out = Vec::new();
        for (i, packet) in (100u64..).zip(encoded(60)) {
            p.push(i, packet);
            out.extend(play(&mut p, 1));
        }
        assert_eq!(loudness(&out[..2 * FRAME_SAMPLES]), 0.0, "still filling");
        let steady = &out[20 * FRAME_SAMPLES..];
        assert!(
            (4000.0..7500.0).contains(&loudness(steady)),
            "{}",
            loudness(steady)
        );
        assert!(tone_share(steady) > 0.9, "{}", tone_share(steady));
    }

    #[test]
    fn lost_and_reordered_packets_leave_no_hole() {
        let mut p = Playing::new().unwrap();
        let mut packets: Vec<_> = (100u64..).zip(encoded(80)).collect();
        packets.swap(40, 41);
        let mut out = Vec::new();
        for (n, (i, packet)) in packets.into_iter().enumerate() {
            if n % 10 != 5 {
                p.push(i, packet);
            }
            out.extend(play(&mut p, 1));
        }
        let quietest = out[20 * FRAME_SAMPLES..]
            .chunks(FRAME_SAMPLES)
            .map(loudness)
            .fold(f64::MAX, f64::min);
        assert!(quietest > 1000.0, "{quietest}");
    }

    /// The tone changes in the lost packet, which only the copy in the next packet can tell.
    #[test]
    fn a_lost_packet_is_rebuilt_from_the_next_one() {
        let mut encoder = voice_encoder().unwrap();
        let mut p = Playing::new().unwrap();
        let mut rebuilt = Vec::new();
        for (i, mut frame) in (0u64..).zip(tone(16)) {
            if i < 11 {
                frame.fill(0);
            }
            let mut packet = [0; 1275];
            let len = encoder
                .encode_i16(&frame, FRAME_SAMPLES, &mut packet)
                .unwrap();
            if i != 12 {
                p.push(i, packet[..len].to_vec());
            }
        }
        p.next = Some(3); // the buffer kept the last twelve
        for i in 3..16 {
            let sound = play(&mut p, 1);
            if i == 12 {
                rebuilt = sound;
            }
        }
        assert!(loudness(&rebuilt) > 2000.0, "{}", loudness(&rebuilt));
    }

    #[test]
    fn silence_refills_the_buffer_and_a_jump_is_skipped() {
        let mut p = Playing::new().unwrap();
        let packets = encoded(12);
        for (i, packet) in (0u64..).zip(&packets[..3]) {
            p.push(i, packet.clone());
        }
        play(&mut p, 3);
        assert_eq!(p.next, Some(3));
        play(&mut p, 5);
        assert_eq!(p.next, Some(3), "late packets would still play");
        play(&mut p, 1);
        assert_eq!(p.next, None, "waits for three packets again");
        for (i, packet) in (50u64..).zip(&packets[3..6]) {
            p.push(i, packet.clone());
        }
        play(&mut p, 1);
        assert_eq!(p.next, Some(51));
        p.push(900, packets[6].clone());
        play(&mut p, 3);
        assert_eq!(p.next, Some(901));
        p.push(5, packets[0].clone());
        assert!(p.packets.is_empty(), "too late");
    }

    #[test]
    fn a_full_buffer_shrinks_back() {
        let mut p = Playing::new().unwrap();
        let packets = encoded(1);
        for i in 0..40 {
            p.push(i, packets[0].clone());
        }
        assert_eq!(p.packets.len(), MAX_DEPTH);
        for i in 40..1400 {
            play(&mut p, 1);
            p.push(i, packets[0].clone());
        }
        assert!(p.packets.len() <= START_DEPTH + 1, "{}", p.packets.len());
    }

    #[test]
    fn garbage_is_silence_not_a_crash() {
        let mut p = Playing::new().unwrap();
        for i in 0..3000 {
            let len = usize::from(rand::random::<u8>());
            p.push(i, (0..len).map(|_| rand::random::<u8>()).collect());
            play(&mut p, 1);
        }
    }

    /// On a clock of its own: a busy machine must not decide this.
    #[test]
    fn the_sender_keeps_its_pace_without_a_microphone() {
        let packets_in_a_second = |busy: Duration| {
            let started = Instant::now();
            let (mut now, mut deadline, mut sent) = (started, started + FRAME, 0);
            while now < started + busy + Duration::from_secs(1) {
                now = now.max(deadline);
                deadline = after_silence(deadline, now);
                sent += 1;
                // The machine does something else for a moment.
                if sent == 5 {
                    now += busy;
                }
            }
            sent
        };
        assert_eq!(packets_in_a_second(Duration::ZERO), 50);
        assert_eq!(packets_in_a_second(Duration::from_millis(400)), 70);
        let after_a_pause = packets_in_a_second(Duration::from_secs(60));
        assert!((49..=52).contains(&after_a_pause), "{after_a_pause}");
    }

    #[test]
    fn muting_sends_silence() {
        let audio = CallAudio::new().unwrap();
        let run = |muted| {
            audio.set_muted(muted);
            let stop = AtomicBool::new(false);
            let mut p = Playing::new().unwrap();
            let mut index = 0;
            std::thread::scope(|s| {
                s.spawn(|| {
                    audio
                        .run_sender(&stop, |packet| {
                            p.push(index, packet.to_vec());
                            index += 1;
                        })
                        .unwrap();
                });
                for frame in tone(10) {
                    audio.capture(&frame);
                    std::thread::sleep(Duration::from_millis(5));
                }
                while lock(&audio.captured).len() >= FRAME_SAMPLES {
                    std::thread::sleep(Duration::from_millis(5));
                }
                stop.store(true, Ordering::Relaxed);
            });
            loudness(&play(&mut p, 10))
        };
        assert!(run(true) < 5.0);
        assert!(run(false) > 1000.0);
    }
}
