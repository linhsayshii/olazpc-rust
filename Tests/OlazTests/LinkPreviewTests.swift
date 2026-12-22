import Foundation
import OlazCore
import Testing
@testable import Olaz

@MainActor
@Suite struct LinkPreviewTests {
    private func card(_ link: String) -> LinkCardRecord {
        LinkCardRecord(href: link, src: "a.vn", title: "Trang A", desc: "", thumb: "", media: "")
    }

    private func settle(_ done: () -> Bool) async {
        for _ in 0..<200 where !done() { try? await Task.sleep(for: .milliseconds(5)) }
    }

    @Test func pastedLinkGetsACardAndClosingItSticks() async {
        let preview = LinkPreview()
        preview.check("https://a.vn/x", previous: "", quoting: false) { self.card($0) }
        #expect(preview.link == "https://a.vn/x")
        #expect(preview.card == nil)   // "Đang lấy thông tin..."
        await settle { preview.card != nil }
        #expect(preview.card?.title == "Trang A")

        preview.close()
        preview.check("https://a.vn/x ", previous: "https://a.vn/x", quoting: false) { self.card($0) }
        #expect(preview.link == nil)
        // An emptied box starts over.
        preview.check("", previous: "https://a.vn/x ", quoting: false) { self.card($0) }
        preview.check("https://a.vn/x", previous: "", quoting: false) { self.card($0) }
        #expect(preview.link == "https://a.vn/x")
    }

    @Test func pageWithoutPreviewShowsNoCard() async {
        let preview = LinkPreview()
        preview.check("https://a.vn", previous: "", quoting: false) { _ in nil }
        await settle { preview.link == nil }
        #expect(preview.link == nil)
    }

    @Test func sentMessageTakesTheCardEvenWhileItLoads() async {
        let preview = LinkPreview()
        preview.check("https://a.vn", previous: "", quoting: false) {
            try? await Task.sleep(for: .milliseconds(50))
            return self.card($0)
        }
        let taken = preview.take()
        #expect(preview.link == nil)
        #expect(await taken()?.href == "https://a.vn")
        #expect(preview.card == nil)
        #expect(await preview.take()() == nil)
    }

    @Test func slowCardDoesNotHoldTheMessageBack() async {
        let preview = LinkPreview()
        preview.check("https://a.vn", previous: "", quoting: false) {
            try? await Task.sleep(for: .seconds(30))
            return self.card($0)
        }
        let started = ContinuousClock.now
        #expect(await preview.take()() == nil)
        #expect(ContinuousClock.now - started < .seconds(15))
    }

    @Test func encryptedLinkEntryNamesTheCiphersInOrder() throws {
        let fields = try #require(ZaloEngine.e2eeLinkFields(ciphers: ["m", "h", "s", "t", "d", "i", "p"], mediaType: 2))
        let expected: [String: Any] = ["msg": "m", "href": "h", "src": "s", "title": "t", "desc": "d", "thumb": "i",
                                       "prmE2EE": "p", "type": 2, "mentionInfo": ""]
        #expect(fields as NSDictionary == expected as NSDictionary)
        #expect(ZaloEngine.e2eeLinkFields(ciphers: ["m"], mediaType: 0) == nil)
    }

    @Test func encryptedGifEntryNamesTheCiphersInOrder() throws {
        let fields = try #require(ZaloEngine.e2eeGifFields(ciphers: ["h", "p", "i"], width: 480, height: 270))
        let expected: [String: Any] = ["href": "h", "prmE2EE": "p", "thumb": "i", "width": 480, "height": 270,
                                       "msg": "", "type": 0, "src": -1, "action": "recommend.gif"]
        #expect(fields as NSDictionary == expected as NSDictionary)
        #expect(ZaloEngine.e2eeGifFields(ciphers: ["h"], width: 1, height: 1) == nil)
    }

    @Test func unfriendAsksWithTheOfficialText() {
        #expect(UnfriendRequest(uid: "1", name: "Lan").question == "Xóa Lan khỏi danh sách bạn bè?")
    }
}
