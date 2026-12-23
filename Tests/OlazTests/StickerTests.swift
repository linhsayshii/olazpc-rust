import Testing
import Foundation
@testable import Olaz

@Suite struct StickerModelTests {
    @MainActor @Test func typingDelayNeverGoesBelowTheCoalescingFloor() {
        let state = StickerSuggestState()
        #expect(state.delay == StickerSuggestState.minimumDelay, "setting not loaded yet")
        state.apply(StickerSuggestSetting(enabled: true, debounce: 0))
        #expect(state.delay == StickerSuggestState.minimumDelay, "the server config says 0 today")
        state.apply(StickerSuggestSetting(enabled: true, debounce: 400))
        #expect(state.delay == 400)
        state.reset()
        #expect(state.setting == nil)
    }
}

/// The composer's suggestion strip: stale stickers never show, and a click takes the whole box first.
@Suite struct TypingStickerStateTests {
    private func sticker(_ id: Int) -> StickerEntry { StickerEntry(cateId: 1, stickerId: id, url: URL(string: "https://cdn.example/\(id)")!) }

    @Test func theStripShowsOnlyForTheTextItWasFoundFor() {
        var state = TypingStickerState()
        state.offer([sticker(1)], for: "chào")
        func visible(_ draft: String, mention: Bool = false, enabled: Bool? = true) -> Bool {
            state.isVisible(draft: draft, mentionListOpen: mention, settingEnabled: enabled)
        }
        #expect(visible("chào"))
        #expect(!visible("chào bạn"), "the draft moved on: the old stickers are stale")
        #expect(!visible("chà"))
        #expect(!visible("chào", mention: true))
        #expect(!visible("chào", enabled: false), "setting turned off")
        #expect(visible("chào", enabled: nil), "setting not read yet is not a no")
        state.offer([], for: "chào")
        #expect(!visible("chào"))
        state.offer([sticker(1)], for: "   ")
        #expect(!visible("   "), "blank draft")
    }

    @Test func dismissalHoldsUntilTheComposerResetsIt() {
        var state = TypingStickerState()
        state.offer([sticker(1)], for: "chào")
        state.dismissed = true
        #expect(!state.isVisible(draft: "chào", mentionListOpen: false, settingEnabled: true))
        state.dismissed = false   // the composer does this on every draft change
        #expect(state.isVisible(draft: "chào", mentionListOpen: false, settingEnabled: true))
    }

    @Test func aClickTakesTheWholeDraft() throws {
        var state = TypingStickerState()
        state.offer([sticker(1)], for: "chào")
        let draft = ComposerDraft(text: "chào", mentions: [Mention(uid: "9", pos: 0, len: 2)])
        let taken = state.take(draft)
        #expect(taken.draft == draft && taken.typed == "chào")
        #expect(state.stickers.isEmpty && state.suggestedFor == nil, "the strip is gone with the box")
    }

    @Test func aFailedSendGivesTheTextBackAfterWhatWasTypedMeanwhile() throws {
        var state = TypingStickerState()
        state.offer([sticker(1)], for: "chào @An")
        let taken = state.take(ComposerDraft(text: "chào @An", mentions: [Mention(uid: "9", pos: 5, len: 3)]))
        var store = FailedDraftStore()
        store.stash(taken.draft, for: "c1", silent: true)       // what the composer does when the send fails
        let backOrNil = store.take(for: "c1")
        let back = try #require(backOrNil)
        let merged = ComposerDraft(text: "xyz").appending(back)   // ChatView.restoreFailedDraft
        #expect(merged.text == "xyz\nchào @An")
        #expect(merged.mentions == [Mention(uid: "9", pos: 9, len: 3)], "mention offsets move with the text")
    }
}

/// Outcomes that must never re-arm a second send, and the draft hand-back after a failed strip send.
@Suite struct StickerSendOutcomeTests {
    private func sticker(_ id: Int) -> StickerEntry { StickerEntry(cateId: 1, stickerId: id, url: URL(string: "https://cdn.example/\(id)")!) }

    @Test func aPendingSendHoldsTheStripBackForThatTextOnly() {
        var state = TypingStickerState()
        state.offer([sticker(1)], for: "chào")
        _ = state.take(ComposerDraft(text: "chào"))
        state.hold("chào")
        state.clear()   // the draft is empty now: clearing keeps the hold
        state.offer([sticker(1)], for: "chào")
        #expect(state.stickers.isEmpty && state.suggestedFor == nil, "the cached suggestion for the same text does not come back")
        #expect(state.isHeld("chào"))
        state.offer([sticker(2)], for: "chào bạn")
        #expect(state.stickers.count == 1 && !state.isHeld("chào"), "other text is suggested for again")
    }

    @Test func aSilentStashGivesTheTextBackWithoutTheNotSentNotice() {
        var store = FailedDraftStore()
        store.stash(ComposerDraft(text: "chào"), for: "c1", silent: true)
        let silent = store.takeWithNotice(for: "c1")
        #expect(silent?.draft.text == "chào" && silent?.notice == false)
        // a normal failure keeps its notice, also when merged with a silent one
        store.stash(ComposerDraft(text: "a"), for: "c2", silent: true)
        store.stash(ComposerDraft(text: "b"), for: "c2")
        let merged = store.takeWithNotice(for: "c2")
        #expect(merged?.draft.text == "a\nb" && merged?.notice == true)
        store.stash(ComposerDraft(text: "y"), for: "c4", silent: true)
        _ = store.drain()
        store.stash(ComposerDraft(text: "z"), for: "c4")
        #expect(store.takeWithNotice(for: "c4")?.notice == true, "drain forgets the silent mark")
    }

    @Test func unsentDraftsAreForgottenAtLogout() throws {
        // `logOut()` clears cookies of the real app, so it is not run here: both reset points are checked in the source.
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources/Olaz/ZaloRuntime/ZaloEngine.swift")
        let source = try String(contentsOf: url, encoding: .utf8)
        #expect(source.components(separatedBy: "failedDrafts = FailedDraftStore()").count - 1 >= 2, "logOut() and the .loggedOut handler")
    }
}

