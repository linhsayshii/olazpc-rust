//! The system's microphone and loudspeaker: PipeWire or PulseAudio on Linux (ALSA without them),
//! CoreAudio on macOS.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, FromSample, Host, Sample, SampleFormat, SizedSample, Stream,
    StreamConfig,
};
use olaz_call::CallAudio;

use crate::voice::{Loudspeaker, Microphone, Voice};
use crate::{Device, lock};

/// Before a device that failed is opened again: the system may still be moving to another one.
const REOPEN: Duration = Duration::from_millis(500);
/// How often it is tried: a headset that went away can take seconds to give way to the next device.
const REOPEN_TRIES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundKind {
    Microphone,
    Speaker,
}

/// The microphone and the loudspeaker of a call, and which ones the person chose.
#[derive(Default)]
pub struct Sound(Arc<Inner>);

#[derive(Default)]
struct Inner {
    /// By `SoundKind`. Stays when the device is away.
    chosen: Mutex<[Option<String>; 2]>,
    running: Mutex<Option<Running>>,
}

struct Running {
    voice: Arc<Voice>,
    /// By `SoundKind`. `None` when none could be opened.
    streams: [Option<Stream>; 2],
    /// Counts the streams opened for each, so that a late error of an old one is not taken for
    /// one of the new.
    opened: [u32; 2],
}

impl Sound {
    /// Connects the chosen devices to the call, or the system's own choice. Fails without a
    /// loudspeaker; without a microphone the person can still listen, and choose one later.
    pub fn start(&self, audio: Arc<CallAudio>) -> Result<(), String> {
        let mut running = lock(&self.0.running);
        *running = None;
        let mut new = Running {
            voice: Voice::new(audio),
            streams: [None, None],
            opened: [0; 2],
        };
        // The echo canceller should hear the loudspeaker from the first sample on.
        self.0.connect(&mut new, SoundKind::Speaker)?;
        if let Err(error) = self.0.connect(&mut new, SoundKind::Microphone) {
            tracing::warn!(error, "call without a microphone");
        }
        *running = Some(new);
        Ok(())
    }

    pub fn stop(&self) {
        *lock(&self.0.running) = None;
    }

    /// The devices there are now. Asks the sound system only, and opens none.
    pub fn list(kind: SoundKind) -> Vec<Device> {
        let host = cpal::default_host();
        devices(&host, kind)
            .filter_map(|device| {
                Some(Device {
                    id: device.id().ok()?.to_string(),
                    name: device.description().ok()?.name().to_owned(),
                })
            })
            .collect()
    }

    /// Uses the device `id` from now on, `None` for the system's choice. A running call changes at
    /// once, and falls back to the system's choice while the device is away.
    pub fn choose(&self, kind: SoundKind, id: Option<String>) {
        lock(&self.0.chosen)[kind as usize] = id;
        self.0.reconnect(kind, None);
    }

    pub fn chosen(&self, kind: SoundKind) -> Option<String> {
        lock(&self.0.chosen)[kind as usize].clone()
    }
}

/// Microphones or loudspeakers.
fn devices(host: &Host, kind: SoundKind) -> impl Iterator<Item = cpal::Device> + use<> {
    let all = match kind {
        SoundKind::Microphone => host.input_devices(),
        SoundKind::Speaker => host.output_devices(),
    };
    all.into_iter()
        .flatten()
        .filter(|device| !is_monitor(device))
}

/// PulseAudio also offers what a loudspeaker plays as a microphone, and takes it for the default
/// on a machine without one.
fn is_monitor(device: &cpal::Device) -> bool {
    device.id().is_ok_and(|id| id.id().ends_with(".monitor"))
}

