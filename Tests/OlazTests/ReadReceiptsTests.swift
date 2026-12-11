import Foundation
import OlazCore
import Testing

@testable import Olaz

/// "Đã nhận" / "Đã xem" under my last message: the mirror of core's marks and what the status line makes of them.
/// Synthetic ids only.
@Suite struct ReadReceiptsTests {
    private static func mine(_ id: String, in conv: String) -> ChatMessage {
        ChatMessage(id: id, conversationId: conv, senderId: "100", senderName: "Tôi", senderAvatar: nil, isMine: true, kind: .text,
                    text: "chào", date: Date(timeIntervalSince1970: 1_700_000_000), status: .sent, quote: nil, reactions: [], isE2EE: false)
    }

    @MainActor
    @Test func groupMarksSplitIntoSeenAndReceivedForMyMessage() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-receipts-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        engine.cachedGroupDetails["500"] = ["memVerList": ["201_1", "202_1", "203_1"], "totalMember": 4]
        engine.applyReadReceiptsMirror([
            ReadReceiptRecord(convId: "g500", uid: "201", seen: 7_000_000_000_000_000_020, deliver: 7_000_000_000_000_000_020),
            ReadReceiptRecord(convId: "g500", uid: "202", seen: 7_000_000_000_000_000_005, deliver: 7_000_000_000_000_000_010),
            ReadReceiptRecord(convId: "g500", uid: "203", seen: 0, deliver: 7_000_000_000_000_000_001),
            ReadReceiptRecord(convId: "300", uid: "300", seen: 0, deliver: 7_000_000_000_000_000_010),
        ])

        let state = engine.readState(of: Self.mine("7000000000000000010", in: "g500"), isGroup: true)
        #expect(state.seenBy == ["201"])
        #expect(state.deliveredTo == ["202"])
        #expect(state.showsMembers)
        #expect(!state.seenByAll)
        #expect(state.status == .seen)

        let direct = engine.readState(of: Self.mine("7000000000000000010", in: "300"), isGroup: false)
        #expect(direct.status == .delivered)
        #expect(!direct.showsMembers)
        // A message still sending (local id) has no marks.
        #expect(engine.readState(of: Self.mine("local-1", in: "300"), isGroup: false).status == nil)
        // A newer message is not covered by older marks.
        #expect(engine.readState(of: Self.mine("7000000000000000030", in: "g500"), isGroup: true).status == nil)
    }
}
