//! Everything of the message field beyond plain text.
//! Wording and behaviour of the Mac's `ChatComposer`, `Composer*`, `GifPicker`, `LinkPreview`.

use std::rc::Rc;

use super::Ui;

#[derive(Default)]
pub(super) struct Compose {}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_compose(self: &Rc<Self>) {}

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_compose(self: &Rc<Self>) {}
}
