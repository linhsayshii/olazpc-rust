import AppKit
import SwiftUI
import Testing
@testable import Olaz

/// Scrolling up through a chat asks for older pages by itself: a reader who is at the top must never have to scroll back
/// down first to get the next page.
@MainActor
@Suite(.serialized) struct ChatOlderHistoryTests {
    private let id = "3000101"

    private func message(_ n: Int) -> ChatMessage {
        ChatMessage(id: "\(10_000 + n)", conversationId: id, senderId: "u1", senderName: "Chị Tư", senderAvatar: nil,
                    isMine: false, kind: .text, text: "Tin số \(n)", date: Date(timeIntervalSince1970: 1_700_000_000 + Double(n) * 60),
                    status: .sent, quote: nil, reactions: [], isE2EE: false)
    }

    @MainActor private final class Chat {
        let engine: ZaloEngine
        let dir: URL
        let window: NSWindow
        let list: ChatListController
        var requests = 0

        init(engine: ZaloEngine, dir: URL, window: NSWindow, list: ChatListController) {
            self.engine = engine
            self.dir = dir
            self.window = window
            self.list = list
        }

        func close() {
            window.close()
            try? FileManager.default.removeItem(at: dir)
        }

        func waitForRequests(_ n: Int) async {
            for _ in 0..<60 where requests < n { try? await Task.sleep(for: .milliseconds(50)) }
        }
    }

    private static func messageList(in view: NSView) -> NSScrollView? {
        if let scroll = view as? NSScrollView, scroll.identifier?.rawValue == "chat-message-list" { return scroll }
        for sub in view.subviews { if let found = messageList(in: sub) { return found } }
        return nil
    }

    /// Messages 1000...1099 of a chat with more history, scrolled up to the oldest one; its first older page was asked for.
    private func chatAtTheTop() async throws -> Chat {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-older-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        engine.conversationActions.hiddenKnown = true
        engine.conversations = [.init(id: id, isGroup: false, name: "Chị Tư", avatar: nil, pinned: false, members: 0,
                                      unread: 0, preview: nil)]
        engine.openConversationId = id
        engine.messages[id] = (1000...1099).map(message)
        engine.hasMoreHistory[id] = true
        // Set before the view exists: a request must never start a real core.
        engine.loadOlderForTesting = { _ in }
        let shell = ShellModel()
        shell.selection = id
        let view = NSHostingView(rootView: ConversationDetail(conversationId: id)
            .environment(engine).environment(shell).frame(width: 700, height: 600))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 700, height: 600), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = view
        for _ in 0..<10 {
            view.layoutSubtreeIfNeeded()
            try? await Task.sleep(for: .milliseconds(30))
        }
        let scroll = try #require(Self.messageList(in: view))
        let chat = Chat(engine: engine, dir: dir, window: window, list: try #require(ChatListController.forScrollView(scroll)))
        engine.loadOlderForTesting = { [weak chat] _ in chat?.requests += 1 }
        #expect(chat.list.isAtBottom)
        chat.list.scrollForTesting(to: 0)
        await chat.waitForRequests(1)
        #expect(chat.requests == 1)
        return chat
    }

    @Test func aPageShorterThanTheScreenIsFollowedByTheNextOne() async throws {
        let chat = try await chatAtTheTop()
        defer { chat.close() }
        // Three rows: the reader is still within a screen of the top and does not move.
        chat.engine.messages[id] = (997...1099).map(message)
        await chat.waitForRequests(2)
        #expect(chat.requests == 2)
    }

    @Test func reachingTheTopAsThePageLandsAsksForTheNextOne() async throws {
        let chat = try await chatAtTheTop()
        defer { chat.close() }
        chat.engine.messages[id] = (900...1099).map(message)
        // The page is laid out, and a scroll step takes the reader to the new top before the main queue runs again.
        chat.window.contentView?.layoutSubtreeIfNeeded()
        try #require(chat.list.offsetOnScreen(of: "10900") != nil)
        chat.list.scrollForTesting(to: 0)
        await chat.waitForRequests(2)
        #expect(chat.requests == 2)
    }

    @Test func aFullPageWaitsForTheReaderToScrollUp() async throws {
        let chat = try await chatAtTheTop()
        defer { chat.close() }
        chat.engine.messages[id] = (900...1099).map(message)
        try await Task.sleep(for: .milliseconds(800))
        #expect(chat.requests == 1)
        chat.list.scrollForTesting(to: 0)
        await chat.waitForRequests(2)
        #expect(chat.requests == 2)
    }
}
