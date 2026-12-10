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
}
