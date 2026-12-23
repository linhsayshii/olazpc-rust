//! Between the sound devices and the call: takes the peer's voice out of the microphone (echo),
//! quiets background noise, and converts to and from the 16 kHz of the call.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use olaz_call::CallAudio;
use sonora::config::{EchoCanceller, NoiseSuppression};
use sonora::{AudioProcessing, Config, StreamConfig};

use crate::lock;

const CALL: StreamConfig = StreamConfig::new(16_000, 1);
/// 10 ms, the step of the echo canceller.
const CALL_STEP: usize = 160;

/// The call's sound, shared by both devices: the echo canceller has to hear what the loudspeaker
/// plays.
pub struct Voice {
    audio: Arc<CallAudio>,
    processing: Mutex<AudioProcessing>,
}

/// Where the microphone delivers.
pub struct Microphone {
    voice: Arc<Voice>,
    config: StreamConfig,
    waiting: Vec<f32>,
}

/// Where the loudspeaker gets its samples.
pub struct Loudspeaker {
    voice: Arc<Voice>,
    config: StreamConfig,
    ready: VecDeque<f32>,
}

fn device(rate: u32) -> Result<StreamConfig, String> {
    // 10 ms must be a whole number of samples.
    if (8000..=192_000).contains(&rate) && rate.is_multiple_of(100) {
        Ok(StreamConfig::new(rate, 1))
    } else {
        Err(format!("sound device with {rate} samples a second"))
    }
}

impl Voice {
    pub fn new(audio: Arc<CallAudio>) -> Arc<Self> {
        let config = Config {
            echo_canceller: Some(EchoCanceller::default()),
            noise_suppression: Some(NoiseSuppression::default()),
            ..Config::default()
        };
        let processing = AudioProcessing::builder()
            .config(config)
            .capture_config(CALL)
            .render_config(CALL)
            .build();
        Arc::new(Self {
            audio,
            processing: Mutex::new(processing),
        })
    }

    /// A microphone with `rate` samples a second.
    pub fn microphone(self: &Arc<Self>, rate: u32) -> Result<Microphone, String> {
        Ok(Microphone {
            voice: Arc::clone(self),
            config: device(rate)?,
            waiting: Vec::new(),
        })
    }

    /// A loudspeaker with `rate` samples a second.
    pub fn loudspeaker(self: &Arc<Self>, rate: u32) -> Result<Loudspeaker, String> {
        Ok(Loudspeaker {
            voice: Arc::clone(self),
            config: device(rate)?,
            ready: VecDeque::new(),
        })
    }
}

impl Microphone {
    /// Mono samples from -1 to 1, any number at a time.
    pub fn heard(&mut self, samples: impl IntoIterator<Item = f32>) {
        self.waiting.extend(samples);
        let step = self.config.num_frames();
        let mut done = 0;
        for chunk in self.waiting.chunks_exact(step) {
            let mut clean = [0.0; CALL_STEP];
            let result = lock(&self.voice.processing).process_capture_f32_with_config(
                &[chunk],
                &self.config,
                &CALL,
                &mut [&mut clean],
            );
            if let Err(error) = result {
                tracing::error!(?error, "microphone sound not processed");
            }
            self.voice.audio.capture(&clean.map(to_i16));
            done += step;
        }
        self.waiting.drain(..done);
    }
}

impl Loudspeaker {
    /// The next mono sample to play, from -1 to 1.
    pub fn next_sample(&mut self) -> f32 {
        if self.ready.is_empty() {
            let mut call = [0; CALL_STEP];
            self.voice.audio.playback(&mut call);
            let call = call.map(|s| f32::from(s) / 32_768.0);
            let mut out = vec![0.0; self.config.num_frames()];
            let result = lock(&self.voice.processing).process_render_f32_with_config(
                &[&call],
                &CALL,
                &self.config,
                &mut [&mut out],
            );
            if let Err(error) = result {
                tracing::error!(?error, "loudspeaker sound not processed");
            }
            self.ready.extend(out);
        }
        self.ready.pop_front().unwrap_or_default()
    }
}

#[expect(clippy::cast_possible_truncation, reason = "a float cast saturates")]
fn to_i16(sample: f32) -> i16 {
    (sample * 32_768.0) as i16
}
