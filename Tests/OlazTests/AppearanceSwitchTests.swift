import AppKit
import SwiftUI
import Testing
@testable import Olaz

/// Switching macOS between light and dark while Olaz runs ("Theo hệ thống") must recolor the text of the AppKit-backed lists.
@MainActor
@Suite(.serialized) struct AppearanceSwitchTests {
    private func summary(_ id: String) -> ZaloEngine.ConversationSummary {
        .init(id: id, isGroup: false, name: "Chị Tư \(id)", avatar: nil, pinned: false, members: 0, unread: 0,
              preview: .init(text: "Tin nhắn", date: Date(timeIntervalSince1970: 1_700_000_000), fromMe: false))
    }

    private func settle(_ view: NSView) async {
        for _ in 0..<8 {
            view.layoutSubtreeIfNeeded()
            view.displayIfNeeded()
            try? await Task.sleep(for: .milliseconds(40))
        }
    }

    private func tables(in view: NSView) -> [NSTableView] {
        (view as? NSTableView).map { [$0] } ?? view.subviews.flatMap(tables(in:))
    }

    private func scrollViews(in view: NSView) -> [NSScrollView] {
        (view as? NSScrollView).map { [$0] } ?? view.subviews.flatMap(scrollViews(in:))
    }

    /// Mean brightness of the darkest and the lightest tenth of a view's pixels: text is one end, the background the other.
    private func textBrightness(of view: NSView, dark: Bool) -> Double {
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return .nan }
        view.cacheDisplay(in: view.bounds, to: rep)
        var values: [Double] = []
        for y in stride(from: 0, to: rep.pixelsHigh, by: 2) {
            for x in stride(from: 0, to: rep.pixelsWide, by: 2) {
                guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.genericGray), c.alphaComponent > 0.2 else { continue }
                values.append(c.whiteComponent)
            }
        }
        values.sort()
        let tenth = max(1, values.count / 10)
        let ends = dark ? values.suffix(tenth) : values.prefix(tenth)
        return ends.reduce(0, +) / Double(ends.count)
    }

    /// The conversation list hosted with the window roots' modifier, in an off-screen window.
    private func hostList(in dir: URL) -> (NSWindow, NSView, ZaloEngine) {
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        engine.conversationActions.hiddenKnown = true
        engine.conversations = (0..<6).map { summary("30001\($0)") }
        engine.rebuildConversationFlags()
        engine.rebuildConversationExtras()
        let shell = ShellModel()
        shell.destination = .inbox
        let view = NSHostingView(rootView: ConversationListColumn().olazAppearance(engine: engine, shell: shell)
            .frame(width: 360, height: 600))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 360, height: 600), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = view
        return (window, view, engine)
    }

    /// Text of the first conversation row is dark on light and light on dark.
    private func expectRowText(dark: Bool, in view: NSView, sourceLocation: SourceLocation = #_sourceLocation) throws {
        let table = try #require(tables(in: view).first, sourceLocation: sourceLocation)
        let cell = try #require(table.view(atColumn: 0, row: 0, makeIfNecessary: false), sourceLocation: sourceLocation)
        let brightness = textBrightness(of: cell, dark: dark)
        if dark {
            #expect(brightness > 0.7, "text stayed dark on the dark appearance", sourceLocation: sourceLocation)
        } else {
            #expect(brightness < 0.3, "text stayed light on the light appearance", sourceLocation: sourceLocation)
        }
    }

    private func tempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-appearance-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    /// macOS switching between light and dark (Olaz on "Theo hệ thống"): the rows already on screen recolor. They kept the
    /// old text color because the table compared the new environment with a kept copy that already read the new scheme.
    @Test func conversationListTextFollowsTheSystemAppearance() async throws {
        let dir = try tempDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let defaults = UserDefaults.standard
        let storedMode = defaults.string(forKey: "olaz.appearance")
        defaults.removeObject(forKey: "olaz.appearance")
        let app = NSApplication.shared
        let previous = app.appearance
        defer {
            app.appearance = previous
            if let storedMode { defaults.set(storedMode, forKey: "olaz.appearance") }
        }
        let (window, view, _) = hostList(in: dir)
        defer { window.close() }
        await settle(view)
        // What macOS would do; the root leaves `NSApp.appearance` alone on "Theo hệ thống".
        for dark in [false, true, false, true] {
            app.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            await settle(view)
            try expectRowText(dark: dark, in: view)
        }
    }

    /// Settings ▸ Giao diện: Sáng, Tối, then back to "Theo hệ thống", which follows macOS again.
    @Test func conversationListTextFollowsTheAppearanceSetting() async throws {
        let dir = try tempDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let defaults = UserDefaults.standard
        let storedMode = defaults.string(forKey: "olaz.appearance")
        let app = NSApplication.shared
        let previous = app.appearance
        defer {
            app.appearance = previous
            if let storedMode { defaults.set(storedMode, forKey: "olaz.appearance") } else { defaults.removeObject(forKey: "olaz.appearance") }
        }
        defaults.set(Appearance.light.rawValue, forKey: "olaz.appearance")
        let (window, view, _) = hostList(in: dir)
        defer { window.close() }
        await settle(view)
        try expectRowText(dark: false, in: view)
        defaults.set(Appearance.dark.rawValue, forKey: "olaz.appearance")
        await settle(view)
        #expect(app.appearance?.name == .darkAqua)
        try expectRowText(dark: true, in: view)
        defaults.set(Appearance.light.rawValue, forKey: "olaz.appearance")
        await settle(view)
        try expectRowText(dark: false, in: view)
        defaults.set(Appearance.system.rawValue, forKey: "olaz.appearance")
        await settle(view)
        #expect(app.appearance == nil)
        let systemIsDark = app.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        try expectRowText(dark: systemIsDark, in: view)
    }

    /// The message list recolors on a light/dark switch as well (incoming text bubbles: dark text on light gray, then light
    /// text on dark gray).
    @Test func messageListTextFollowsTheSystemAppearance() async throws {
        let dir = try tempDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let app = NSApplication.shared
        let previous = app.appearance
        defer { app.appearance = previous }
        let rows = (1...4).map { i in
            let m = ChatMessage(id: "m\(i)", conversationId: "c1", senderId: "u1", senderName: "Chị Tư", senderAvatar: nil,
                                isMine: false, kind: .text, text: "██████████ \(i)",
                                date: Date(timeIntervalSince1970: 1_700_000_000 + Double(i) * 60), status: .sent, quote: nil,
                                reactions: [], isE2EE: false)
            return ChatRow(id: m.id, kind: .message(m, first: true, last: true, status: false))
        }
        let list = ChatListView(conversationId: "c1", rows: rows, isGroup: false, newestId: rows.last?.id, highlightedId: nil,
                                loadingOlder: false, insets: EdgeInsets(), commands: ChatListCommands(),
                                onReply: { _ in }, onReact: { _, _ in }, onMetrics: { _ in })
            .environment(ZaloEngine(dataDirectory: dir, useKeychain: false))
            .environment(ShellModel())
        let view = NSHostingView(rootView: list.frame(width: 400, height: 500))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 400, height: 500), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = view
        defer { window.close() }
        await settle(view)
        var seen: [Bool: Double] = [:]
        for dark in [false, true, false, true] {
            app.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            await settle(view)
            let scroll = try #require(scrollViews(in: view).first)
            let rowsShown = scroll.documentView?.subviews.filter { $0.frame.intersects(scroll.documentVisibleRect) } ?? []
            #expect(!rowsShown.isEmpty)
            let brightness = rowsShown.map { textBrightness(of: $0, dark: dark) }.reduce(0, +) / Double(max(1, rowsShown.count))
            if let before = seen[!dark] {
                #expect(dark ? brightness > before + 0.3 : brightness < before - 0.3, "dark=\(dark) \(brightness) vs \(before)")
            }
            seen[dark] = brightness
        }
    }
}
