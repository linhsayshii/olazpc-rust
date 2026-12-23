//! A picture that can be enlarged and moved: wheel, pinch, double click, drag.

use std::cell::{Cell, RefCell};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, glib, graphene};

/// How much larger than "fits the window" a picture can get.
const MOST: f64 = 12.0;

/// Scale over the fitted size, and how far the picture's middle is from the window's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    scale: f64,
    x: f64,
    y: f64,
}

impl Default for View {
    fn default() -> Self {
        Self { scale: 1.0, x: 0.0, y: 0.0 }
    }
}

impl View {
    /// `at` (from the middle of the window) stays where it is.
    fn zoomed(self, factor: f64, at: (f64, f64)) -> Self {
        let scale = (self.scale * factor).clamp(1.0, MOST);
        let real = scale / self.scale;
        Self { scale, x: at.0 - (at.0 - self.x) * real, y: at.1 - (at.1 - self.y) * real }
    }

    /// No empty edge beside a picture that is larger than the window.
    fn kept(self, picture: (f64, f64), window: (f64, f64)) -> Self {
        let free = |size: f64, room: f64| ((size * self.scale - room) / 2.0).max(0.0);
        let (x, y) = (free(picture.0, window.0), free(picture.1, window.1));
        Self { scale: self.scale, x: self.x.clamp(-x, x), y: self.y.clamp(-y, y) }
    }
}

