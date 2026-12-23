//! Search over all chats, labels, hidden chats, the menu of a chat, zCloud.
//! Wording and behaviour of the Mac's `ConversationList*`, `QuickSwitcher`, `HiddenChatViews`, `Cloud*`.

use std::rc::Rc;

use super::Ui;

#[derive(Default)]
pub(super) struct Lists {}

impl Ui {
    /// Once, while the window is built: pages, actions, handlers.
    pub(super) fn connect_lists(self: &Rc<Self>) {}

    /// After every batch of changes from the core. Compare before drawing: this runs often.
    pub(super) fn refresh_lists(self: &Rc<Self>) {}

    /// "Cloud của tôi" is the chat with myself.
    pub(super) fn open_my_cloud(self: &Rc<Self>) {
        let me = self.model.borrow().cloud.self_id.clone();
        if let Some(me) = me {
            self.select(&me);
        }
    }
}
