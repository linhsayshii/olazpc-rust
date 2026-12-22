import SwiftUI
import AppKit

/// What the media viewer shows: a chat photo (loaded through `RemoteImage`, official resolver fallback and E2EE included)
/// or a video that is already on disk, plus who sent it and when (for the top bar and the window title).
struct MediaViewerItem: Identifiable, Equatable {
    enum Media: Equatable {
        case photo(url: URL?, width: Int, height: Int, encrypted: Bool)
        /// `size` is the display size when known; it only sizes the window.
        case video(file: URL, size: CGSize?)
        /// A profile or group avatar (no message behind it: no gallery, no resolver). `uid`: a user whose full-size
        /// avatar the server can give (official `getFullAvatar`); nil for groups.
        case avatar(url: URL, uid: String?)
        /// A photo waiting in the composer's tray, read straight from the user's file. `size` only sizes the window.
        case staged(file: URL, size: CGSize?)
    }

    let id = UUID()
    var media: Media
    var conversationId: String
    var messageId: String
    var senderName: String
    var date: Date

    /// Pixel size of the media when known (the window takes its aspect ratio).
    var mediaSize: CGSize? {
        switch media {
        case .photo(_, let width, let height, _):
            width > 0 && height > 0 ? CGSize(width: width, height: height) : nil
        case .video(_, let size), .staged(_, let size):
            size
        case .avatar:
            CGSize(width: AvatarURL.viewerSize, height: AvatarURL.viewerSize)
        }
    }

    /// A still image (chat photo, avatar or waiting photo): zoom, top band, no player.
    var isPhoto: Bool {
        switch media {
        case .photo, .avatar, .staged: true
        case .video: false
        }
    }

    var isAvatar: Bool {
        if case .avatar = media { return true }
        return false
    }

    var isStaged: Bool {
        if case .staged = media { return true }
        return false
    }

    /// The viewer item for an avatar: nil for a missing or default avatar, which the official client does not open either.
    static func avatar(url: URL?, name: String, uid: String? = nil) -> MediaViewerItem? {
        guard let url, AvatarURL.isViewable(url) else { return nil }
        let uid = uid.map(ZaloWireParser.stripUserPrefix).flatMap { $0.isEmpty || $0.hasPrefix("g") ? nil : $0 }
        return MediaViewerItem(media: .avatar(url: url, uid: uid), conversationId: "", messageId: "", senderName: name, date: Date())
    }

    /// Window title (Window menu, VoiceOver): the sender, or the kind of media when the sender is unknown.
    var windowTitle: String {
        senderName.isEmpty ? (isPhoto ? "Ảnh" : "Video") : senderName
    }
}

/// How big the viewer window opens: as large as the media's aspect ratio allows inside most of the screen.
enum MediaViewerLayout {
    /// Share of the screen's visible area the window may take.
    static let screenShare: CGFloat = 0.85
    static let minimumContent = CGSize(width: 720, height: 520)
    /// Share of the screen for media of unknown size.
    static let unknownShare: CGFloat = 0.7
    /// Band above a photo for the traffic lights and the top bar, which stays up (a video's bars fade over the picture).
    static let photoTopBar: CGFloat = 52

    /// `topInset`: the band above the media, added to the window so the media itself still gets the aspect-fit size.
    static func contentSize(media: CGSize?, available: CGSize, topInset: CGFloat = 0) -> CGSize {
        var size: CGSize
        if let media, media.width > 0, media.height > 0 {
            let scale = min(available.width * screenShare / media.width,
                            (available.height * screenShare - topInset) / media.height)
            size = CGSize(width: media.width * scale, height: media.height * scale + topInset)
        } else {
            size = CGSize(width: available.width * unknownShare, height: available.height * unknownShare)
        }
        // A thin strip or tiny clip still gets a usable window (letterboxed), but never one bigger than the screen.
        size.width = min(max(size.width, minimumContent.width), available.width)
        size.height = min(max(size.height, minimumContent.height), available.height)
        return CGSize(width: size.width.rounded(), height: size.height.rounded())
    }
}

