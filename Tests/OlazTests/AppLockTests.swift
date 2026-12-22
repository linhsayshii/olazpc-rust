import AppKit
import Testing
import UserNotifications
@testable import Olaz

@MainActor @Suite struct AppLockTests {
    private let suite = "olaz.tests.applock.\(UUID().uuidString)"
    private var defaults: UserDefaults { UserDefaults(suiteName: suite)! }
    private let t0 = Date(timeIntervalSince1970: 1_800_000_000)

    private func makeLock(code: String? = "1234") throws -> AppLock {
        let lock = AppLock(useKeychain: false, defaults: defaults)
        if let code { try lock.setCode(code, uid: "me") }
        return lock
    }

    private func done() { defaults.removePersistentDomain(forName: suite) }

    @Test func locksOnlyWithACodeAndOpensWithTheRightOne() throws {
        defer { done() }
        let lock = try makeLock(code: nil)
        lock.lock()
        #expect(!lock.isLocked)

        try lock.setCode("1234", uid: "me")
        #expect(!lock.isLocked)
        lock.lock()
        #expect(lock.unlock("4321") == .wrong)
        #expect(lock.isLocked)
        #expect(lock.unlock("1234") == .ok)
        #expect(!lock.isLocked)

        #expect(lock.removeCode("0000") == .wrong)
        #expect(lock.hasCode)
        #expect(lock.removeCode("1234") == .ok)
        #expect(!lock.hasCode)
    }

