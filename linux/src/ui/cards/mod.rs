//! What a message looks like beyond plain text, and what can be done with it.
//! Wording and behaviour of the Mac's `MessageCards`, `MessageActionViews`, `MediaViewer`.

use std::rc::Rc;

use super::Ui;
use super::rows::{self, Paint};
use crate::model::MessageRow;

#[derive(Default)]
pub(super) struct Cards {}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_cards(self: &Rc<Self>) {}

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_cards(self: &Rc<Self>) {}
}

/// The inside of the bubble of every kind of message `rows::body` does not draw itself.
pub(super) fn card(r: &MessageRow, _paint: &Paint) -> gtk::Widget {
    rows::plain(&r.message)
}
