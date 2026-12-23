import SwiftUI
import AppKit
import UniformTypeIdentifiers

/// Avatar URLs as Zalo's CDN serves them, for the avatar viewer.
enum AvatarURL {
    /// Size the viewer window is laid out for: a square, the shape of a full-size avatar.
    static let viewerSize: CGFloat = 1024

    /// Official `R.g(profile)`: a missing or default avatar ("…/default", `DEFAULT_AVATAR`) does not open the viewer.
    static func isViewable(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(), ["http", "https", "file"].contains(scheme) else { return false }
        return !url.path.lowercased().contains("default")
    }

    /// The biggest variant the CDN gives for a talk avatar. The size sits in the host (`s120-ava-talk`, `s160-26-ava-talk`,
    /// `s120-ava-grp-talk`); the signed `key`/`time` query does not cover it. 240 is the largest such host that resolves
    /// for user avatars (`s480-26-…` has no DNS); anything else is returned unchanged.
    static func largest(_ url: URL) -> URL {
        guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let host = components.host,
              let match = host.firstMatch(of: /^s\d+((?:-\d+)?-ava(?:-grp)?-talk\.zadn\.vn)$/)
        else { return url }
        components.host = "s240" + match.1
        return components.url ?? url
    }

    /// "Lưu ảnh": a save panel in the user's Downloads folder, JPEG unless the name asks for PNG.
    @MainActor static func save(_ image: NSImage, suggestedName: String) {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.jpeg, .png]
        let base = suggestedName.trimmingCharacters(in: .whitespacesAndNewlines)
        panel.nameFieldStringValue = (base.isEmpty ? "Ảnh đại diện" : base) + ".jpg"
        panel.directoryURL = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first
        guard panel.runModal() == .OK, let url = panel.url,
              let tiff = image.tiffRepresentation, let bitmap = NSBitmapImageRep(data: tiff) else { return }
        let png = url.pathExtension.lowercased() == "png"
        guard let data = bitmap.representation(using: png ? .png : .jpeg, properties: [.compressionFactor: 0.92]) else { return }
        do { try data.write(to: url, options: .atomic) } catch { NSAlert(error: error).runModal() }
    }
}

extension View {
    /// Click to see the avatar big, in the media viewer (official `onAvatarClick` → `showImage(fullAvatar || avatar)`).
    /// Does nothing for a missing or default avatar.
    /// `uid`: the user, so the viewer can ask for the full-size avatar; nil for groups.
    func opensAvatarViewer(url: URL?, name: String, uid: String? = nil) -> some View {
        modifier(AvatarViewerModifier(url: url, name: name, uid: uid))
    }
}

private struct AvatarViewerModifier: ViewModifier {
    let url: URL?
    let name: String
    let uid: String?
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell: ShellModel?

    func body(content: Content) -> some View {
        if let item = MediaViewerItem.avatar(url: url, name: name, uid: uid) {
            content
                .contentShape(Circle())
                .onTapGesture { MediaViewer.shared.show(item, engine: engine, shell: shell) }
                .pointerStyle(.link)
                .help("Xem ảnh đại diện")
                .accessibilityAddTraits(.isButton)
                .accessibilityAction(named: "Xem ảnh đại diện") { MediaViewer.shared.show(item, engine: engine, shell: shell) }
        } else {
            content
        }
    }
}