/// The one viewer window. Titled like a document window, but its content runs under the transparent titlebar.
final class MediaViewerWindow: NSWindow {
    init(contentSize: NSSize) {
        super.init(contentRect: NSRect(origin: .zero, size: contentSize),
                   styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                   backing: .buffered, defer: false)
        titlebarAppearsTransparent = true
        titleVisibility = .hidden
        titlebarSeparatorStyle = .none
        appearance = NSAppearance(named: .darkAqua)
        backgroundColor = NSColor(white: 0.04, alpha: 1)
        isRestorable = false
        isReleasedWhenClosed = false
        tabbingMode = .disallowed
        collectionBehavior = [.fullScreenPrimary]
        contentMinSize = NSSize(width: 480, height: 320)
    }

    override func cancelOperation(_ sender: Any?) {
        MediaViewer.shared.escape()
    }
}

/// Where the top bar sits: right of the traffic lights and level with them (read from the real buttons, because their
/// position differs between macOS versions and full screen has none).
struct ViewerTitlebar: Equatable {
    var leading: CGFloat = 84
    var centerY: CGFloat = 22
}

/// What the viewer window currently shows. One instance lives as long as the app; `present` swaps the item.
@MainActor
@Observable
final class MediaViewerState {
    private(set) var item: MediaViewerItem?
    private(set) var zoom = ZoomController()
    private(set) var playback: VideoPlayback?
    /// The conversation's photos (or the tray's waiting ones) for the arrow keys; nil while a video is shown.
    private(set) var gallery: PhotoGallery?
    private var galleryTask: Task<Void, Never>?
    private var galleryLoading = false
    /// Neighbour preloads in flight; cancelled on the next step so held arrow keys don't queue stale full-size downloads.
    @ObservationIgnored private var preloadTasks: [Task<Void, Never>] = []
    var isFullScreen = false
    var titlebar = ViewerTitlebar()

    func present(_ item: MediaViewerItem) {
        clear()
        self.item = item
        zoom = ZoomController()
        if case .video(let file, _) = item.media { playback = VideoPlayback(url: file) }
    }

    /// Starts browsing the conversation's photos from `item` (already presented). Pages are read until the item shows up.
    func beginGallery(for item: MediaViewerItem, source: any SharedMediaSource) {
        galleryTask?.cancel()
        galleryLoading = false
        guard case .photo = item.media else { gallery = nil; return }
        gallery = PhotoGallery(current: item)
        galleryLoading = true
        galleryTask = Task { [weak self] in
            // The clicked photo may be far back in a long chat: read pages until it is in (bounded).
            for _ in 0..<40 {
                guard let self, let gallery = self.gallery, gallery.items.first?.conversationId == item.conversationId else { return }
                let page = await source.sharedMedia(in: item.conversationId, kind: .images, after: gallery.cursor, limit: 100)
                guard !Task.isCancelled, let page, self.gallery?.items.first?.conversationId == item.conversationId else { break }
                self.gallery?.merge(page: page)
                if !page.more || page.items.contains(where: { $0.id == item.messageId }) { break }
            }
            if !Task.isCancelled { self?.galleryLoading = false }
        }
    }

    /// Browses the composer's waiting photos, in tray order, from `item` (already presented).
    func browse(staged: [MediaViewerItem], from item: MediaViewerItem) {
        gallery = PhotoGallery(staged: staged, current: item)
    }

    /// Up / Left (`older`) or Down / Right. Swaps the shown photo; false when there is none that way.
    @discardableResult func step(older: Bool, source: any SharedMediaSource) -> Bool {
        guard var gallery, let next = older ? gallery.older() : gallery.newer() else { return false }
        self.gallery = gallery
        item = next
        zoom = ZoomController()
        preloadNeighbours()
        if gallery.shouldLoadOlder { loadOlder(source: source) }
        return true
    }

