//! A list row that stays when its line of the list goes from one item to the next.
//!
//! GTK keeps about 200 rows alive around the ones on the screen and gives a row that leaves on one side to an item that
//! comes in on the other. Building the widgets of a row takes several milliseconds (styles, actions, text layout), more
//! than a frame has when a few rows come in at once; writing a new text into the old widgets takes a fraction of one.

use std::any::Any;
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use gtk::subclass::prelude::*;
use gtk::{glib, prelude::*};

/// The style name of the boxes in a row, in place of "box". Libadwaita has a rule on a `box` next to another one, so the
/// style of each `box` may depend on its neighbours: GTK then shares none of what it worked out between rows, and starts
/// again for every row that is alive whenever one row moves.
const PART: &str = "part";

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Kept {
        pub parts: OnceCell<Rc<dyn Any>>,
        pub id: RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Kept {
        const NAME: &'static str = "OlazKept";
        type Type = super::Kept;
        type ParentType = gtk::Box;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name(PART);
        }
    }

    impl ObjectImpl for Kept {}
    impl WidgetImpl for Kept {}
    impl BoxImpl for Kept {}
}

glib::wrapper! {
    pub struct Kept(ObjectSubclass<imp::Kept>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Kept {
    /// The row `old` when it has parts of type `T`, else a new one with the parts `build` puts into it.
    pub fn or_new<T: 'static>(old: Option<gtk::Widget>, build: impl FnOnce(&Self) -> T) -> (Self, Rc<T>) {
        let old = old.and_downcast::<Self>();
        if let Some((row, parts)) = old.and_then(|row| row.parts().map(|parts| (row, parts))) {
            return (row, parts);
        }
        let row: Self = glib::Object::new();
        let parts = Rc::new(build(&row));
        let _ = row.imp().parts.set(Rc::<T>::clone(&parts));
        (row, parts)
    }

    /// The message or chat this row shows. Not the widget's name: GTK shares computed styles between rows only when they
    /// have the same name, so a name for each row makes it work out every style again.
    pub fn id(&self) -> String {
        self.imp().id.borrow().clone()
    }

    pub fn set_id(&self, id: &str) {
        id.clone_into(&mut self.imp().id.borrow_mut());
    }

    fn parts<T: 'static>(&self) -> Option<Rc<T>> {
        Rc::clone(self.imp().parts.get()?).downcast().ok()
    }
}

/// A box inside a row of a list.
pub fn builder() -> gtk::builders::BoxBuilder {
    gtk::Box::builder().css_name(PART)
}

pub fn row(spacing: i32) -> gtk::Box {
    builder().spacing(spacing).build()
}

pub fn column(spacing: i32) -> gtk::Box {
    builder().orientation(gtk::Orientation::Vertical).spacing(spacing).build()
}

/// Sets or takes away a style class.
pub fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on { widget.add_css_class(class) } else { widget.remove_css_class(class) }
}
