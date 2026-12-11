import SwiftUI
import AppKit
import ImageIO
import UniformTypeIdentifiers

/// A photo, video or file waiting above the composer (official "input preview area"): picked, dropped or pasted
/// items are sent with the next Enter, together with what is typed.
struct ComposerAttachment: Identifiable, Equatable {
    let id = UUID()
    let file: ChatDropLoader.StagedFile
    /// Sent through `sendMedia` (photo / video) rather than `sendFiles`.
    let isMedia: Bool
    /// The photo's own description (official pencil "Chỉnh sửa mô tả ảnh"), sent as its `desc`.
    var caption = ""
    let isPhoto: Bool
    /// Decoded once here: the tray redraws with every keystroke in the composer.
    let thumbnail: NSImage?

    init(file: ChatDropLoader.StagedFile, isMedia: Bool) {
        self.file = file
        self.isMedia = isMedia
        isPhoto = isMedia && UTType(filenameExtension: file.url.pathExtension)?.conforms(to: .image) == true
        thumbnail = isPhoto ? Self.thumbnail(of: file.url) : nil
    }

    var url: URL { file.url }

    static func == (a: Self, b: Self) -> Bool { a.id == b.id && a.caption == b.caption }

    private static func thumbnail(of url: URL) -> NSImage? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let cg = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: 160,
              ] as CFDictionary) else { return nil }
        return NSImage(cgImage: cg, size: .zero)
    }

    /// Official `_processMessageAttachement` (compact-app-pc @5061455): a lone photo with no description of its own
    /// takes the typed text as its description when nothing else rides on the text (no reply, mentions, styles or
    /// urgency: those stay on a text message). Otherwise the text is sent first as its own message.
    static func textBecomesCaption(_ items: [ComposerAttachment], text: String, plainText: Bool) -> Bool {
        guard items.count == 1, let item = items.first else { return false }
        return item.isPhoto && item.caption.isEmpty && plainText
            && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Clipboard content as tray items: image data is written to an Olaz-owned staging folder (swept like drops).
    static func fromPaste(_ content: PastedContent) -> [ComposerAttachment] {
        switch content {
        case .files(let urls):
            return urls.map { ComposerAttachment(file: .init(url: $0, ownedDirectory: nil), isMedia: ChatDropLoader.isMediaURL($0)) }
        case .image(let png):
            let directory = ChatDropLoader.defaultStagingRoot.appendingPathComponent(UUID().uuidString, isDirectory: true)
            let url = directory.appendingPathComponent("Ảnh chụp.png")
            do {
                try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
                try png.write(to: url, options: .atomic)
            } catch {
                return []
            }
            return [ComposerAttachment(file: .init(url: url, ownedDirectory: directory), isMedia: true)]
        }
    }
}

/// The official input preview area: "N ảnh, M file · Xoá tất cả", then one tile per item with its edit-description
/// (photos) and delete buttons.
struct ComposerAttachmentTray: View {
    @Binding var items: [ComposerAttachment]
    @State private var editing: UUID?

    private var photoCount: Int { items.filter(\.isMedia).count }
    private var fileCount: Int { items.count - photoCount }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 4) {
                Text([photoCount > 0 ? "\(photoCount) ảnh" : nil, fileCount > 0 ? "\(fileCount) file" : nil]
                    .compactMap { $0 }.joined(separator: ", "))
                    .font(.system(size: 12, weight: .semibold))
                Spacer()
                Button("Xoá tất cả") { remove(items) }
                    .buttonStyle(.plain).font(.system(size: 12)).foregroundStyle(.tint)
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach($items) { $item in tile($item) }
                }
            }
        }
        .padding(10)
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    private func tile(_ item: Binding<ComposerAttachment>) -> some View {
        let value = item.wrappedValue
        return VStack(spacing: 4) {
            ZStack(alignment: .bottomLeading) {
                if let image = value.thumbnail {
                    Image(nsImage: image).resizable().scaledToFill()
                } else {
                    Image(nsImage: NSWorkspace.shared.icon(forFile: value.url.path)).resizable().scaledToFit().padding(10)
                }
                if !value.caption.isEmpty {
                    Text(value.caption).font(.system(size: 10)).lineLimit(1)
                        .padding(.horizontal, 4).padding(.vertical, 2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(.black.opacity(0.55)).foregroundStyle(.white)
                }
            }
            .frame(width: 72, height: 72)
            .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(alignment: .topTrailing) {
                HStack(spacing: 2) {
                    if value.isPhoto {
                        Button("Chỉnh sửa mô tả ảnh", systemImage: "pencil") { editing = value.id }
                            .popover(isPresented: Binding(get: { editing == value.id }, set: { if !$0 { editing = nil } }),
                                     arrowEdge: .top) {
                                CaptionEditor(caption: item.caption) { editing = nil }
                            }
                    }
                    Button(value.isPhoto ? "Xoá ảnh" : "Xoá file", systemImage: "xmark") { remove([value]) }
                }
                .labelStyle(.iconOnly).buttonStyle(.plain)
                .font(.system(size: 9, weight: .bold)).foregroundStyle(.white)
                .padding(3).background(.black.opacity(0.5), in: Capsule()).padding(3)
            }
            if !value.isPhoto {
                Text(value.url.lastPathComponent).font(.system(size: 10)).lineLimit(1).frame(width: 72)
            }
        }
        .help(value.url.lastPathComponent)
    }

    private func remove(_ removed: [ComposerAttachment]) {
        let ids = Set(removed.map(\.id))
        items.removeAll { ids.contains($0.id) }
        ChatDropLoader.cleanup(removed.map(\.file))
    }
}

/// Official "Nhập mô tả" editor for one photo of the tray.
private struct CaptionEditor: View {
    @Binding var caption: String
    let done: () -> Void
    @State private var text = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Nhập mô tả").font(.headline)
            TextField("Nhập mô tả cho ảnh", text: $text, axis: .vertical)
                .lineLimit(3...6).textFieldStyle(.roundedBorder).frame(width: 280)
                .onSubmit(save)
            HStack {
                Spacer()
                Button("Huỷ", action: done).keyboardShortcut(.cancelAction)
                Button("Lưu", action: save).keyboardShortcut(.defaultAction).buttonStyle(.glassProminent)
            }
        }
        .padding(16)
        .onAppear { text = caption }
    }

    private func save() {
        caption = text.trimmingCharacters(in: .whitespacesAndNewlines)
        done()
    }
}
