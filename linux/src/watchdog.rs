//! Logs where the main thread stands when the window stops answering: names of functions only, no data.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gtk::glib;

/// GNOME says "not responding" after five seconds.
const LIMIT: u64 = 4;
const DEPTH: usize = 60;
const SIGNAL: libc::c_int = libc::SIGUSR2;

static FRAMES: [AtomicUsize; DEPTH] = [const { AtomicUsize::new(0) }; DEPTH];
/// Frames in [`FRAMES`], 0 until the thread has written them.
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// Called by the main thread before its loop runs.
pub fn start() {
    let begun = Instant::now();
    let beat = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&beat);
    glib::timeout_add_seconds_local(1, move || {
        beat.store(begun.elapsed().as_secs(), Ordering::Relaxed);
        glib::ControlFlow::Continue
    });
    let main = this_thread();
    let watch = move || {
        let mut stuck_at = None;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let beat = seen.load(Ordering::Relaxed);
            let late = begun.elapsed().as_secs().saturating_sub(beat);
            match stuck_at {
                None if late >= LIMIT => {
                    stuck_at = Some(beat);
                    tracing::warn!(stack = stack_of(main).join(" < "), "the window does not answer");
                }
                Some(at) if beat != at => {
                    stuck_at = None;
                    tracing::warn!(seconds = beat - at, "the window answers again");
                }
                _ => {}
            }
        }
    };
    if let Err(error) = std::thread::Builder::new().name("watchdog".to_owned()).spawn(watch) {
        tracing::warn!(%error, "no watchdog");
    }
}

/// Also makes the thread ready for [`stack_of`].
fn this_thread() -> libc::pthread_t {
    // SAFETY: a zeroed `sigaction` is valid, and the handler has the type that a plain signal wants.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = note_stack as extern "C" fn(libc::c_int) as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigaction(SIGNAL, &raw const action, std::ptr::null_mut());
        libc::pthread_self()
    }
}

/// Runs on the stuck thread, which may hold any lock: it only walks the stack and stores addresses.
extern "C" fn note_stack(_: libc::c_int) {
    let mut count = 0;
    // SAFETY: errno belongs to this thread. Nothing else in the program walks stacks with this crate.
    unsafe {
        let errno = *libc::__errno_location();
        backtrace::trace_unsynchronized(|frame| {
            FRAMES[count].store(frame.ip() as usize, Ordering::Relaxed);
            count += 1;
            count < DEPTH
        });
        *libc::__errno_location() = errno;
    }
    COUNT.store(count, Ordering::Release);
}

/// The functions `thread` is in, innermost first. Empty when it does not even take a signal.
fn stack_of(thread: libc::pthread_t) -> Vec<String> {
    COUNT.store(0, Ordering::Relaxed);
    // SAFETY: the main thread lives as long as the program.
    unsafe { libc::pthread_kill(thread, SIGNAL) };
    std::thread::sleep(Duration::from_millis(500));
    let count = COUNT.load(Ordering::Acquire);
    let mut names = Vec::new();
    for frame in &FRAMES[..count] {
        let address = frame.load(Ordering::Relaxed);
        let mut known = false;
        backtrace::resolve(address as *mut _, |symbol| {
            if let Some(name) = symbol.name() {
                known = true;
                names.push(format!("{name:#}"));
            }
        });
        if !known {
            names.push(place(address));
        }
    }
    // The tables read for the names take tens of MB.
    backtrace::clear_symbol_cache();
    names
}

/// `library+offset`, for a function whose name was stripped.
fn place(address: usize) -> String {
    // SAFETY: a zeroed `Dl_info` is valid, and `dladdr` only looks the address up. The name it gives stays valid as
    // long as the library is loaded.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr(address as *const _, &raw mut info) == 0 || info.dli_fname.is_null() {
            return format!("{address:#x}");
        }
        let path = std::ffi::CStr::from_ptr(info.dli_fname).to_string_lossy();
        let name = path.rsplit('/').next().unwrap_or_default();
        format!("{name}+{:#x}", address - info.dli_fbase as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[inline(never)]
    fn stuck_here(ready: &std::sync::mpsc::Sender<libc::pthread_t>, done: &std::sync::mpsc::Receiver<()>) {
        ready.send(this_thread()).unwrap();
        done.recv().unwrap();
    }

    #[test]
    fn a_stuck_thread_is_found_and_goes_on() {
        let (ready, thread) = std::sync::mpsc::channel();
        let (go, done) = std::sync::mpsc::channel();
        let stuck = std::thread::spawn(move || stuck_here(&ready, &done));
        let stack = stack_of(thread.recv().unwrap());
        assert!(stack.iter().any(|name| name.contains("stuck_here")), "{stack:?}");
        go.send(()).unwrap();
        stuck.join().unwrap();
        assert!(place(gtk::ffi::gtk_get_major_version as *const () as usize).starts_with("libgtk-4.so"));
        assert_eq!(place(0), "0x0");
    }
}