    @Test func sixWrongCodesBlockForLongerEachTime() throws {
        defer { done() }
        let lock = try makeLock()
        lock.lock()
        for _ in 1..<AppLock.maxAttempts { #expect(lock.unlock("0000", now: t0) == .wrong) }
        #expect(lock.unlock("0000", now: t0) == .lockedOut)
        // Not even the right code while blocked, nor after quitting and reopening.
        #expect(lock.unlock("1234", now: t0 + 179) == .lockedOut)
        #expect(AppLock(useKeychain: false, defaults: defaults).blockedFor(now: t0 + 100) == 80)

        let second = t0 + 181
        #expect(lock.blockedFor(now: second) == nil)
        for _ in 1..<AppLock.maxAttempts { #expect(lock.unlock("0000", now: second) == .wrong) }
        #expect(lock.unlock("0000", now: second) == .lockedOut)
        #expect(lock.blockedFor(now: second) == 360)

        #expect(lock.unlock("1234", now: second + 361) == .ok)
        #expect(lock.lockout == AppLock.Lockout())
    }

    /// The marker says "locked" but the code cannot be read (here: a new process without the Keychain): it stays closed.
    @Test func anUnreadableCodeKeepsTheLockClosedUntilSignOut() throws {
        defer { done() }
        _ = try makeLock()
        let relaunched = AppLock(useKeychain: false, defaults: defaults)
        relaunched.lock()
        #expect(relaunched.unlock("1234") == .unreadable)
        #expect(relaunched.isLocked)
        relaunched.signOutStarted()
        relaunched.sessionEnded()
        #expect(!relaunched.isLocked && !relaunched.hasCode)
    }

    @Test func theCodeGoesWithSignOutOrAnotherAccountNotWithAnExpiredSession() throws {
        defer { done() }
        let lock = try makeLock()
        lock.sessionEnded()
        lock.signedIn(uid: "me")
        #expect(lock.hasCode)
        lock.signedIn(uid: "someone else")
        #expect(!lock.hasCode)

        try lock.setCode("1234", uid: "me")
        lock.signOutStarted()
        #expect(lock.hasCode)
        lock.sessionEnded()
        #expect(!lock.hasCode)
    }

    @Test func lockingClosesTheChatAndUnlockingReopensIt() throws {
        defer { done() }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let engine = ZaloEngine(dataDirectory: folder, useKeychain: false, userDefaultsSuiteName: suite)
        engine.conversationActions.hiddenKnown = true
        engine.openConversationId = "200"
        engine.lockApp()
        #expect(engine.openConversationId == "200")  // no code yet

        try engine.appLock.setCode("1234", uid: "me")
        engine.lockApp()
        #expect(engine.appLock.isLocked)
        #expect(engine.openConversationId == nil)
        // The shell may still be there and ask for a chat (a clicked banner).
        engine.openConversation("300")
        #expect(engine.openConversationId == nil)
        #expect(engine.unlockApp("0000") == .wrong)
        #expect(engine.openConversationId == nil)
        #expect(engine.unlockApp("1234") == .ok)
        #expect(engine.openConversationId == "200")
    }

    @Test func theLockScreenHidesTheWindowAndGivesItBack() async throws {
        defer { done() }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let engine = ZaloEngine(dataDirectory: folder, useKeychain: false, userDefaultsSuiteName: suite)
        let lock = engine.appLock
        try lock.setCode("1234", uid: "me")
        engine.applySessionMirror(phase: .ready, profile: .init(userId: "me", displayName: "Bạn", avatar: nil, phone: nil),
                                  signOutNotice: nil, selfConversationId: nil, clientVersion: nil)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 620), styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let content = try #require(window.contentView)
        let anchor = AppLockAnchor(engine: engine, shell: ShellModel())
        content.addSubview(anchor)
        #expect(anchor.cover == nil)

        lock.lock(keepingShell: true)
        #expect(await becomesTrue { content.isHidden })
        let cover = try #require(anchor.cover)
        let frameView = try #require(content.superview)
        #expect(cover.superview === frameView && !cover.isHidden)
        #expect(frameView.subviews.allSatisfy { $0 === cover || $0.isHidden })
        #expect(lock.keepsShell)
        // A sheet would show what is under the cover: the shell goes, the cover stays.
        NotificationCenter.default.post(name: NSWindow.willBeginSheetNotification, object: window)
        #expect(!lock.keepsShell && cover.superview != nil)

        #expect(lock.unlock("1234") == .ok)
        #expect(await becomesTrue { !content.isHidden && cover.superview == nil })
        #expect(anchor.cover == nil)
    }

    /// TEMPORARY: what macOS 26 does with the frame view's subviews. Removed before merging.
    @Test func diagnoseFrameView() async throws {
        defer { done() }
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let engine = ZaloEngine(dataDirectory: folder, useKeychain: false, userDefaultsSuiteName: suite)
        try engine.appLock.setCode("1234", uid: "me")
        engine.applySessionMirror(phase: .ready, profile: .init(userId: "me", displayName: "Bạn", avatar: nil, phone: nil),
                                  signOutNotice: nil, selfConversationId: nil, clientVersion: nil)
        let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 900, height: 620),
                              styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.toolbarStyle = .unified
        window.toolbar = NSToolbar(identifier: "diag")
        let content = try #require(window.contentView)
        let frameView = try #require(content.superview)
        window.orderFront(nil)
        let anchor = AppLockAnchor(engine: engine, shell: ShellModel())
        content.addSubview(anchor)
        func name(_ view: NSView?) -> String { view.map { NSStringFromClass(type(of: $0)) } ?? "nil" }
        func dump(_ label: String) {
            print("DIAG \(label)")
            for view in frameView.subviews {
                print("DIAG   \(name(view)) hidden=\(view.isHidden) alpha=\(view.alphaValue) z=\(view.layer?.zPosition ?? -1) frame=\(view.frame) subviews=\(view.subviews.map { name($0) + ($0.isHidden ? "(h)" : "") })")
            }
            for (what, point) in [("center", NSPoint(x: 450, y: 310)), ("toolbar", NSPoint(x: 450, y: frameView.bounds.height - 20)), ("close", NSPoint(x: 19, y: frameView.bounds.height - 20))] {
                var chain: [String] = []
                var view = frameView.hitTest(point)
                while let next = view, next !== frameView { chain.append(name(next)); view = next.superview }
                print("DIAG   hit \(what): \(chain.prefix(4)) … under \(chain.last ?? "frame view")")
            }
        }
        func wait(_ ms: Int) async { try? await Task.sleep(for: .milliseconds(ms)) }
        dump("before")
        engine.appLock.lock(keepingShell: true)
        dump("just locked")
        await wait(100); dump("fading")
        #expect(await becomesTrue { content.isHidden })
        dump("hidden")
        await wait(300); dump("hidden + 300 ms")
        let cover = try #require(anchor.cover)
        for view in frameView.subviews where view !== cover && !view.isHidden { view.isHidden = true }
        dump("hidden again"); await wait(300); dump("hidden again + 300 ms")
        frameView.addSubview(cover, positioned: .above, relativeTo: nil)
        dump("raised"); await wait(300); dump("raised + 300 ms")
        for view in frameView.subviews where view !== cover { view.subviews.forEach { $0.isHidden = true } }
        dump("children hidden"); await wait(300); dump("children hidden + 300 ms")
        window.orderOut(nil)
    }

    private func becomesTrue(_ condition: () -> Bool) async -> Bool {
        for _ in 0..<300 where !condition() { try? await Task.sleep(for: .milliseconds(10)) }
        return condition()
    }

    @Test func aBannerOfALockedAppNamesNobody() {
        let content = NotificationPolicy.lockedContent(
            for: NativeNotificationRequest(title: "Lan", body: "Xin chào", tag: "200", silent: false, icon: nil,
                                           senderId: "200", senderName: "Lan", isGroup: false), id: "n1")
        #expect(content.title == AppBrand.name)
        #expect(content.body == "Bạn có tin nhắn mới")
        #expect(content.subtitle.isEmpty && content.categoryIdentifier.isEmpty && content.attachments.isEmpty)
        #expect(content.userInfo["convId"] as? String == "200")
        #expect(content.sound != nil)
    }
}
