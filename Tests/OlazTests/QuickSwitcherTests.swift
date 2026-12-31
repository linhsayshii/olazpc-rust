import AppKit
import SwiftUI
import Testing
@testable import Olaz

/// The ⌘T palette, driven with real key events in a hosted window.
@MainActor
@Suite(.serialized) struct QuickSwitcherTests {
    private static let down: (UInt16, Int) = (125, NSDownArrowFunctionKey)
    private static let up: (UInt16, Int) = (126, NSUpArrowFunctionKey)
    private static let enter: (UInt16, Int) = (36, 13)

    private func settle(_ view: NSView) async {
        for _ in 0..<6 {
            view.layoutSubtreeIfNeeded()
            view.displayIfNeeded()
            try? await Task.sleep(for: .milliseconds(30))
        }
    }

    private func press(_ key: (code: UInt16, char: Int), in window: NSWindow) async throws {
        let text = String(UnicodeScalar(key.char)!)
        for type in [NSEvent.EventType.keyDown, .keyUp] {
            window.sendEvent(try #require(NSEvent.keyEvent(
                with: type, location: .zero, modifierFlags: key.char > 255 ? [.function, .numericPad] : [],
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: key.code)))
        }
        await settle(try #require(window.contentView))
    }

    private func field(in view: NSView) -> NSTextField? {
        (view as? NSTextField) ?? view.subviews.lazy.compactMap { field(in: $0) }.first
    }

    /// Searches "thu" after the palette showed the recent chats, then presses `keys` and returns what Return opened.
    private func opened(after keys: [(UInt16, Int)]) async throws -> String? {
        let engine = ZaloEngine.isolated()
        engine.conversationActions.hiddenKnown = true
        // Newest first. "1" and "2" are among the recent chats and among the hits; "3" and "4" only among the hits.
        let names = ["Mẹ", "Thuê xe", "Xuân Thứ", "Bố", "Cô", "Chú", "Dì", "Ông", "Bà", "Ứng dụng thuần Việt", "Vương Thừa Vũ"]
        let ids = ["a", "1", "2", "b", "c", "d", "e", "f", "g", "3", "4"]
        engine.conversations = zip(ids, names).enumerated().map { at, chat in
            .init(id: chat.0, isGroup: false, name: chat.1, avatar: nil, pinned: false, members: 0, unread: 0,
                  preview: .init(text: "x", date: Date(timeIntervalSince1970: 1_700_000_000 - Double(at)), fromMe: false))
        }
        let shell = ShellModel()
        shell.showQuickSwitcher = true
        let view = NSHostingView(rootView: QuickSwitcher().environment(engine).environment(shell).frame(width: 900, height: 600))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 600), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = view
        defer { window.close() }
        await settle(view)

        let input = try #require(field(in: view))
        window.makeFirstResponder(input)
        let editor = try #require(input.currentEditor() as? NSTextView)
        editor.insertText("thu", replacementRange: NSRange(location: 0, length: 0))
        await settle(view)
        for key in keys { try await press(key, in: window) }
        try await press(Self.enter, in: window)
        #expect(!shell.showQuickSwitcher)
        return shell.selection
    }

    @Test func returnOpensTheFirstHit() async throws {
        #expect(try await opened(after: []) == "1")
    }

    @Test func returnOpensTheHighlightedRow() async throws {
        #expect(try await opened(after: [Self.down, Self.down, Self.down]) == "4")
        #expect(try await opened(after: [Self.down, Self.down, Self.up]) == "2")
    }
}
