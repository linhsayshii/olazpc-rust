import AppKit
import SwiftUI
import Testing
@testable import Olaz

/// The chat frame (`ChatView`: toolbar, bars, composer) of the open conversation must not be evaluated again when only that
/// conversation's preview or unread count changes, which happens for every message sent or received. Reading the chat
/// (mark-read) still follows the unread count.
@MainActor
@Suite(.serialized) struct ChatFrameRenderTests {
    private var bodyRuns: Int { ChatFrameBodyCounter.chatView["3000201", default: 0] }

    private func summary(_ id: String, unread: Int = 0, preview: String? = nil) -> ZaloEngine.ConversationSummary {
        .init(id: id, isGroup: false, name: "Chị Tư", avatar: nil, pinned: false, members: 0, unread: unread,
              preview: preview.map { .init(text: $0, date: Date(timeIntervalSince1970: 1_700_000_000), fromMe: false) })
    }

    private func settle(_ view: NSView) async {
        for _ in 0..<6 {
            view.layoutSubtreeIfNeeded()
            view.displayIfNeeded()
            try? await Task.sleep(for: .milliseconds(30))
        }
    }

    /// The detail column of conversation "3000201", hosted in an off-screen window.
    private func host(engine: ZaloEngine) -> (NSWindow, NSView) {
        let shell = ShellModel()
        shell.selection = "3000201"
        let root = ConversationDetail(conversationId: "3000201")
            .environment(engine)
            .environment(shell)
            // What macOS reports even while the user is in another app: it must not count as reading.
            .environment(\.scenePhase, .active)
            .frame(width: 700, height: 600)
        let view = NSHostingView(rootView: root)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 700, height: 600), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = view
        return (window, view)
    }

    private func makeEngine() throws -> (ZaloEngine, URL) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-chat-frame-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        engine.conversationActions.hiddenKnown = true
        engine.conversations = [summary("3000201"), summary("3000202")]
        engine.openConversationId = "3000201"
        return (engine, dir)
    }

    @Test func previewAndUnreadOfTheOpenChatDoNotReRunTheChatFrame() async throws {
        let (engine, dir) = try makeEngine()
        defer { try? FileManager.default.removeItem(at: dir) }
        let (window, view) = host(engine: engine)
        defer { window.close() }
        await settle(view)
        #expect(bodyRuns > 0)

        // A message arrives in the open chat: its preview and unread count change, then it is read.
        let before = bodyRuns
        engine.conversations[0] = summary("3000201", unread: 1, preview: "Tin mới")
        await settle(view)
        engine.conversations[0] = summary("3000201", unread: 0, preview: "Tin mới")
        await settle(view)
        // Another chat changes too.
        engine.conversations[1] = summary("3000202", unread: 4, preview: "Chuyện khác")
        await settle(view)
        #expect(bodyRuns == before)

        // What the frame does show still updates it.
        var renamed = summary("3000201", unread: 0, preview: "Tin mới")
        renamed.name = "Chị Tư (mới)"
        engine.conversations[0] = renamed
        await settle(view)
        #expect(bodyRuns > before)
    }

    @Test func anUnreadCountOnTheOpenChatStillMarksItRead() async throws {
        let (engine, dir) = try makeEngine()
        defer { try? FileManager.default.removeItem(at: dir) }
        var marked: [String] = []
        engine.markReadObserver = { marked.append($0) }
        let (window, view) = host(engine: engine)
        defer { window.close() }
        await settle(view)
        #expect(marked.isEmpty)

        // Unread goes 0 -> 1 on the open chat: one request.
        engine.conversations[0] = summary("3000201", unread: 1, preview: "Tin mới")
        await settle(view)
        #expect(marked == ["3000201"], "\(marked)")

        // Read (the core clears the count itself when it is running), a new preview, a change in another chat: no request.
        engine.conversations[0] = summary("3000201", unread: 0, preview: "Tin mới hơn")
        engine.conversations[1] = summary("3000202", unread: 2, preview: "Chuyện khác")
        await settle(view)
        #expect(marked == ["3000201"], "\(marked)")

        // Unread again: one more.
        engine.conversations[0] = summary("3000201", unread: 2, preview: "Tin nữa")
        await settle(view)
        #expect(marked == ["3000201", "3000201"], "\(marked)")
    }

    /// The user is in another app or on another Space, the chat still open: nothing is read until they come back.
    @Test func theOpenChatIsNotReadWhileNobodyWatchesIt() async throws {
        let (engine, dir) = try makeEngine()
        defer { try? FileManager.default.removeItem(at: dir) }
        var marked: [String] = []
        engine.markReadObserver = { marked.append($0) }
        let (window, view) = host(engine: engine)
        defer { window.close() }
        await settle(view)

        engine.isWatchingOpenChat = false
        engine.conversations[0] = summary("3000201", unread: 1, preview: "Tin mới")
        await settle(view)
        engine.conversations[0] = summary("3000201", unread: 2, preview: "Tin nữa")
        await settle(view)
        #expect(marked.isEmpty, "\(marked)")

        engine.isWatchingOpenChat = true
        await settle(view)
        #expect(marked == ["3000201"], "\(marked)")
    }

    @Test func theWindowIsInUseOnlyWhileItsReaderSaysSo() async throws {
        var inUse = false
        var reports: [Bool] = []
        let reader = WindowInUseReader.Reader(isInUse: { _ in inUse })
        reader.onChange = { reports.append($0) }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 100, height: 100), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        window.contentView = reader
        await settle(reader)
        #expect(reports == [false])

        for now in [true, true, false] {
            inUse = now
            NotificationCenter.default.post(name: NSWindow.didChangeOcclusionStateNotification, object: window)
        }
        #expect(reports == [false, true, false])

        inUse = true
        NotificationCenter.default.post(name: NSWindow.didChangeOcclusionStateNotification, object: window)
        window.contentView = nil
        await settle(reader)
        #expect(reports == [false, true, false, true, false])
    }
}