    private func loadOlder(source: any SharedMediaSource) {
        guard !galleryLoading, let gallery, gallery.hasMoreOlder else { return }
        galleryLoading = true
        let conversationId = gallery.current.conversationId
        galleryTask = Task { [weak self] in
            let page = await source.sharedMedia(in: conversationId, kind: .images, after: gallery.cursor, limit: 100)
            guard let self, !Task.isCancelled else { return }
            self.galleryLoading = false
            if let page, self.gallery?.current.conversationId == conversationId { self.gallery?.merge(page: page) }
        }
    }

    private func preloadNeighbours() {
        cancelPreloads()
        for neighbour in gallery?.neighbours ?? [] {
            guard case .photo(let url?, _, _, let encrypted) = neighbour.media, !encrypted, url.scheme != "file" else { continue }
            preloadTasks.append(Task.detached(priority: .utility) { _ = try? await MediaLoader.shared.data(for: url) })
        }
    }

    private func cancelPreloads() {
        for task in preloadTasks { task.cancel() }
        preloadTasks.removeAll()
    }

    /// Stops the player and lets go of the item (so the full-resolution image and the video are freed).
    func clear() {
        cancelPreloads()
        galleryTask?.cancel()
        galleryTask = nil
        galleryLoading = false
        gallery = nil
        playback?.stop()
        playback = nil
        item = nil
    }
}

/// Quick Look-style viewer for chat photos and videos: one big reusable window that resizes to the media, with zoom for
/// photos and a full player (scrubber, volume) for videos.
///
/// Privacy: hidden (PIN-locked) chats exist, so the viewer closes itself the moment its conversation is locked, the
/// hidden-chat state is unknown, or the account signs out (see `MediaViewerContent`).
@MainActor
final class MediaViewer: NSObject, NSWindowDelegate {
    static let shared = MediaViewer()

    private let state = MediaViewerState()
    private var window: MediaViewerWindow?
    private var hosting: NSHostingView<AnyView>?
    private var keyMonitor: Any?
    private weak var engine: ZaloEngine?
    /// A swap that happened in full screen: the frame to take when leaving it.
    private var pendingFrame: NSRect?

    /// `staged`: the composer's waiting photos `item` is one of; the arrow keys then step through them, not the conversation.
    func show(_ item: MediaViewerItem, staged: [MediaViewerItem] = [], engine: ZaloEngine, shell: ShellModel?) {
        // Privacy: a locked hidden chat must never get as far as ordering the window front, not even for a frame.
        guard !MediaViewer.mustClose(conversationId: item.conversationId, engine: engine) else { return }
        let screen = (window?.isVisible == true ? window?.screen : nil) ?? NSApp.keyWindow?.screen ?? NSApp.mainWindow?.screen ?? NSScreen.main
        let available = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let content = MediaViewerLayout.contentSize(media: item.mediaSize, available: available.size,
                                                    topInset: item.isPhoto ? MediaViewerLayout.photoTopBar : 0)
        let frame = NSRect(x: available.midX - content.width / 2, y: available.midY - content.height / 2,
                           width: content.width, height: content.height)

        let window = self.window ?? makeWindow(size: content)
        hosting?.rootView = AnyView(MediaViewerRoot(state: state, engine: engine, shell: shell))
        state.present(item)
        self.engine = engine
        if staged.isEmpty { state.beginGallery(for: item, source: engine) } else { state.browse(staged: staged, from: item) }
        window.title = item.windowTitle

        if window.styleMask.contains(.fullScreen) {
            pendingFrame = frame
        } else {
            if window.isMiniaturized { window.deminiaturize(nil) }
            // Animated only when the window is already up; a fresh one just appears at its size.
            window.setFrame(frame, display: true, animate: window.isVisible)
        }
        installKeyMonitor()
        NSApp.activate()
        window.makeKeyAndOrderFront(nil)
        updateTitlebar()
    }

    func close() {
        window?.close()
    }

    /// The waiting photos were sent or removed: their staged files may be gone.
    func closeStaged() {
        if state.item?.isStaged == true { close() }
    }

