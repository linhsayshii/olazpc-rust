import Testing
import Foundation
@testable import Olaz

/// The buttons of the message cards and what they open.
@Suite struct CardActionTests {
    private func json(_ text: String) throws -> Any {
        try JSONSerialization.jsonObject(with: Data(text.utf8), options: [.fragmentsAllowed])
    }

    @Test func buttonsDropEntriesWithoutRefOrLabel() throws {
        let list = CardButton.list(json: try json(#"[{"ref":"ecard:0","label":" Gửi ","enabled":true,"help":""},{"ref":"","label":"x"},{"ref":"ecard:1","label":"  "},{"ref":"info:2","label":"Xem","enabled":false,"help":"Chưa hỗ trợ"}]"#))
        #expect(list == [
            CardButton(ref: "ecard:0", label: "Gửi", enabled: true),
            CardButton(ref: "info:2", label: "Xem", enabled: false, help: "Chưa hỗ trợ"),
        ])
        // Missing `enabled` means disabled; garbage degrades to nothing.
        #expect(CardButton.list(json: try json(#"[{"ref":"a","label":"B"}]"#)).first?.enabled == false)
        #expect(CardButton.list(json: try json(#""x""#)).isEmpty)
        #expect(CardButton.list(json: nil).isEmpty)
    }

    /// "Xem" of a synced reminder info line opens the reminder detail sheet for that reminder id, in Swift
    /// (the core has no handler for it), like the reminder cards' "Xem".
    @MainActor @Test func reminderOpenRefShowsReminderDetail() {
        let center = CardActionCenter()
        let actions = CardActions(conversationId: "g1", messageId: "m1", center: center, engine: nil)
        actions.run(CardButton.reminderOpenRef("7401"))
        #expect(center.reminder == ReminderRequest(conversationId: "g1", messageId: "7401"))

        // An empty id opens nothing.
        let idle = CardActionCenter()
        CardActions(conversationId: "g1", messageId: "m1", center: idle, engine: nil).run(CardButton.reminderOpenRef(""))
        #expect(idle.reminder == nil)
    }

    @Test func oaPartCarriesWhyItIsInert() throws {
        let object = try #require(try json(#"{"type":"oaMessage","parts":[{"header":false,"title":"Ưu đãi","url":"","help":"Chưa hỗ trợ trên ứng dụng này"}]}"#) as? [String: Any])
        guard case .oaMessage(let parts) = ChatMessage.Kind(json: object) else { Issue.record("no oa"); return }
        #expect(parts.first?.help == "Chưa hỗ trợ trên ứng dụng này")
        #expect(parts.first?.url == nil)
    }

    @Test func reminderSnapshot() {
        var card = ReminderSnapshot(variant: .invite, isGroup: true, canRsvp: true)
        #expect(card.isDrawn && card.showsRsvpButtons && !card.showsRsvpStatus)
        card.mine = .accept
        #expect(card.showsRsvpStatus && !card.showsRsvpButtons)
        // Not answerable: deleted, only-me, 1-1, or the controller says no.
        #expect(!ReminderSnapshot(variant: .invite, isGroup: true, canRsvp: true, deleted: true).showsRsvpButtons)
        #expect(!ReminderSnapshot(variant: .invite, onlyMe: true, isGroup: true, canRsvp: true).showsRsvpButtons)
        #expect(!ReminderSnapshot(variant: .invite, isGroup: false, canRsvp: true).showsRsvpButtons)
        #expect(!ReminderSnapshot(variant: .invite, isGroup: true, canRsvp: false).showsRsvpButtons)
        // Official hidden / pending draw nothing: not "drawn", so the static card stays.
        #expect(!ReminderSnapshot(variant: .hidden).isDrawn && !ReminderSnapshot(variant: .pending).isDrawn)
    }

    @Test func friendRequestMessageIsCutByUTF16() {
        // The official limit counts JS string units; an emoji is two.
        #expect("abcdef".prefixUTF16(3) == "abc")
        #expect("a😀b".prefixUTF16(2) == "a")
        #expect("a😀b".prefixUTF16(3) == "a😀")
        #expect("ngắn".prefixUTF16(150) == "ngắn")
        #expect("".prefixUTF16(0) == "")
    }
}
