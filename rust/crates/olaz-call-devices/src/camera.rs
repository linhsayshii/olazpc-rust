//! Cameras.

use crate::Picture;

/// Opens the platform's camera. Linux has [`V4lCamera`]; another platform implements this.
pub trait Camera: Send + Sync + 'static {
    /// Starts the camera, about 640x480 with 30 pictures a second. Dropping the result stops it.
    fn open(&self) -> Result<Box<dyn Pictures>, String>;
}

/// A running camera.
pub trait Pictures: Send {
    /// Waits for the next picture. An error means that the camera is gone.
    fn next(&mut self) -> Result<Picture, String>;
}

#[cfg(target_os = "linux")]
pub use v4l_camera::V4lCamera;

#[cfg(target_os = "linux")]
mod v4l_camera {
    use std::time::Duration;

    use v4l::buffer::Type;
    use v4l::io::mmap::Stream;
    use v4l::io::traits::CaptureStream;
    use v4l::video::Capture;
    use v4l::video::capture::Parameters;
    use v4l::{Device, Format, FourCC};

    use super::{Camera, Pictures};
    use crate::Picture;
    use crate::codec::FRAMES_PER_SECOND;

    const SIZE: (u32, u32) = (640, 480);
    /// A camera that shows nothing for this long is gone.
    const PATIENCE: Duration = Duration::from_secs(3);

    /// The first camera with colour pictures.
    ///
    /// shortcut: reads `/dev/video*`, which a sandboxed app (Flatpak) cannot; use the desktop's
    /// camera portal there.
    pub struct V4lCamera;

    struct Running {
        stream: Stream<'static>,
        format: Format,
    }

    /// Sets the wanted format. `None` when the device does not have it (infrared, metadata).
    fn choose_format(device: &Device) -> Option<Format> {
        [b"YUYV", b"MJPG"].into_iter().find_map(|code| {
            let code = FourCC::new(code);
            let format = device.set_format(&Format::new(SIZE.0, SIZE.1, code)).ok()?;
            (format.fourcc == code).then_some(format)
        })
    }

    impl Camera for V4lCamera {
        fn open(&self) -> Result<Box<dyn Pictures>, String> {
            let mut nodes = v4l::context::enum_devices();
            nodes.sort_by_key(v4l::context::Node::index);
            let mut problem = "no camera".to_owned();
            for node in nodes {
                let device = match Device::with_path(node.path()) {
                    Ok(device) => device,
                    Err(error) => {
                        problem = format!("camera: {error}");
                        continue;
                    }
                };
                let Some(format) = choose_format(&device) else {
                    continue;
                };
                // Some drivers have one speed only.
                let _ = device.set_params(&Parameters::with_fps(FRAMES_PER_SECOND));
                let stream = Stream::with_buffers(&device, Type::VideoCapture, 4);
                let mut running = match stream {
                    Ok(stream) => Running { stream, format },
                    Err(error) => {
                        problem = format!("camera: {error}");
                        continue;
                    }
                };
                running.stream.set_timeout(PATIENCE);
                // The first picture shows whether another program has the camera.
                match running.next() {
                    Ok(_) => return Ok(Box::new(running)),
                    Err(error) => problem = error,
                }
            }
            Err(problem)
        }
    }

    impl Pictures for Running {
        fn next(&mut self) -> Result<Picture, String> {
            let mut broken = 0;
            loop {
                let (data, about) = self.stream.next().map_err(|e| format!("camera: {e}"))?;
                let data = data.get(..about.bytesused as usize).unwrap_or(data);
                let picture = if self.format.fourcc == FourCC::new(b"MJPG") {
                    Picture::from_jpeg(data).ok()
                } else {
                    Picture::from_yuyv(
                        data,
                        self.format.width as usize,
                        self.format.height as usize,
                        self.format.stride as usize,
                    )
                };
                if let Some(picture) = picture {
                    return Ok(picture);
                }
                // Cameras send a few broken pictures while they start.
                broken += 1;
                if broken > 30 {
                    return Err("camera: unreadable pictures".to_owned());
                }
            }
        }
    }
}