    /// The viewer may only stay open while its conversation is readable: not locked (hidden chat without its PIN), hidden
    /// chats known (any conversation could still turn out to be one), and an account signed in.
    nonisolated static func mustClose(locked: Bool, hiddenKnown: Bool, signedIn: Bool) -> Bool {
        locked || !hiddenKnown || !signedIn
    }

    static func mustClose(conversationId: String, engine: ZaloEngine) -> Bool {
        mustClose(locked: engine.isConversationLocked(conversationId),
                  hiddenKnown: engine.conversationActions.hiddenKnown,
                  signedIn: engine.profile != nil && !engine.phase.isLogin)
    }

    /// Esc: leaves full screen first, else closes.
    func escape() {
        guard let window else { return }
        if window.styleMask.contains(.fullScreen) { window.toggleFullScreen(nil) } else { close() }
    }

    func toggleFullScreen() {
        window?.toggleFullScreen(nil)
    }

    private func makeWindow(size: CGSize) -> MediaViewerWindow {
        let window = MediaViewerWindow(contentSize: size)
        let hosting = NSHostingView(rootView: AnyView(EmptyView()))
        // The window decides its size (aspect-fit to the media); the SwiftUI content must not push back.
        hosting.sizingOptions = []
        window.contentView = hosting
        window.delegate = self
        self.window = window
        self.hosting = hosting
        return window
    }

    // MARK: NSWindowDelegate

    func windowWillClose(_ notification: Notification) {
        if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
        keyMonitor = nil
        pendingFrame = nil
        state.clear()
        state.isFullScreen = false
        // Drop the SwiftUI content too: the player and the decoded photo go with it.
        hosting?.rootView = AnyView(EmptyView())
    }

    func windowDidEnterFullScreen(_ notification: Notification) {
        state.isFullScreen = true
        updateTitlebar()
    }

    func windowDidExitFullScreen(_ notification: Notification) {
        state.isFullScreen = false
        if let pendingFrame, let window {
            window.setFrame(pendingFrame, display: true, animate: true)
        }
        pendingFrame = nil
        updateTitlebar()
    }

    func windowDidResize(_ notification: Notification) {
        updateTitlebar()
    }

    /// Reads where the traffic lights are so the top bar lines up with them.
    private func updateTitlebar() {
        guard let window else { return }
        if window.styleMask.contains(.fullScreen) {
            state.titlebar = ViewerTitlebar(leading: 20, centerY: 40)
            return
        }
        guard let button = window.standardWindowButton(.zoomButton), let container = button.superview else { return }
        let frame = container.convert(button.frame, to: nil)
        guard frame.width > 0, window.frame.height > 0 else { return }
        let metrics = ViewerTitlebar(leading: frame.maxX + 14, centerY: window.frame.height - frame.midY)
        if metrics != state.titlebar { state.titlebar = metrics }
    }

    // MARK: Keys

    /// A local monitor, because the key view is the scroll view or the player and both would take arrows and space.
    private func installKeyMonitor() {
        guard keyMonitor == nil else { return }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard event.window is MediaViewerWindow else { return event }
            let consumed = MainActor.assumeIsolated { self?.handle(event) ?? false }
            return consumed ? nil : event
        }
    }

    /// True when the key was ours.
    private func handle(_ event: NSEvent) -> Bool {
        guard let item = state.item else { return false }
        let flags = event.modifierFlags.intersection([.command, .option, .control, .shift])
        let key = event.charactersIgnoringModifiers?.lowercased() ?? ""
        if flags.isEmpty {
            if event.keyCode == 53 { escape(); return true }
            if key == "f" {
                if !event.isARepeat { toggleFullScreen() }
                return true
            }
            if item.isPhoto, let engine, [123, 124, 125, 126].contains(event.keyCode) {
                // Up / Left: older photo, Down / Right: newer (the chat reads top to bottom, oldest first).
                state.step(older: event.keyCode == 126 || event.keyCode == 123, source: engine)
                if let current = state.item { window?.title = current.windowTitle }
                return true
            }
            guard let playback = state.playback else { return false }
            switch event.keyCode {
            case 49: if !event.isARepeat { playback.togglePlay() }
            case 123: playback.skip(by: -5)
            case 124: playback.skip(by: 5)
            case 126: playback.adjustVolume(by: 0.1)
            case 125: playback.adjustVolume(by: -0.1)
            default:
                guard key == "m" else { return false }
                if !event.isARepeat { playback.toggleMute() }
            }
            return true
        }
        // Preview's zoom shortcuts (⌘+ comes as ⌘⇧= on most layouts).
        guard item.isPhoto, flags.contains(.command), flags.isSubset(of: [.command, .shift]) else { return false }
        switch key {
        case "+", "=": state.zoom.zoomIn()
        case "-", "_": state.zoom.zoomOut()
        case "0": state.zoom.actualSize()
        case "9": state.zoom.fit()
        default: return false
        }
        return true
    }
}

