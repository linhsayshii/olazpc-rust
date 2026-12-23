//! Uncompressed pictures, and the conversions around them.

use openh264::formats::YUVSource;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// A picture as video codecs store it (I420, BT.601, limited range). Width and height are even.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    width: usize,
    height: usize,
    /// All of Y, then U, then V, without padding.
    data: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

impl Picture {
    /// A picture of one colour: `yuv` in every pixel.
    pub fn filled(width: usize, height: usize, yuv: [u8; 3]) -> Self {
        let (width, height) = (width & !1, height & !1);
        let pixels = width * height;
        let mut data = vec![yuv[0]; pixels];
        data.resize(pixels + pixels / 4, yuv[1]);
        data.resize(pixels + pixels / 2, yuv[2]);
        Self {
            width,
            height,
            data,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    fn planes_mut(&mut self) -> (&mut [u8], &mut [u8], &mut [u8]) {
        let pixels = self.width * self.height;
        let (y, chroma) = self.data.split_at_mut(pixels);
        let (u, v) = chroma.split_at_mut(pixels / 4);
        (y, u, v)
    }

    /// Copies a decoded picture whose lines may be padded.
    pub(crate) fn copy(source: &impl YUVSource) -> Self {
        let (width, height) = source.dimensions();
        let (sy, su, sv) = source.strides();
        let mut out = Self::filled(width, height, [0; 3]);
        let width = out.width;
        let (y, u, v) = out.planes_mut();
        for (plane, line, from, stride) in [
            (y, width, source.y(), sy),
            (u, width / 2, source.u(), su),
            (v, width / 2, source.v(), sv),
        ] {
            for (to, from) in plane.chunks_exact_mut(line).zip(from.chunks(stride)) {
                to.copy_from_slice(&from[..line]);
            }
        }
        out
    }

    /// From a camera's YUYV lines of `stride` bytes. `None` when the data is too short.
    pub fn from_yuyv(data: &[u8], width: usize, height: usize, stride: usize) -> Option<Self> {
        let mut out = Self::filled(width, height, [0; 3]);
        let (width, height) = (out.width, out.height);
        if width == 0 || stride < 2 * width || data.len() < stride * height {
            return None;
        }
        let (y, u, v) = out.planes_mut();
        for (line, from) in data.chunks(stride).take(height).enumerate() {
            let row = &mut y[line * width..][..width];
            for (x, four) in from[..2 * width].chunks_exact(4).enumerate() {
                (row[2 * x], row[2 * x + 1]) = (four[0], four[2]);
                // Colour of every second line.
                if line % 2 == 0 {
                    let at = line / 2 * (width / 2) + x;
                    (u[at], v[at]) = (four[1], four[3]);
                }
            }
        }
        Some(out)
    }

    /// From a camera's NV12: the lines of brightness, then half as many of both colours by turns.
    /// `None` when the data is too short.
    pub fn from_nv12(data: &[u8], width: usize, height: usize, stride: usize) -> Option<Self> {
        let mut out = Self::filled(width, height, [0; 3]);
        let (light, colour) = data.split_at_checked(stride * height)?;
        let (width, height) = (out.width, out.height);
        if width == 0 || stride < width || colour.len() < stride * (height / 2) {
            return None;
        }
        let (y, u, v) = out.planes_mut();
        for (to, from) in y.chunks_exact_mut(width).zip(light.chunks(stride)) {
            to.copy_from_slice(&from[..width]);
        }
        let half = width / 2;
        let lines = u.chunks_exact_mut(half).zip(v.chunks_exact_mut(half));
        for ((u, v), from) in lines.zip(colour.chunks(stride)) {
            for ((u, v), two) in u.iter_mut().zip(v).zip(from.chunks_exact(2)) {
                (*u, *v) = (two[0], two[1]);
            }
        }
        Some(out)
    }

    /// From one JPEG of a camera's MJPEG stream.
    pub fn from_jpeg(data: &[u8]) -> Result<Self, String> {
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::YCbCr);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
        let pixels = decoder.decode().map_err(|e| e.to_string())?;
        let info = decoder.info().ok_or("no picture in the JPEG")?;
        let stride = 3 * usize::from(info.width);
        let mut out = Self::filled(info.width.into(), info.height.into(), [0; 3]);
        let (width, height) = (out.width, out.height);
        if width == 0 || pixels.len() < stride * height {
            return Err("the JPEG is cut short".to_owned());
        }
        // JPEG uses all 256 levels, video 16 to 235 (brightness) and 16 to 240 (colour).
        let scale = |value: u8, levels: u32| {
            u8::try_from(16 + (u32::from(value) * levels + 127) / 255).unwrap_or(u8::MAX)
        };
        let (y, u, v) = out.planes_mut();
        for (line, from) in pixels.chunks(stride).take(height).enumerate() {
            let row = &mut y[line * width..][..width];
            for (to, pixel) in row.iter_mut().zip(from.chunks_exact(3)) {
                *to = scale(pixel[0], 219);
            }
            if line % 2 == 0 {
                for (x, two) in from[..3 * width].chunks_exact(6).enumerate() {
                    let at = line / 2 * (width / 2) + x;
                    (u[at], v[at]) = (scale(two[1], 224), scale(two[2], 224));
                }
            }
        }
        Ok(out)
    }

    /// Red, green, blue and an opaque alpha for every pixel, for drawing.
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 * self.width * self.height);
        let half = self.width / 2;
        for (line, row) in self.y().chunks_exact(self.width.max(1)).enumerate() {
            let at = line / 2 * half;
            let (us, vs) = (&self.u()[at..][..half], &self.v()[at..][..half]);
            for (two, (u, v)) in row.chunks_exact(2).zip(us.iter().zip(vs)) {
                let (u, v) = (i32::from(*u) - 128, i32::from(*v) - 128);
                // BT.601 in 1/256.
                let (red, green, blue) = (409 * v, -100 * u - 208 * v, 516 * u);
                for y in two {
                    let light = 298 * (i32::from(*y) - 16) + 128;
                    let level = |colour: i32| {
                        u8::try_from(((light + colour) >> 8).clamp(0, 255)).unwrap_or_default()
                    };
                    out.extend([level(red), level(green), level(blue), 255]);
                }
            }
        }
        out
    }
}

impl YUVSource for Picture {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn strides(&self) -> (usize, usize, usize) {
        (self.width, self.width / 2, self.width / 2)
    }

    fn y(&self) -> &[u8] {
        &self.data[..self.width * self.height]
    }

    fn u(&self) -> &[u8] {
        let pixels = self.width * self.height;
        &self.data[pixels..][..pixels / 4]
    }

    fn v(&self) -> &[u8] {
        let pixels = self.width * self.height;
        &self.data[pixels + pixels / 4..]
    }
}
