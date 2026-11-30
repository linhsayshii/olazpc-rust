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
}