// MARK: - SwiftUI

/// Dark, tinted, Vietnamese root of the viewer window (the window itself is always dark, whatever the app's appearance).
private struct MediaViewerRoot: View {
    let state: MediaViewerState
    let engine: ZaloEngine
    let shell: ShellModel?
    @AppStorage(OlazPrefs.accent) private var accent = OlazAccent.blue

    private var mustClose: Bool {
        state.item.map { MediaViewer.mustClose(conversationId: $0.conversationId, engine: engine) } ?? false
    }

    var body: some View {
        ZStack {
            Color(white: 0.04)
            // Privacy: while the chat is not readable nothing of it is rendered, not even for the frame before the window closes.
            if let item = state.item, !mustClose {
                MediaViewerContent(state: state, item: item).id(item.id)
            }
        }
        .onChange(of: mustClose, initial: true) { _, mustClose in
            if mustClose { Task { @MainActor in MediaViewer.shared.close() } }
        }
        .ignoresSafeArea()
        .environment(engine)
        .environment(shell)
        .environment(\.locale, Locale(identifier: "vi_VN"))
        .environment(\.colorScheme, .dark)
        .tint(accent.color)
    }
}

private struct MediaViewerContent: View {
    let state: MediaViewerState
    let item: MediaViewerItem
    @Environment(ZaloEngine.self) private var engine

    /// The player's bars and the top bar fade together; photos keep the top bar.
    private var barsVisible: Bool { state.playback?.barsVisible ?? true }

    var body: some View {
        ZStack(alignment: .top) {
            media
            WindowDragArea().frame(height: 36)
            topBar
        }
    }

    // MARK: Media

    @ViewBuilder private var media: some View {
        switch item.media {
        case .photo(let url, _, _, let encrypted):
            RemoteImage(url: url, contentMode: .fit, maxPixelSize: 6144) { ProgressView().controlSize(.large) }
                // A full-size decode must not push the chat's thumbnails out of the shared cache; it lives as long as the viewer.
                .uncached()
                .resolvingWith(first: encrypted) { force in
                    await engine.resolveMedia(conversationId: item.conversationId, messageId: item.messageId, kind: .photo, force: force)
                }
                .onFailure { reason, retry in
                    MediaFailureView(failure: reason, retry: retry)
                        .frame(width: 340, height: 220)
                        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
                }
                .rendering { image in ZoomableImageView(image: image, zoom: state.zoom, menu: { photoMenu(url: url) }) }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                // The top bar gets its own band instead of covering the top of the photo.
                .padding(.top, MediaViewerLayout.photoTopBar)
        case .video:
            if let playback = state.playback {
                VideoPlayerView(playback: playback, fullScreen: FullScreenControl(isOn: state.isFullScreen) {
                    MediaViewer.shared.toggleFullScreen()
                })
            }
        case .avatar(let url, let uid):
            AvatarViewerImage(thumbnail: url, uid: uid, zoom: state.zoom, name: item.senderName)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .padding(.top, MediaViewerLayout.photoTopBar)
        case .staged(let file, _):
            StagedPhotoImage(file: file, zoom: state.zoom)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .padding(.top, MediaViewerLayout.photoTopBar)
        }
    }
}

