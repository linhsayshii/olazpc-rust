import Foundation
import Testing
@testable import Olaz

/// Which screen the detail column shows for a selection (`ConversationDetail.screen`, also logged as `shell detail`).
@MainActor
@Suite struct ConversationDetailScreenTests {
    @Test func screenFollowsTheConversationState() {
        let engine = ZaloEngine.isolated()
        engine.selfConversationId = "3000999"
        engine.conversations = [
            .init(id: "3000999", isGroup: false, name: "My Documents", avatar: nil, pinned: false, members: 0, unread: 0, preview: nil),
        ]
        #expect(ConversationDetail.screen(for: "3000999", engine: engine) == .loading)
        engine.conversationActions.hiddenKnown = true
        #expect(ConversationDetail.screen(for: "3000999", engine: engine) == .chat)
        #expect(ConversationDetail.summary(for: "3000999", engine: engine)?.name == "Cloud của tôi")
        #expect(ConversationDetail.screen(for: "3000555", engine: engine) == .none)
        #expect(ConversationDetail.screen(for: nil, engine: engine) == .none)
    }

    /// "Nhắn tin" on a stranger found by phone opens a chat even with no conversation yet.
    @Test func strangerOpenedForChatGetsAPlaceholder() {
        let engine = ZaloEngine.isolated()
        engine.conversationActions.hiddenKnown = true
        #expect(ConversationDetail.screen(for: "3000777", engine: engine) == .none)
        engine.openContactConversation("3000777", name: "Người tìm thấy")
        #expect(engine.navigationRequest == "3000777")
        #expect(ConversationDetail.screen(for: "3000777", engine: engine) == .chat)
        #expect(ConversationDetail.summary(for: "3000777", engine: engine)?.name == "Người tìm thấy")
    }
}
