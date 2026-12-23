import Foundation
import Testing
@testable import Olaz

@Suite("Pinned messages")
struct PinTests {
    @Test func limitDecision() {
        #expect(PinLimitDecision.decide(count: 0, limit: 3) == .allowed)
        #expect(PinLimitDecision.decide(count: 2, limit: 3) == .allowed)
        #expect(PinLimitDecision.decide(count: 3, limit: 3) == .replaceOldest)
        #expect(PinLimitDecision.decide(count: 5, limit: 3) == .chooseMany(need: 3))
        #expect(PinLimitDecision.decide(count: 9, limit: 0) == .allowed)
    }

    @Test func pinMatchesLoadedMessageByEitherId() {
        let item = PinnedItem(ref: "1", kind: .message, title: "", sender: "", thumbnail: nil, msgId: "7401234567890123456", cliMsgId: "1700000000123")
        let poll = PinnedItem(ref: "2", kind: .poll, title: "", sender: "", thumbnail: nil, msgId: "7401234567890123456", cliMsgId: "")
        let byServer = ChatMessage.stub(id: "7401234567890123456")
        let byClient = ChatMessage.stub(id: "1700000000123")
        #expect(item.message(in: [byServer])?.id == byServer.id)
        #expect(item.message(in: [byClient])?.id == byClient.id)
        #expect(item.message(in: [ChatMessage.stub(id: "999")]) == nil)
        #expect(poll.message(in: [byServer]) == nil)
    }

    @Test func pinnedListLimitFromJSON() {
        #expect(PinnedList(json: ["ready": true, "limit": 5]).limit == 5)
        #expect(PinnedList(json: ["ready": true]).limit == ZaloWireParser.defaultPinLimit)
    }
}

private extension ChatMessage {
    static func stub(id: String) -> ChatMessage {
        ChatMessage(id: id, conversationId: "g555", senderId: "1001", senderName: "Minh", senderAvatar: nil, isMine: false, kind: .text, text: "x",
                    date: Date(timeIntervalSince1970: 1_700_000_000), status: .sent, quote: nil, reactions: [], isE2EE: false)
    }
}