/// A waiting photo from the user's own file. Not `RemoteImage`: `MediaLoader` only reads files under Olaz's own folders.
private struct StagedPhotoImage: View {
    let file: URL
    let zoom: ZoomController
    @State private var image: NSImage?
    @State private var failed = false
    @State private var attempt = 0

    var body: some View {
        Group {
            if let image {
                ZoomableImageView(image: image, zoom: zoom)
            } else if failed {
                MediaFailureView(failure: .unavailable) { attempt += 1 }
                    .frame(width: 340, height: 220)
                    .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
            } else {
                ProgressView().controlSize(.large)
            }
        }
        .task(id: attempt) {
            failed = false
            let file = file
            let loaded = await Task.detached(priority: .userInitiated) {
                (try? Data(contentsOf: file, options: .mappedIfSafe))
                    .flatMap { MediaLoader.decode($0, maxPixelSize: 6144) }.map(SendableImage.init(image:))
            }.value
            guard !Task.isCancelled else { return }
            image = loaded?.image
            failed = loaded == nil
        }
    }
}

/// The avatar in the viewer: a user's full-size avatar from `/api/social/profile/avatar` (official `getFullAvatar`),
/// else the biggest CDN size of the thumbnail, else the thumbnail itself. The thumbnail shows while the full one loads.
private struct AvatarViewerImage: View {
    let thumbnail: URL
    let uid: String?
    let zoom: ZoomController
    let name: String
    @Environment(ZaloEngine.self) private var engine
    /// nil while asking the server; then the full-size URL(s) or an empty list.
    @State private var full: [URL]?

    var body: some View {
        Group {
            if let full {
                chain(full + [AvatarURL.largest(thumbnail), thumbnail])
            } else {
                // Shown from the cache at once (the popup already loaded it); swapped when the full one is known.
                image(thumbnail) { ProgressView().controlSize(.large) }
            }
        }
        .task(id: uid) {
            guard let uid else { full = []; return }
            if let answer = await engine.sessionClient.fullAvatar(uid: uid) {
                full = [answer.url] + (answer.backup.map { [$0] } ?? [])
            } else {
                full = []
            }
        }
    }

    /// Tries each URL in turn, falling to the next on failure.
    private func chain(_ urls: [URL]) -> AnyView {
        var unique: [URL] = []
        for url in urls where !unique.contains(url) { unique.append(url) }
        guard let first = unique.first else {
            return AnyView(ContentUnavailableView("Không tải được ảnh đại diện", systemImage: "person.crop.circle.badge.exclamationmark"))
        }
        let rest = Array(unique.dropFirst())
        return AnyView(image(first) { chain(rest) })
    }

    private func image<Failure: View>(_ url: URL, @ViewBuilder failure: @escaping () -> Failure) -> some View {
        RemoteImage(url: url, contentMode: .fit, maxPixelSize: 4096) {
            // The thumbnail stays up under the spinner-free load of a bigger copy.
            if url != thumbnail { RemoteImage(url: thumbnail, contentMode: .fit, maxPixelSize: 512) { ProgressView().controlSize(.large) } }
            else { ProgressView().controlSize(.large) }
        }
        .uncached()
        .onFailure { _, _ in failure() }
        .rendering { image in ZoomableImageView(image: image, zoom: zoom, menu: { avatarMenu(image: image) }) }
        .id(url)
    }

    /// Right-click on an avatar: copy it, or save it wherever the user picks.
    private func avatarMenu(image: NSImage) -> NSMenu {
        let name = name
        let menu = NSMenu()
        menu.addAction("Copy hình ảnh", symbol: "photo.on.rectangle") {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.writeObjects([image])
        }
        menu.addAction("Lưu ảnh", symbol: "arrow.down.circle") {
            AvatarURL.save(image, suggestedName: name)
        }
        return menu
    }
}

