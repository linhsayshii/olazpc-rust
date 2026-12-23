//! The system's microphone and loudspeaker: PipeWire or PulseAudio on Linux (ALSA without them),
//! CoreAudio on macOS.

use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use olaz_call::CallAudio;

use crate::voice::{Loudspeaker, Microphone, Voice};

/// Both devices, until dropped.
///
/// shortcut: a device that disappears stays silent where the system does not move the stream to
/// another one (plain ALSA), reopen on the error callback when somebody needs that.
pub struct Sound {
    _streams: [Stream; 2],
}

impl Sound {
    /// Connects the default microphone and loudspeaker to the call.
    pub fn open(audio: Arc<CallAudio>) -> Result<Self, String> {
        let host = cpal::default_host();
        let voice = Voice::new(audio);

        let device = host.default_output_device().ok_or("no loudspeaker")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let rate = config.sample_rate();
        let output = with_format!(config.sample_format(), T => {
            open(config.config(), |config| {
                let source = voice.loudspeaker(rate)?;
                play::<T>(&device, config, source)
            })
        })?;

        let device = host.default_input_device().ok_or("no microphone")?;
        let config = device.default_input_config().map_err(|e| e.to_string())?;
        let rate = config.sample_rate();
        let input = with_format!(config.sample_format(), T => {
            open(config.config(), |config| {
                let sink = voice.microphone(rate)?;
                record::<T>(&device, config, sink)
            })
        })?;

        output.play().map_err(|e| e.to_string())?;
        input.play().map_err(|e| e.to_string())?;
        tracing::info!(host = host.id().name(), "call sound open");
        Ok(Self {
            _streams: [output, input],
        })
    }
}

/// Runs `$body` with `$t` as the sample type of `$format`.
macro_rules! with_format {
    ($format:expr, $t:ident => $body:expr) => {
        match $format {
            SampleFormat::F32 => {
                type $t = f32;
                $body
            }
            SampleFormat::I16 => {
                type $t = i16;
                $body
            }
            SampleFormat::I32 => {
                type $t = i32;
                $body
            }
            SampleFormat::U8 => {
                type $t = u8;
                $body
            }
            other => Err(format!("sound device with {other} samples")),
        }
    };
}
use with_format;

/// Opens with buffers of 10 ms, or with the device's own size when it takes no other.
fn open(
    mut config: StreamConfig,
    build: impl Fn(StreamConfig) -> Result<Stream, String>,
) -> Result<Stream, String> {
    config.buffer_size = BufferSize::Fixed(config.sample_rate / 100);
    build(config).or_else(|_| {
        config.buffer_size = BufferSize::Default;
        build(config)
    })
}

fn report(error: &cpal::Error) {
    tracing::warn!(%error, "call sound device");
}

fn record<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    mut sink: Microphone,
) -> Result<Stream, String>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &_| {
                sink.heard(data.chunks_exact(channels).map(|frame| {
                    let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                    sum / f32::from(config.channels)
                }));
            },
            |error| report(&error),
            None,
        )
        .map_err(|e| e.to_string())
}

fn play<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    mut source: Loudspeaker,
) -> Result<Stream, String> {
    let channels = usize::from(config.channels);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &_| {
                for frame in data.chunks_exact_mut(channels) {
                    frame.fill(T::from_sample(source.next_sample()));
                }
            },
            |error| report(&error),
            None,
        )
        .map_err(|e| e.to_string())
}
