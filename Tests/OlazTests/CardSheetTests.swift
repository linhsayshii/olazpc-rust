import Testing
import Foundation
@testable import Olaz

/// The card sheets: group invite links and the alias dialog.
@Suite struct CardSheetTests {
    @Test func groupInviteLinksFollowTheOfficialRegex() {
        for good in ["https://zalo.me/g/abc123", "http://zaloapp.com/g/x", "https://ZALO.me/g/x?y=1"] {
            #expect(GroupInviteLink.isInvite(URL(string: good)), "\(good)")
        }
        for bad in ["https://zalo.me/g", "https://zalo.me/gx/abc", "https://evil.example/g/abc", "https://zalo.me.evil.example/g/abc",
                    "https://user@evil.example/zalo.me/g/abc", "zalo://zalo.me/g/abc", "file:///g/abc", "https://zalo.me/+84123"] {
            #expect(!GroupInviteLink.isInvite(URL(string: bad)), "\(bad)")
        }
        #expect(!GroupInviteLink.isInvite(nil))
    }

    /// A clicked invite opens the group sheet of its conversation; any other link is left to the browser.
    @MainActor @Test func clickedInviteOpensTheGroupSheet() throws {
        let center = CardActionCenter()
        #expect(!center.openInvite(URL(string: "https://example.com/g/abc"), in: "u1"))
        #expect(center.groupInvite == nil)
        let invite = try #require(URL(string: "https://zalo.me/g/abc123"))
        #expect(center.openInvite(invite, in: "u1"))
        #expect(center.groupInvite?.url == invite)
        #expect(center.groupInvite?.conversationId == "u1")
    }

    @Test func aliasDropsControlCharacters() {
        #expect(AliasDraft.sanitized("a\u{0}b\u{7}c\u{8}d") == "abc\u{8}d")
    }

    @Test func aliasMenuVisibilityMatchesOfficialClientRules() {
        #expect(AliasDraft.menuTitle == "Đặt tên gợi nhớ")

        let myUid = "2000100"
        let selfConv = "9200100"

        // 1-1 friend: shown (raw or u-prefixed uid).
        #expect(AliasDraft.canEditAlias(uid: "3000101", isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: true))
        #expect(AliasDraft.canEditAlias(uid: "u3000101", isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: true))

        // Group: never shown.
        #expect(!AliasDraft.canEditAlias(uid: "g500101", isGroup: true, myUid: myUid, selfConversationId: selfConv, isFriend: true))
        #expect(!AliasDraft.canEditAlias(uid: "g500101", isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: true))

        // Self profile: never shown (raw or u-prefixed).
        #expect(!AliasDraft.canEditAlias(uid: myUid, isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: true))
        #expect(!AliasDraft.canEditAlias(uid: "u\(myUid)", isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: true))

        // Cloud của tôi (sendToMeId): never shown.
        #expect(!AliasDraft.canEditAlias(uid: selfConv, isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: true))

        // Official Account: never shown.
        #expect(!AliasDraft.canEditAlias(uid: "3000102", isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: true, isOfficialAccount: true))

        // Stranger without a contact/friend record: hidden (matches official enable_stranger_alias default off + server error 239).
        #expect(!AliasDraft.canEditAlias(uid: "3000103", isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: false))

        // Empty uid: hidden.
        #expect(!AliasDraft.canEditAlias(uid: "   ", isGroup: false, myUid: myUid, selfConversationId: selfConv, isFriend: true))
    }

    @Test func aliasDraftForContactBuildsExpectedDefaultsAndExistingAlias() {
        let fresh = AliasDraft.forContact(uid: "u3000201", displayName: "Minh An", zaloName: "An Zalo")
        #expect(fresh == AliasDraft(
            uid: "3000201",
            name: "An Zalo",
            suggest: "",
            placeholder: "An Zalo",
            max: AliasDraft.fallbackMax,
            hasAlias: false
        ))

        let existing = AliasDraft.forContact(
            uid: "3000201",
            displayName: "Sếp An",
            zaloName: "An Zalo",
            currentAlias: "Sếp\u{0001} An",
            max: 40
        )
        #expect(existing == AliasDraft(
            uid: "3000201",
            name: "An Zalo",
            suggest: "Sếp An",
            placeholder: "An Zalo",
            max: 40,
            hasAlias: true
        ))

        // Invalid / oversized limits fall back or cap cleanly.
        #expect(AliasDraft.forContact(uid: "3000201", displayName: "An", max: 0).max == AliasDraft.fallbackMax)
        #expect(AliasDraft.forContact(uid: "3000201", displayName: "An", max: 999).max == 200)
    }
}
