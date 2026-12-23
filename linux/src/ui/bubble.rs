//! A chat bubble: rounded corners (tighter inside a run) and, on the last bubble of a run, the tail.
//! The curves are `BubbleShape` of the Mac (`Shell/ChatStyle.swift`).

use std::cell::{Cell, RefCell};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, glib, graphene, gsk};

use super::kept::set_class;

/// Room kept on the sender's side for the tail, which overhangs the bubble.
pub const OVERHANG: f32 = 5.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shape {
    pub mine: bool,
    pub first: bool,
    pub last: bool,
    pub tail: bool,
    pub radius: f32,
    /// Corner radius between two bubbles of one run.
    pub joined: f32,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Bubble {
        pub shape: Cell<Shape>,
        pub fill: RefCell<Option<gdk::RGBA>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Bubble {
        const NAME: &'static str = "OlazBubble";
        type Type = super::Bubble;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for Bubble {}
    impl BinImpl for Bubble {}

    impl WidgetImpl for Bubble {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let s = self.shape.get();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            let (left, right) = if s.mine { (0.0, width - OVERHANG) } else { (OVERHANG, width) };
            let corner = |r: f32| graphene::Size::new(r, r);
            let (big, near_top) = (s.radius, if s.first { s.radius } else { s.joined });
            let near_bottom = match (s.last, s.tail) {
                (true, true) => 4.0,
                (true, false) => s.radius,
                (false, _) => s.joined,
            };
            let rect = graphene::Rect::new(left, 0.0, right - left, height);
            let rounded = if s.mine {
                gsk::RoundedRect::new(rect, corner(big), corner(near_top), corner(near_bottom), corner(big))
            } else {
                gsk::RoundedRect::new(rect, corner(near_top), corner(big), corner(big), corner(near_bottom))
            };
            match *self.fill.borrow() {
                Some(fill) => {
                    // Not a path: GTK draws those on the processor and sends the picture to the graphics card.
                    snapshot.push_rounded_clip(&rounded);
                    snapshot.append_color(&fill, &rect);
                    snapshot.pop();
                    if s.last && s.tail && height > 21.0 {
                        let (w, h) = (11.0, 17.0);
                        // Drawn for the left side, mirrored for my bubbles.
                        let at = |x: f32, y: f32| {
                            (if s.mine { right + OVERHANG - x } else { left - OVERHANG + x }, height - h + y)
                        };
                        let tail = gsk::PathBuilder::new();
                        let (start, c1, c2, tip, back) = (at(w, 0.0), at(w, 8.0), at(7.0, 14.0), at(0.0, h), at(w, h));
                        tail.move_to(start.0, start.1);
                        tail.cubic_to(c1.0, c1.1, c2.0, c2.1, tip.0, tip.1);
                        tail.line_to(back.0, back.1);
                        tail.close();
                        snapshot.append_fill(&tail.to_path(), gsk::FillRule::Winding, &fill);
                    }
                }
                // Recalled messages: an outline.
                None => {
                    let body = gsk::PathBuilder::new();
                    body.add_rounded_rect(&rounded);
                    let mut line = widget.color();
                    line.set_alpha(0.25);
                    snapshot.append_stroke(&body.to_path(), &gsk::Stroke::new(1.0), &line);
                }
            }
            self.parent_snapshot(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct Bubble(ObjectSubclass<imp::Bubble>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Bubble {
    /// `content` carries the padding (style class `bubble`): the shape is drawn around it.
    /// `fill: None` draws an outline instead (recalled messages).
    pub fn new(shape: Shape, fill: Option<gdk::RGBA>, content: &gtk::Box) -> Self {
        let bubble: Self = glib::Object::new();
        content.add_css_class("bubble");
        content.add_css_class(if shape.mine { "mine" } else { "theirs" });
        bubble.set_child(Some(content));
        bubble.imp().shape.set(shape);
        bubble.imp().fill.replace(fill);
        bubble
    }

    /// The same bubble around something else.
    pub fn reshape(&self, shape: Shape, fill: Option<gdk::RGBA>) {
        let old = self.imp().shape.replace(shape);
        let same_fill = self.imp().fill.replace(fill) == fill;
        if old == shape && same_fill {
            return;
        }
        if let Some(content) = self.child().filter(|_| old.mine != shape.mine) {
            set_class(&content, "mine", shape.mine);
            set_class(&content, "theirs", !shape.mine);
        }
        self.queue_draw();
    }
}
