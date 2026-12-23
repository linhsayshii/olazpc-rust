//! A wrapped label that is laid out once to know its size.
//!
//! GTK lays a wrapped label out three or four times whenever its text changes: for the narrowest width, the natural
//! width, the height at that width, and a look at the old layout. That was half the time of a frame in which new
//! messages come in. The narrowest width of a chat text is known without looking (`width-chars`: it can break
//! anywhere), and one layout at the widest width (`max-width-chars`) gives the natural width and its height together.

use std::cell::{Cell, OnceCell};

use gtk::subclass::prelude::*;
use gtk::{glib, pango, prelude::*};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Paragraph {
        /// Natural width, and the height at it.
        pub size: Cell<(i32, i32)>,
        pub label: OnceCell<gtk::Label>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Paragraph {
        const NAME: &'static str = "OlazParagraph";
        type Type = super::Paragraph;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Paragraph {
        fn dispose(&self) {
            if let Some(label) = self.label.get() {
                label.unparent();
            }
        }
    }

    impl WidgetImpl for Paragraph {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, width: i32) -> (i32, i32, i32, i32) {
            let Some(label) = self.label.get() else { return (0, 0, -1, -1) };
            if orientation == gtk::Orientation::Horizontal {
                let layout = label.layout().copy();
                let metrics = layout.context().metrics(None, None);
                let letter = metrics.approximate_char_width().max(metrics.approximate_digit_width());
                layout.set_width(letter * label.max_width_chars());
                // Rounded up, or the last word would not fit any more.
                let (natural, height) = layout.size();
                let pixels = |units: i32| (units + pango::SCALE - 1) / pango::SCALE;
                let (natural, height) = (pixels(natural), pixels(height));
                self.size.set((natural, height));
                let min = pixels(letter * label.width_chars().max(1)).min(natural);
                return (min, natural, -1, -1);
            }
            // GTK asks for the width first, always.
            let (natural, height) = self.size.get();
            if width < 0 || width >= natural {
                return (height, height, -1, -1);
            }
            let (min, natural, _, _) = label.measure(gtk::Orientation::Vertical, width);
            (min, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            if let Some(label) = self.label.get() {
                label.allocate(width, height, -1, None);
            }
        }
    }
}

glib::wrapper! {
    pub struct Paragraph(ObjectSubclass<imp::Paragraph>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Paragraph {
    /// `label` wraps anywhere and has its two limits set.
    pub fn new(label: &gtk::Label) -> Self {
        let out: Self = glib::Object::new();
        label.set_parent(&out);
        let _ = out.imp().label.set(label.clone());
        out
    }

    /// The label for a new text; the room it takes is worked out again.
    pub fn write(&self, to: impl FnOnce(&gtk::Label)) {
        if let Some(label) = self.imp().label.get() {
            to(label);
        }
        // The label asks for that only once until GTK measures it, which this widget does not.
        self.queue_resize();
    }
}