impl Inner {
    fn connect(self: &Arc<Self>, running: &mut Running, kind: SoundKind) -> Result<(), String> {
        let at = kind as usize;
        // First, because some systems open a device only once.
        running.streams[at] = None;
        running.opened[at] += 1;
        let watch = Watch {
            sound: Arc::downgrade(self),
            kind,
            opened: running.opened[at],
        };
        let host = cpal::default_host();
        let chosen = lock(&self.chosen)[at].clone();
        let chosen = chosen.and_then(|id| {
            devices(&host, kind).find(|d| d.id().is_ok_and(|other| other.to_string() == id))
        });
        let is_chosen = chosen.is_some();
        let stream = chosen
            .and_then(|device| {
                stream(&device, kind, &running.voice, &watch)
                    .inspect_err(|error| tracing::warn!(error, ?kind, "chosen sound device"))
                    .ok()
            })
            .map_or_else(
                || {
                    let device = match kind {
                        SoundKind::Microphone => host.default_input_device(),
                        SoundKind::Speaker => host.default_output_device(),
                    };
                    let device = device.filter(|device| !is_monitor(device));
                    let device = device.ok_or(format!("no {kind:?}"))?;
                    stream(&device, kind, &running.voice, &watch)
                },
                Ok,
            )?;
        tracing::info!(host = host.id().name(), ?kind, is_chosen, "call sound open");
        running.streams[at] = Some(stream);
        Ok(())
    }

    /// Opens the device of a running call again; with `opened`, only when that one is still in use.
    /// Returns what to pass as `opened` in another try when it could not be opened.
    fn reconnect(self: &Arc<Self>, kind: SoundKind, opened: Option<u32>) -> Option<u32> {
        let mut running = lock(&self.running);
        let running = running.as_mut()?;
        if opened.is_some_and(|opened| opened != running.opened[kind as usize]) {
            return None;
        }
        let error = self.connect(running, kind).err()?;
        tracing::warn!(error, ?kind, "call without a sound device");
        Some(running.opened[kind as usize])
    }
}

/// Hears of the errors of one stream, on the sound system's own thread.
#[derive(Clone)]
struct Watch {
    sound: Weak<Inner>,
    kind: SoundKind,
    opened: u32,
}

impl Watch {
    fn failed(&self, error: &cpal::Error) {
        tracing::warn!(%error, kind = ?self.kind, "call sound device");
        // Unplugged, for one. A stream cannot be closed on its own thread.
        if matches!(
            error.kind(),
            ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated
        ) {
            let watch = self.clone();
            std::thread::spawn(move || {
                let mut opened = watch.opened;
                for _ in 0..REOPEN_TRIES {
                    std::thread::sleep(REOPEN);
                    let Some(sound) = watch.sound.upgrade() else {
                        return;
                    };
                    match sound.reconnect(watch.kind, Some(opened)) {
                        Some(failed) => opened = failed,
                        None => return,
                    }
                }
            });
        }
    }
}

/// Opens `device` and starts it.
fn stream(
    device: &cpal::Device,
    kind: SoundKind,
    voice: &Arc<Voice>,
    watch: &Watch,
) -> Result<Stream, String> {
    let config = match kind {
        SoundKind::Microphone => device.default_input_config(),
        SoundKind::Speaker => device.default_output_config(),
    }
    .map_err(|e| e.to_string())?;
    let rate = config.sample_rate();
    let stream = with_format!(config.sample_format(), T => {
        open(config.config(), |config| match kind {
            SoundKind::Microphone => record::<T>(device, config, voice.microphone(rate)?, watch.clone()),
            SoundKind::Speaker => play::<T>(device, config, voice.loudspeaker(rate)?, watch.clone()),
        })
    })?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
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
            SampleFormat::I24 => {
                type $t = cpal::I24;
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

fn record<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    mut sink: Microphone,
    watch: Watch,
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
            move |error| watch.failed(&error),
            None,
        )
        .map_err(|e| e.to_string())
}

fn play<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    mut source: Loudspeaker,
    watch: Watch,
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
            move |error| watch.failed(&error),
            None,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The device's own format is asked for, and a refused one ends the call.
    #[test]
    fn every_format_of_pulseaudio_is_taken() {
        let size =
            |format| -> Result<usize, String> { with_format!(format, T => Ok(size_of::<T>())) };
        for format in [
            SampleFormat::U8,
            SampleFormat::I16,
            SampleFormat::I24,
            SampleFormat::I32,
            SampleFormat::F32,
        ] {
            assert_eq!(size(format), Ok(format.sample_size()), "{format}");
        }
    }
}
