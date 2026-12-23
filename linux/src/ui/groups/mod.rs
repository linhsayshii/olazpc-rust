//! Groups and communities, polls, notes, reminders, the board.
//! Wording and behaviour of the Mac's `CreateGroupSheet`, `GroupAdminSheets`, `CommunitySheets`, `PollViews`, `ReminderViews`.

use std::rc::Rc;

use super::Ui;
use super::rows::{self, Paint};
use crate::model::MessageRow;

#[derive(Default)]
pub(super) struct Groups {}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_groups(self: &Rc<Self>) {}

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_groups(self: &Rc<Self>) {}
}

/// The inside of the bubble of a poll. `r.poll` is `None` until the core has read it (`Command::WatchPoll`).
pub(super) fn poll_card(r: &MessageRow, _paint: &Paint) -> gtk::Widget {
    rows::plain(&r.message)
}
