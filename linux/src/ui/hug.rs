//! One child at its natural width (or less when there is no room), placed at the start, the middle or the end.
//!
//! `halign` does the same, but GTK then looks for the narrowest width that still fits the height, and lays a wrapped
//! text out about twenty times for every row; a long chat took seconds to open. A box passes a height on in the same way,
//! so every column with wrapped text sits in a `Hug`, which never does.

use std::cell::Cell;

use gtk::subclass::prelude::*;
use gtk::{glib, gsk, prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Hug {
        /// 0 start, 0.5 middle, 1 end.
        pub at: Cell<f32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Hug {
        const NAME: &'static str = "OlazHug";
        type Type = super::Hug;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Hug {
        fn dispose(&self) {
            if let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Hug {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, width: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.obj().first_child() else { return (0, 0, -1, -1) };
            let (min, natural, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
            if orientation == gtk::Orientation::Horizontal {
                return (min, natural, -1, -1);
            }
            let width = if width < 0 { natural } else { width.clamp(min, natural) };
            let (min, natural, _, _) = child.measure(gtk::Orientation::Vertical, width);
            (min, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let Some(child) = self.obj().first_child() else { return };
            let (min, natural, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
            let used = width.clamp(min, natural);
            #[expect(clippy::cast_precision_loss, reason = "a width on the screen")]
            let x = ((width - used).max(0) as f32 * self.at.get()).round();
            let place = gsk::Transform::new().translate(&gtk::graphene::Point::new(x, 0.0));
            child.allocate(used, height, -1, Some(place));
        }
    }
}

glib::wrapper! {
    pub struct Hug(ObjectSubclass<imp::Hug>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Hug {
    pub fn new(child: &impl IsA<gtk::Widget>, at: f32) -> Self {
        let hug: Self = glib::Object::new();
        hug.imp().at.set(at);
        child.set_parent(&hug);
        hug
    }

    pub fn set_at(&self, at: f32) {
        if self.imp().at.replace(at) != at {
            self.queue_allocate();
        }
    }
}
