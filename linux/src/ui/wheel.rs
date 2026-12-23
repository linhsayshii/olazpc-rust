//! Turns the steps of a mouse wheel into one movement.
//!
//! GTK jumps the whole step of a wheel at once: about 90 px, the height of a message, so a chat seems to come in pieces.
//! A virtual machine hands even the Mac's trackpad on as a wheel. Here every step is added to a distance that is
//! covered over the next frames. A trackpad or touch screen that tells its pixels goes on by GTK, which moves smoothly.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

/// How fast the distance is covered: nine tenths in about 0.2 s.
const PACE: f64 = 18.0;

/// What is left to go, and how fast it goes, in pixels and seconds.
#[derive(Clone, Copy, Default)]
struct Way {
    left: f64,
    speed: f64,
}

impl Way {
    /// Goes on for `seconds` and tells by how much: whole pixels, a list rounds anything else away.
    /// A spring without a bounce: it keeps its speed when more is added, so steps in a row are one even movement.
    fn step(&mut self, seconds: f64) -> f64 {
        let pull = PACE * self.left - self.speed;
        let fade = (-PACE * seconds).exp();
        let part = (self.left - (self.left + pull * seconds) * fade).round();
        self.speed = (self.speed + PACE * pull * seconds) * fade;
        let part = if part == 0.0 && self.left.abs() >= 0.5 { self.left.signum() } else { part };
        self.left -= part;
        part
    }
}

fn can_go(scroll: &gtk::ScrolledWindow, down: bool) -> bool {
    let bar = scroll.vadjustment();
    if down { bar.value() < bar.upper() - bar.page_size() } else { bar.value() > bar.lower() }
}

/// What the wheel moves: the innermost list under the pointer that can still go that way, or else the innermost.
/// One at its end is not left to GTK: it would pull it back to the end for a second, against the next step away from it.
fn under(wheel: &gtk::EventControllerScroll, down: bool) -> Option<gtk::ScrolledWindow> {
    let native = wheel.widget()?.native()?;
    let surface = native.surface()?;
    // The event does not tell the place, and its own device may be one that X11 cannot ask for it.
    let pointer = surface.display().default_seat()?.pointer()?;
    let (x, y, _) = surface.device_position(&pointer)?;
    let (left, top) = native.surface_transform();
    let mut at = native.pick(x - left, y - top, gtk::PickFlags::DEFAULT);
    let mut ended = None;
    while let Some(widget) = at {
        at = widget.parent();
        let Ok(scroll) = widget.downcast::<gtk::ScrolledWindow>() else { continue };
        if scroll.policy().1 != gtk::PolicyType::Never {
            if can_go(&scroll, down) {
                return Some(scroll);
            }
            ended.get_or_insert(scroll);
        }
    }
    ended
}

/// For everything that scrolls in `window` and its dialogs. A popover gets its own events and still goes in steps.
pub fn smooth(window: &impl IsA<gtk::Widget>) {
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    // Before the scrolled window under the pointer gets it.
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    let moving: Rc<Cell<Option<(gtk::ScrolledWindow, Way)>>> = Rc::default();
    let running = Rc::new(Cell::new(false));
    wheel.connect_scroll(move |wheel, _, dy| {
        let now = moving.take();
        // Ctrl zooms, Shift goes sideways.
        let other = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
        let Some(window) = wheel.widget().filter(adw::is_animations_enabled) else { return glib::Propagation::Proceed };
        if wheel.unit() != gdk::ScrollUnit::Wheel || wheel.current_event_state().intersects(other) || dy == 0.0 {
            return glib::Propagation::Proceed;
        }
        let Some(scroll) = under(wheel, dy > 0.0) else { return glib::Propagation::Proceed };
        let mut way = now.filter(|(s, w)| *s == scroll && w.left * dy > 0.0).map(|n| n.1).unwrap_or_default();
        // The step of GTK itself.
        way.left += dy * scroll.vadjustment().page_size().powf(2.0 / 3.0);
        moving.set(Some((scroll, way)));
        if !running.replace(true) {
            let (moving, running, last) = (Rc::clone(&moving), Rc::clone(&running), Cell::new(None));
            window.add_tick_callback(move |_, clock| {
                let time = clock.frame_time();
                #[expect(clippy::cast_precision_loss, reason = "the time of one frame")]
                let seconds = last.replace(Some(time)).map_or(1.0 / 60.0, |t| (time - t) as f64 / 1e6);
                if let Some((scroll, mut way)) = moving.take() {
                    let bar = scroll.vadjustment();
                    // After a slow frame it goes on from where it was instead of catching up in a jump.
                    bar.set_value(bar.value() + way.step(seconds.min(0.05)));
                    if way.left.abs() >= 0.5 && can_go(&scroll, way.left > 0.0) {
                        moving.set(Some((scroll, way)));
                        return glib::ControlFlow::Continue;
                    }
                }
                running.set(false);
                glib::ControlFlow::Break
            });
        }
        glib::Propagation::Stop
    });
    window.add_controller(wheel);
}

#[cfg(test)]
mod tests {
    use super::Way;

    #[test]
    fn steps_of_the_wheel_are_covered_whole_and_without_a_jump() {
        for (step, seconds) in [(93.0, 1.0 / 60.0), (-93.0, 1.0 / 120.0), (12.4, 0.05)] {
            let (mut way, mut time, mut gone) = (Way::default(), 0.0, 0.0);
            // A second step comes while the first is still on its way.
            for wait in [0.1, 2.0] {
                way.left += step;
                let until = time + wait;
                while time < until && way.left.abs() >= 0.5 {
                    let part = way.step(seconds);
                    assert!(part * step > 0.0 && part.abs() <= f64::abs(step) / 2.0, "{part} of {step}");
                    (gone, time) = (gone + part, time + seconds);
                }
            }
            assert!(f64::abs(gone - 2.0 * step) <= 0.5 && time < 0.7, "{gone} of twice {step} after {time}");
        }
    }
}
