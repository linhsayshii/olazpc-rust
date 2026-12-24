//! `--bench-memory`: walks through chats full of pictures and prints how much memory is in use after every step.
//!
//! "heap" is the program's own memory, also what was moved to the swap. "shared" is what it shares with others, such as
//! pictures an outside decoder made. "files" is programs and libraries read from the disk, which the system can drop.
//! "helpers" are the processes it started. "group" is what the system counts for all of these and for the graphics
//! memory of a card without its own; it only means something in a group of its own:
//! `systemd-run --user --scope olaz --bench-memory`.

use std::cell::Cell;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;
use tokio::runtime::{Handle, Runtime};

use super::Ui;
use super::bench::run;
use super::images::Fetch;
use crate::demo::pictures::{GIF_CHAT, PHOTO_CHATS, file_of, photo_chat};

/// Pixels per frame while a chat is scrolled from its end to its start; it is shorter than the frames of [`run`].
const STEP: f64 = 120.0;

/// A line "name: 123 kB" of a file in /proc, in MB.
fn field(text: &str, name: &str) -> u64 {
    let line = text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix([':', ' ']));
    line.and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) / 1024
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The processes started by `pid`, and theirs.
fn helpers(pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for thread in std::fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten() {
        let children = std::fs::read_to_string(thread.path().join("children")).unwrap_or_default();
        out.extend(children.split_whitespace().filter_map(|c| c.parse::<u32>().ok()));
    }
    let deeper: Vec<u32> = out.iter().flat_map(|c| helpers(*c)).collect();
    out.extend(deeper);
    out
}

fn report(step: &str) {
    let me = read("/proc/self/status");
    let helpers: u64 = helpers(std::process::id())
        .into_iter()
        .map(|pid| read(&format!("/proc/{pid}/smaps_rollup")))
        .map(|text| field(&text, "Pss_Anon") + field(&text, "Pss_Shmem"))
        .sum();
    let group = read("/proc/self/cgroup").trim().rsplit("::").next().map(|g| format!("/sys/fs/cgroup{g}"));
    let stat = read(&format!("{}/memory.stat", group.unwrap_or_default()));
    // These are in bytes.
    let group = (field(&stat, "anon") + field(&stat, "shmem") + field(&stat, "kernel")) / 1024;
    println!(
        "{step:<28} heap {:>5}  shared {:>4}  files {:>4}  helpers {helpers:>4}  highest {:>5}  group {group:>5}",
        field(&me, "RssAnon") + field(&me, "VmSwap"),
        field(&me, "RssShmem"),
        field(&me, "RssFile"),
        field(&me, "VmHWM"),
    );
    // The highest value starts again from here.
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

/// Makes the pictures, in a process of its own, and reads them the way the app reads those from the net.
pub(super) fn pictures() -> Option<(Fetch, Handle)> {
    let dir = std::env::temp_dir().join("olaz-bench-pictures");
    std::fs::create_dir_all(&dir).ok()?;
    let made = std::process::Command::new(std::env::current_exe().ok()?).arg("--bench-pictures").arg(&dir).status();
    let runtime = Runtime::new().ok().filter(|_| made.is_ok_and(|m| m.success()))?;
    let handle = runtime.handle().clone();
    // It lives as long as the program.
    std::mem::forget(runtime);
    let fetch = move |link: String| -> Pin<Box<dyn Future<Output = _> + Send>> {
        let file = dir.join(file_of(&link));
        Box::pin(async move { std::fs::read(file).ok().map(Arc::new) })
    };
    Some((Arc::new(fetch), handle))
}

async fn wait(seconds: f64) {
    glib::timeout_future(Duration::from_secs_f64(seconds)).await;
}

impl Ui {
    pub(super) fn bench_memory(self: &Rc<Self>, app: &adw::Application) {
        let (ui, app) = (Rc::clone(self), app.clone());
        glib::spawn_future_local(async move {
            wait(4.0).await;
            let renderer = ui.window.renderer().map(|r| r.type_().name()).unwrap_or_default();
            let (major, minor, micro) = (gtk::major_version(), gtk::minor_version(), gtk::micro_version());
            println!("{renderer}, GTK {major}.{minor}.{micro}, scale {}; all in MB", ui.window.scale_factor());
            report("start");
            ui.select(&photo_chat(0));
            wait(4.0).await;
            report("a chat with photos");
            run("photos up", &ui.message_view, &ui.message_scroll.vadjustment(), -STEP).await;
            wait(3.0).await;
            report("scrolled to its start");
            for i in 1..PHOTO_CHATS {
                ui.select(&photo_chat(i));
                wait(1.5).await;
            }
            wait(2.0).await;
            report("eight more chats");
            let last =
                ui.model.borrow().windows[&photo_chat(0)].iter().rfind(|m| m.kind != olaz_wire::Kind::Text).cloned();
            if let Some(photo) = last {
                ui.view_media(&photo);
                wait(8.0).await;
                report("a photo in the viewer");
            }
            if let Some(dialog) = ui.window.visible_dialog() {
                dialog.close();
            }
            ui.select(GIF_CHAT);
            wait(6.0).await;
            report("a chat with GIFs");
            let first = ui.model.borrow().conversations.first().map(|c| c.id.clone());
            ui.select(&first.unwrap_or_default());
            wait(6.0).await;
            report("a chat without pictures");
            // What closing it does, but a demo that is closed ends soon.
            ui.window.set_visible(false);
            // The decoders outside the program end after 30 seconds without work.
            wait(40.0).await;
            report("the window closed");
            let (tell, told) = tokio::sync::oneshot::channel();
            let (tell, begun) = (Cell::new(Some(tell)), Instant::now());
            ui.window.present();
            if let Some(clock) = ui.window.frame_clock() {
                clock.connect_after_paint(move |_| {
                    if let Some(tell) = tell.take() {
                        let _ = tell.send(());
                    }
                });
                let _ = told.await;
            }
            println!("opened again: drawn after {} ms", begun.elapsed().as_millis());
            wait(4.0).await;
            report("opened again");
            app.quit();
        });
    }
}
