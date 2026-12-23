//! Cameras.

use crate::{Device, Picture};

/// Opens the platform's camera. Linux has [`V4lCamera`]; another platform implements this.
pub trait Camera: Send + Sync + 'static {
    /// Starts the camera `id`, or the system's first one when that is not there, about 640x480 with
    /// 30 pictures a second. Dropping the result stops it.
    fn open(&self, id: Option<&str>) -> Result<Box<dyn Pictures>, String>;

    /// The cameras there are now, without starting one.
    fn list(&self) -> Vec<Device>;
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
    use v4l::context::Node;
    use v4l::io::mmap::Stream;
    use v4l::io::traits::CaptureStream;
    use v4l::video::Capture;
    use v4l::video::capture::Parameters;
    use v4l::{Device, Format, FourCC};

    use super::{Camera, Pictures};
    use crate::Picture;
    use crate::codec::FRAMES_PER_SECOND;

    /// What we can read. Virtual cameras offer formats in which they then send nothing.
    const CODES: [&[u8; 4]; 3] = [b"YUYV", b"MJPG", b"NV12"];
    const SIZE: (u32, u32) = (640, 480);
    /// A camera that shows nothing for this long is gone.
    const PATIENCE: Duration = Duration::from_secs(3);

    /// The chosen camera, else the first with colour pictures, and no other when that one shows
    /// nothing: the next may be the phone of the person who is calling, and taking its camera silences the call.
    ///
    /// shortcut: reads `/dev/video*`, which a sandboxed app (Flatpak) cannot; use the desktop's
    /// camera portal there.
    pub struct V4lCamera;

    struct Running {
        stream: Stream<'static>,
        format: Format,
    }

    /// Starts `device` with pictures in `code` and waits for the first one. `None` when it does
    /// not have that format (infrared, metadata).
    fn start(device: &Device, code: FourCC) -> Option<Result<Running, String>> {
        let format = device
            .set_format(&Format::new(SIZE.0, SIZE.1, code))
            .ok()
            .filter(|f| f.fourcc == code)?;
        // Some drivers have one speed only.
        let _ = device.set_params(&Parameters::with_fps(FRAMES_PER_SECOND));
        let mut running = match Stream::with_buffers(device, Type::VideoCapture, 4) {
            Ok(stream) => Running { stream, format },
            Err(error) => return Some(Err(format!("camera: {error}"))),
        };
        running.stream.set_timeout(PATIENCE);
        // The first picture shows whether another program has the camera.
        Some(running.next().map(|_| running))
    }

    fn nodes() -> Vec<Node> {
        let mut nodes = v4l::context::enum_devices();
        nodes.sort_by_key(Node::index);
        nodes
    }

    /// The nodes with colour pictures, by name. The number of a node can change with the next start and
    /// then stand for another camera, so it is no id. Equal names are numbered.
    fn named() -> Vec<(String, Node)> {
        let mut all: Vec<(String, Node)> = Vec::new();
        for node in nodes() {
            let formats = Device::with_path(node.path()).and_then(|d| d.enum_formats());
            let readable = |f: &v4l::format::Description| CODES.contains(&&f.fourcc.repr);
            if !formats.is_ok_and(|all| all.iter().any(readable)) {
                continue;
            }
            let name = node.name().unwrap_or_else(|| "Camera".to_owned());
            let name = name.trim_end().to_owned();
            let same = all.iter().filter(|(n, _)| n.starts_with(&name)).count();
            let name = if same == 0 {
                name
            } else {
                format!("{name} ({})", same + 1)
            };
            all.push((name, node));
        }
        all
    }

    impl Camera for V4lCamera {
        fn list(&self) -> Vec<crate::Device> {
            named()
                .into_iter()
                .map(|(name, _)| crate::Device {
                    id: name.clone(),
                    name,
                })
                .collect()
        }

        fn open(&self, id: Option<&str>) -> Result<Box<dyn Pictures>, String> {
            let chosen = id.and_then(|id| named().into_iter().find(|(name, _)| name == id));
            let nodes = chosen.map_or_else(nodes, |(_, node)| vec![node]);
            let mut problem = "no camera".to_owned();
            for node in nodes {
                let device = match Device::with_path(node.path()) {
                    Ok(device) => device,
                    Err(error) => {
                        problem = format!("camera: {error}");
                        continue;
                    }
                };
                let mut silent = None;
                for code in CODES {
                    // The path, not the name, which can be a person's.
                    let (path, format) = (node.path(), String::from_utf8_lossy(code));
                    match start(&device, FourCC::new(code)) {
                        Some(Ok(running)) => {
                            tracing::info!(?path, %format, "call camera open");
                            return Ok(Box::new(running));
                        }
                        Some(Err(error)) => {
                            tracing::info!(error, ?path, %format, "camera gives no picture");
                            silent = Some(error);
                        }
                        None => {}
                    }
                }
                if let Some(error) = silent {
                    return Err(error);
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
                    let read = if self.format.fourcc == FourCC::new(b"NV12") {
                        Picture::from_nv12
                    } else {
                        Picture::from_yuyv
                    };
                    let f = &self.format;
                    read(data, f.width as usize, f.height as usize, f.stride as usize)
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
