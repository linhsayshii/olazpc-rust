//! `--bench-scroll`: scrolls the chat and the list of chats one step per frame, and prints how long the frames took.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::{gdk, glib};

use super::Ui;

/// Pixels per frame: a turn of the wheel, a hard flick.
const STEPS: [f64; 2] = [40.0, 240.0];
const FRAMES: usize = 300;

fn line(what: &str, mut ms: Vec<f64>) -> String {
    ms.sort_by(f64::total_cmp);
    let at = |p: usize| ms.get((ms.len() * p / 100).min(ms.len().saturating_sub(1))).copied().unwrap_or(0.0);
    let late = ms.iter().filter(|t| **t > 1000.0 / 60.0 + 1.0).count();
    format!("{what} p50 {:.1} p95 {:.1} p99 {:.1} max {:.1} ms, late {late}", at(50), at(95), at(99), at(100))
}

/// Moves `view` by `step` for [`FRAMES`] frames. "work" is the main thread's part of a frame, "gap" is what the eye sees.
pub(super) async fn run(name: &str, view: &gtk::ListView, bar: &gtk::Adjustment, step: f64) {
    let Some(clock) = view.frame_clock() else { return };
    let new = || Rc::new(RefCell::new(Vec::new()));
    let (rows, work, gaps) = (new(), new(), new());
    let started = Rc::new(Cell::new(Instant::now()));
    let begin = clock.connect_before_paint({
        let started = Rc::clone(&started);
        move |_| started.set(Instant::now())
    });
    // Everything before the drawing: new rows, their styles and sizes.
    let laid_out = clock.connect_layout({
        let (rows, started) = (Rc::clone(&rows), Rc::clone(&started));
        move |_| rows.borrow_mut().push(started.get().elapsed().as_secs_f64() * 1000.0)
    });
    let end = clock.connect_after_paint({
        let work = Rc::clone(&work);
        move |_| work.borrow_mut().push(started.get().elapsed().as_secs_f64() * 1000.0)
    });
    let (tell, done) = tokio::sync::oneshot::channel();
    let (tell, last, seen, bar) = (Cell::new(Some(tell)), Cell::new(0), Rc::clone(&gaps), bar.clone());
    view.add_tick_callback(move |_, clock: &gdk::FrameClock| {
        let now = clock.frame_time();
        let before = last.replace(now);
        if before > 0 {
            seen.borrow_mut().push((now - before) as f64 / 1000.0);
        }
        bar.set_value(bar.value() + step);
        if seen.borrow().len() < FRAMES {
            return glib::ControlFlow::Continue;
        }
        if let Some(tell) = tell.take() {
            let _ = tell.send(());
        }
        glib::ControlFlow::Break
    });
    let _ = done.await;
    clock.disconnect(begin);
    clock.disconnect(end);
    clock.disconnect(laid_out);
    println!("{name} {:>4} px/frame: {}", step.abs(), line("rows", rows.take()));
    println!("{name} {:>4} px/frame: {}", step.abs(), line("work", work.take()));
    println!("{name} {:>4} px/frame: {}", step.abs(), line("gap ", gaps.take()));
}

impl Ui {
    pub(super) fn bench_scroll(self: &Rc<Self>, app: &adw::Application) {
        let (ui, app) = (Rc::clone(self), app.clone());
        glib::spawn_future_local(async move {
            glib::timeout_future(Duration::from_secs(2)).await;
            let renderer = ui.window.renderer().map(|r| r.type_().name()).unwrap_or_default();
            println!("{renderer}, GTK {}.{}.{}", gtk::major_version(), gtk::minor_version(), gtk::micro_version());
            let chat = ui.message_scroll.vadjustment();
            for step in STEPS {
                run("chat up  ", &ui.message_view, &chat, -step).await;
                run("chat down", &ui.message_view, &chat, step).await;
            }
            if let Some(list) = ui.lists.view.vadjustment() {
                for step in STEPS {
                    run("list down", &ui.lists.view, &list, step).await;
                    run("list up  ", &ui.lists.view, &list, -step).await;
                }
            }
            // What every batch of news from the core costs, whatever is on the screen.
            let refresh = (0..20).map(|_| {
                let start = Instant::now();
                ui.refresh();
                start.elapsed().as_secs_f64() * 1000.0
            });
            println!("refresh: {}", line("work", refresh.collect()));
            app.quit();
        });
    }
}
