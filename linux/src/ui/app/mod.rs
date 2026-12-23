//! Settings, notifications, app lock, phone sync, shortcuts, first start.
//! Wording and behaviour of the Mac's `Settings*`, `AppLock*`, `DataSettings`, `TransferView`, `Commands`.

use std::rc::Rc;

use super::Ui;

#[derive(Default)]
pub(super) struct App {}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_app(self: &Rc<Self>) {}

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_app(self: &Rc<Self>) {}
}