private extension MediaViewerContent {

    // MARK: Photo menu

    /// Right-click on the photo: the same copy / download items as the chat's message menu.
    private func photoMenu(url: URL?) -> NSMenu {
        let (conversationId, messageId, date) = (item.conversationId, item.messageId, item.date)
        let engine = engine
        let encrypted: Bool = { if case .photo(_, _, _, let e) = item.media { return e }; return false }()
        let source = encrypted ? nil : url
        let menu = NSMenu()
        menu.addAction("Copy hình ảnh", symbol: "photo.on.rectangle") {
            engine.copyPhoto(conversationId: conversationId, messageId: messageId, url: source)
        }
        menu.addAction("Tải về", symbol: "arrow.down.circle") {
            engine.downloadPhoto(conversationId: conversationId, messageId: messageId, url: source, date: date)
        }
        return menu
    }

    // MARK: Top bar

    private var topBar: some View {
        HStack(alignment: .center, spacing: 12) {
            info
                .onHover { state.playback?.setPointerOver("top", $0) }
            Spacer(minLength: 12)
            if let gallery = state.gallery, gallery.count > 1 {
                Text("\(gallery.position)/\(gallery.count)")
                    .font(.system(size: 12, weight: .medium).monospacedDigit())
                    .padding(.horizontal, 12).padding(.vertical, 6)
                    .glassEffect(.regular, in: Capsule())
                    .accessibilityLabel("Ảnh \(gallery.position) trên \(gallery.count)")
            }
            if item.isPhoto { ZoomControls(zoom: state.zoom) }
        }
        .padding(.leading, state.titlebar.leading)
        .padding(.trailing, 16)
        .padding(.top, max(8, state.titlebar.centerY - 22))
        .opacity(barsVisible ? 1 : 0)
        .allowsHitTesting(barsVisible)
        .animation(.easeOut(duration: 0.2), value: barsVisible)
    }

    private var info: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(item.windowTitle)
                .font(.system(size: 13, weight: .semibold))
                .lineLimit(1)
            Text(subtitle)
                .font(.system(size: 11.5))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 6)
        .glassEffect(.regular, in: Capsule())
        .accessibilityElement(children: .combine)
    }

    /// "Hôm nay · 14:32", plus the group's name when it differs from the sender (in a 1-1 chat it is the same person).
    private var subtitle: String {
        if item.isAvatar { return "Ảnh đại diện" }
        if item.isStaged { return "Đang chờ gửi" }
        var parts = ["\(ChatFormat.daySeparator(item.date)) · \(ChatFormat.time(item.date))"]
        // Through `ConversationDetail.summary` so the self conversation reads "Cloud của tôi", not the official "My Documents".
        if let name = ConversationDetail.summary(for: item.conversationId, engine: engine)?.displayName, name != item.senderName {
            parts.append(name)
        }
        return parts.joined(separator: " · ")
    }
}

/// A strip that drags the window (the titlebar is under the content, so nothing else would).
private struct WindowDragArea: NSViewRepresentable {
    final class DragView: NSView {
        override var mouseDownCanMoveWindow: Bool { true }
        override func mouseDown(with event: NSEvent) { window?.performDrag(with: event) }
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    }

    func makeNSView(context: Context) -> DragView { DragView() }
    func updateNSView(_ view: DragView, context: Context) {}
}


/// Closure-backed menu items (the menu keeps them alive through `representedObject`).
private final class MenuAction: NSObject {
    let run: () -> Void
    init(_ run: @escaping () -> Void) { self.run = run }
    @objc func fire() { run() }
}

private extension NSMenu {
    func addAction(_ title: String, symbol: String, _ run: @escaping () -> Void) {
        let action = MenuAction(run)
        let entry = NSMenuItem(title: title, action: #selector(MenuAction.fire), keyEquivalent: "")
        entry.target = action
        entry.representedObject = action
        entry.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
        addItem(entry)
    }
}
