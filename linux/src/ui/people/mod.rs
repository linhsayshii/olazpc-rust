//! Friends, friend requests, suggestions, strangers, a person's card, my own profile.
//! Wording and behaviour of the Mac's `Contacts*`, `StrangerFolderViews`, `MyProfileSheets`.

use std::rc::Rc;

use super::Ui;

#[derive(Default)]
pub(super) struct People {}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_people(self: &Rc<Self>) {}

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_people(self: &Rc<Self>) {}
}
