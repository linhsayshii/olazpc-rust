//! Tries the microphone, the loudspeaker and the camera of this machine, without calling anybody.
//! What the microphone hears is played two seconds later, for ten seconds.

use std::collections::VecDeque;
use std::error::Error;
use std::time::{Duration, Instant};

use olaz_call::testing::call_audio;
use olaz_call_devices::{Sound, SoundKind};

fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    if let Err(error) = camera() {
        println!("Camera: {error}");
    }

    let audio = call_audio();
    for kind in [SoundKind::Microphone, SoundKind::Speaker] {
        println!("{kind:?}: {:#?}", Sound::list(kind));
    }
    let sound = Sound::default();
    sound.start(audio.clone())?;
    println!("Hãy nói vào micro, loa phát lại sau 2 giây. Không được có tiếng vọng lặp mãi.");
    let mut delayed = VecDeque::from(vec![0; 32_000]);
    let (started, mut samples, mut peak) = (Instant::now(), 0, 0);
    let mut second = 1;
    while started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
        let heard = audio.take_captured();
        samples += heard.len();
        peak = heard
            .iter()
            .map(|s| s.unsigned_abs())
            .max()
            .max(Some(peak))
            .unwrap_or(0);
        delayed.extend(&heard);
        audio.peer_says(&delayed.drain(..heard.len()).collect::<Vec<_>>());
        if started.elapsed().as_secs() >= second {
            println!(
                "{second} giây: {samples} mẫu (đúng là {}), mức to nhất {peak}",
                second * 16_000
            );
            (second, peak) = (second + 1, 0);
            if second == 6 {
                let last = Sound::list(SoundKind::Microphone).pop().map(|d| d.id);
                println!("Đổi sang micro {last:?}");
                sound.choose(SoundKind::Microphone, last);
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn camera() -> Result<(), String> {
    use olaz_call_devices::{Camera, V4lCamera, VideoEncoder};

    println!("Camera: {:#?}", V4lCamera.list());
    let mut pictures = V4lCamera.open(None)?;
    let mut encoder = VideoEncoder::new(1_000_000)?;
    let (started, mut count, mut bytes) = (Instant::now(), 0, 0);
    while started.elapsed() < Duration::from_secs(3) {
        let picture = pictures.next()?;
        let frame = encoder.encode(&picture, started.elapsed(), false)?;
        bytes += frame.map_or(0, |f| f.len());
        count += 1;
        if count == 30 {
            let path = std::env::temp_dir().join("olaz-camera.ppm");
            let mut file =
                format!("P6 {} {} 255\n", picture.width(), picture.height()).into_bytes();
            for pixel in picture.to_rgba().chunks_exact(4) {
                file.extend(&pixel[..3]);
            }
            std::fs::write(&path, file).map_err(|e| e.to_string())?;
            println!("Một ảnh từ camera: {}", path.display());
        }
    }
    println!(
        "Camera: {count} ảnh và {} KB H.264 trong 3 giây",
        bytes / 1000
    );
    Ok(())
}
