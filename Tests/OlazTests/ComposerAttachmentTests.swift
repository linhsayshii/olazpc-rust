import Foundation
import Testing

@testable import Olaz

/// Official `_processMessageAttachement` (compact-app-pc @5061455): which typed text becomes a photo's description.
@Suite struct ComposerAttachmentTests {
    private func item(_ name: String, media: Bool = true, caption: String = "") -> ComposerAttachment {
        var item = ComposerAttachment(file: .init(url: URL(fileURLWithPath: "/tmp/\(name)"), ownedDirectory: nil), isMedia: media)
        item.caption = caption
        return item
    }

    @Test func lonePhotoTakesTheText() {
        #expect(ComposerAttachment.textBecomesCaption([item("a.png")], text: "Ảnh hôm qua", plainText: true))
    }

    @Test func otherwiseTheTextIsItsOwnMessage() {
        #expect(!ComposerAttachment.textBecomesCaption([item("a.png"), item("b.png")], text: "hi", plainText: true))
        #expect(!ComposerAttachment.textBecomesCaption([item("a.png", caption: "riêng")], text: "hi", plainText: true))
        #expect(!ComposerAttachment.textBecomesCaption([item("clip.mov")], text: "hi", plainText: true))
        #expect(!ComposerAttachment.textBecomesCaption([item("a.png", media: false)], text: "hi", plainText: true))
        #expect(!ComposerAttachment.textBecomesCaption([item("a.png")], text: "hi", plainText: false))
        #expect(!ComposerAttachment.textBecomesCaption([item("a.png")], text: "  ", plainText: true))
    }

    @MainActor @Test func previewStepsThroughTheWaitingPhotosOnly() throws {
        let tray = [item("a.png"), item("clip.mov"), item("b.jpg"), item("c.png", media: false)]
        let photos = tray.compactMap { $0.viewerItem(conversationId: "c1") }
        #expect(photos.map(\.windowTitle) == ["a.png", "b.jpg"])
        #expect(photos.allSatisfy { $0.isStaged && $0.isPhoto && $0.conversationId == "c1" })

        // The clicked photo is rebuilt on each click, so it is found by its attachment, not by the item's own id.
        let clicked = try #require(tray[2].viewerItem(conversationId: "c1"))
        let (state, engine) = (MediaViewerState(), ZaloEngine.isolated())
        state.present(clicked)
        state.browse(staged: photos, from: clicked)
        #expect(state.gallery?.position == 2 && state.gallery?.count == 2)
        #expect(!state.step(older: false, source: engine))
        #expect(state.step(older: true, source: engine) && state.item?.windowTitle == "a.png")
        #expect(!state.step(older: true, source: engine))
    }
}
