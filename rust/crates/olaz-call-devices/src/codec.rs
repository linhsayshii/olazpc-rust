//! H.264 in software (OpenH264), the same on every system.

use std::time::Duration;

use olaz_call::VideoFrame;
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode,
};
use openh264::{OpenH264API, Timestamp, decoder};

use crate::Picture;

pub const FRAMES_PER_SECOND: u32 = 30;
/// What zalux-r sends at 640x480. shortcut: fixed, follow the peer's bandwidth feedback when calls
/// on slow networks stutter.
const BITS_PER_SECOND: u32 = 700_000;

pub struct VideoEncoder(Encoder);

impl VideoEncoder {
    pub fn new() -> Result<Self, String> {
        #[expect(clippy::cast_precision_loss, reason = "30")]
        let rate = FrameRate::from_hz(FRAMES_PER_SECOND as f32);
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(BITS_PER_SECOND))
            .max_frame_rate(rate)
            .rate_control_mode(RateControlMode::Bitrate)
            // Phones decode it all in hardware, and one slice is what zalux-r found them to take.
            .profile(Profile::Baseline)
            .num_threads(1)
            .intra_frame_period(IntraFramePeriod::from_num_frames(4 * FRAMES_PER_SECOND));
        Encoder::with_api_config(OpenH264API::from_source(), config)
            .map(Self)
            .map_err(|e| e.to_string())
    }

    /// One frame in Annex-B, `None` when the encoder left it out to stay within its rate.
    pub fn encode(
        &mut self,
        picture: &Picture,
        at: Duration,
        key: bool,
    ) -> Result<Option<Vec<u8>>, String> {
        if key {
            self.0.force_intra_frame();
        }
        let at = Timestamp::from_millis(u64::try_from(at.as_millis()).unwrap_or_default());
        let frame = self.0.encode_at(picture, at).map_err(|e| e.to_string())?;
        Ok(Some(frame.to_vec()).filter(|f| !f.is_empty()))
    }
}

pub struct VideoDecoder(decoder::Decoder);

impl VideoDecoder {
    pub fn new() -> Result<Self, String> {
        decoder::Decoder::new().map(Self).map_err(|e| e.to_string())
    }

    pub fn decode(&mut self, frame: &VideoFrame) -> Result<Option<Picture>, String> {
        if frame.hevc {
            // We tell the peer that we cannot take it.
            return Err("H.265".to_owned());
        }
        let picture = self.0.decode(&frame.annexb).map_err(|e| e.to_string())?;
        Ok(picture.map(|p| Picture::copy(&p)))
    }
}