/// The size of a picture that fits into the window, never enlarged.
fn fitted(picture: (f64, f64), window: (f64, f64)) -> (f64, f64) {
    let scale = (window.0 / picture.0.max(1.0)).min(window.1 / picture.1.max(1.0)).min(1.0);
    (picture.0 * scale, picture.1 * scale)
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Zoom {
        pub picture: RefCell<Option<gdk::Texture>>,
        pub view: Cell<View>,
        pub pointer: Cell<(f64, f64)>,
        /// Where a drag began.
        pub from: Cell<View>,
        /// The scale of the pinch so far.
        pub pinched: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Zoom {
        const NAME: &'static str = "OlazZoom";
        type Type = super::Zoom;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Zoom {}

    impl WidgetImpl for Zoom {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let picture = self.picture.borrow();
            let Some(picture) = &*picture else { return };
            let (widget, view) = (self.obj(), self.view.get());
            let window = widget.room();
            let (w, h) = fitted(widget.natural(), window);
            let (w, h) = (w * view.scale, h * view.scale);
            let (x, y) = ((window.0 - w) / 2.0 + view.x, (window.1 - h) / 2.0 + view.y);
            #[expect(clippy::cast_possible_truncation, reason = "a place on the screen")]
            let place = graphene::Rect::new(x as f32, y as f32, w as f32, h as f32);
            snapshot.append_scaled_texture(picture, gtk::gsk::ScalingFilter::Trilinear, &place);
        }

        fn size_allocate(&self, _: i32, _: i32, _: i32) {
            self.obj().set_view(self.view.get());
        }
    }
}

glib::wrapper! {
    pub struct Zoom(ObjectSubclass<imp::Zoom>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Zoom {
    pub(super) fn new() -> Self {
        let out: Self = glib::Object::builder()
            .property("overflow", gtk::Overflow::Hidden)
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak]
            out,
            move |_, x, y| {
                out.imp().pointer.set((x, y));
            }
        ));
        out.add_controller(motion);
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.connect_scroll(glib::clone!(
            #[weak]
            out,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _, dy| {
                out.zoom_at(1.15_f64.powf(-dy), out.imp().pointer.get());
                glib::Propagation::Stop
            }
        ));
        out.add_controller(wheel);
        let pinch = gtk::GestureZoom::new();
        pinch.connect_begin(glib::clone!(
            #[weak]
            out,
            move |_, _| out.imp().pinched.set(1.0)
        ));
        pinch.connect_scale_changed(glib::clone!(
            #[weak]
            out,
            move |pinch, scale| {
                let before = out.imp().pinched.replace(scale);
                let middle = pinch.bounding_box_center().unwrap_or(out.imp().pointer.get());
                out.zoom_at(scale / before, middle);
            }
        ));
        out.add_controller(pinch);
        let click = gtk::GestureClick::new();
        click.connect_released(glib::clone!(
            #[weak]
            out,
            move |_, presses, x, y| {
                if presses == 2 {
                    if out.imp().view.get().scale > 1.0 { out.fit() } else { out.zoom_at(2.5, (x, y)) }
                }
            }
        ));
        out.add_controller(click);
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(
            #[weak]
            out,
            move |_, _, _| {
                let view = out.imp().view.get();
                out.imp().from.set(view);
                out.set_cursor_from_name((view.scale > 1.0).then_some("grabbing"));
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak]
            out,
            move |_, dx, dy| {
                let from = out.imp().from.get();
                out.set_view(View { x: from.x + dx, y: from.y + dy, ..out.imp().view.get() });
            }
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak]
            out,
            move |_, _, _| out.set_cursor_from_name(None)
        ));
        out.add_controller(drag);
        out
    }

    fn room(&self) -> (f64, f64) {
        (f64::from(self.width()), f64::from(self.height()))
    }

    fn natural(&self) -> (f64, f64) {
        self.imp().picture.borrow().as_ref().map_or((1.0, 1.0), |t| (f64::from(t.width()), f64::from(t.height())))
    }

    fn set_view(&self, view: View) {
        self.imp().view.set(view.kept(fitted(self.natural(), self.room()), self.room()));
        self.queue_draw();
    }

    fn zoom_at(&self, factor: f64, at: (f64, f64)) {
        let room = self.room();
        self.set_view(self.imp().view.get().zoomed(factor, (at.0 - room.0 / 2.0, at.1 - room.1 / 2.0)));
    }

    pub(super) fn zoom_by(&self, factor: f64) {
        let room = self.room();
        self.zoom_at(factor, (room.0 / 2.0, room.1 / 2.0));
    }

    pub(super) fn fit(&self) {
        self.set_view(View::default());
    }

    /// One pixel of the picture is one of the screen.
    pub(super) fn actual_size(&self) {
        let (natural, fit) = (self.natural(), fitted(self.natural(), self.room()));
        self.fit();
        self.zoom_by(natural.0 / fit.0.max(1.0));
    }

    pub(super) fn picture(&self) -> Option<gdk::Texture> {
        self.imp().picture.borrow().clone()
    }

    pub(super) fn show(&self, picture: Option<&gdk::Texture>) {
        self.imp().picture.replace(picture.cloned());
        self.fit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_point_under_the_pointer_stays() {
        let view = View::default().zoomed(2.0, (100.0, -40.0));
        assert_eq!(view, View { scale: 2.0, x: -100.0, y: 40.0 });
        assert_eq!(view.zoomed(0.5, (100.0, -40.0)), View::default());
        assert_eq!(View::default().zoomed(0.2, (5.0, 5.0)), View::default());
        assert_eq!(view.zoomed(100.0, (0.0, 0.0)).scale, MOST);
    }

    #[test]
    fn a_picture_never_leaves_an_empty_edge() {
        assert_eq!(fitted((2000.0, 1000.0), (800.0, 600.0)), (800.0, 400.0));
        assert_eq!(fitted((100.0, 50.0), (800.0, 600.0)), (100.0, 50.0));
        let far = View { scale: 2.0, x: 900.0, y: 900.0 };
        // 1600 x 800 in 800 x 600.
        assert_eq!(far.kept((800.0, 400.0), (800.0, 600.0)), View { scale: 2.0, x: 400.0, y: 100.0 });
        assert_eq!(View { scale: 1.0, ..far }.kept((800.0, 400.0), (800.0, 600.0)), View::default());
    }
}
