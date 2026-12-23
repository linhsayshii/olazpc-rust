import AppKit
import Testing
import UserNotifications
@testable import Olaz

@MainActor @Suite struct AppLockTests {
    private let suite = "olaz.tests.applock.\(UUID().uuidString)"
    private var defaults: UserDefaults { UserDefaults(suiteName: suite)! }
    private let t0 = Date(timeIntervalSince1970: 1_800_000_000)

    private func makeLock(code: String? = "1234") throws -> AppLock {
        let lock = AppLock(defaults: defaults)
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
        #expect(AppLock(defaults: defaults).blockedFor(now: t0 + 100) == 80)

        let second = t0 + 181
        #expect(lock.blockedFor(now: second) == nil)
        for _ in 1..<AppLock.maxAttempts { #expect(lock.unlock("0000", now: second) == .wrong) }
        #expect(lock.unlock("0000", now: second) == .lockedOut)
        #expect(lock.blockedFor(now: second) == 360)

        #expect(lock.unlock("1234", now: second + 361) == .ok)
        #expect(lock.lockout == AppLock.Lockout())
    }

    /// A new process, also one of a newer build, asks for the same code.
    @Test func theCodeSurvivesARelaunchUntilSignOut() throws {
        defer { done() }
        _ = try makeLock()
        let relaunched = AppLock(defaults: defaults)
        relaunched.lock()
        #expect(relaunched.unlock("4321") == .wrong)
        #expect(relaunched.isLocked)
        #expect(relaunched.unlock("1234") == .ok)
        relaunched.lock()
        relaunched.signOutStarted()
        relaunched.sessionEnded()
        #expect(!relaunched.isLocked && !relaunched.hasCode)
        #expect(!AppLock(defaults: defaults).hasCode)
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
        // On screen and with a toolbar, like the window the shell stays in: AppKit adds some of the frame's views only then.
        let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 900, height: 620),
                              styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.toolbarStyle = .unified
        window.toolbar = NSToolbar(identifier: "test")
        window.orderFront(nil)
        defer { window.orderOut(nil) }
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
        #expect(frameView.hitTest(NSPoint(x: 450, y: frameView.bounds.height - 20))?.isDescendant(of: cover) == true)
        #expect(lock.keepsShell)
        // A sheet would show what is under the cover: the shell goes, the cover stays.
        NotificationCenter.default.post(name: NSWindow.willBeginSheetNotification, object: window)
        #expect(!lock.keepsShell && cover.superview != nil)

        #expect(lock.unlock("1234") == .ok)
        #expect(await becomesTrue { !content.isHidden && cover.superview == nil })
        #expect(anchor.cover == nil)
    }

    private func becomesTrue(_ condition: () -> Bool) async -> Bool {
        for _ in 0..<300 where !condition() { try? await Task.sleep(for: .milliseconds(10)) }
        return condition()
    }

    @Test func aBannerOfALockedAppNamesNobody() {
        let content = NotificationPolicy.lockedContent(
            for: NativeNotificationRequest(title: "Lan", body: "Xin chào", tag: "200", silent: false, avatarURL: nil,
                                           senderId: "200", senderName: "Lan", isGroup: false), id: "n1")
        #expect(content.title == AppBrand.name)
        #expect(content.body == "Bạn có tin nhắn mới")
        #expect(content.subtitle.isEmpty && content.categoryIdentifier.isEmpty && content.attachments.isEmpty)
        #expect(content.userInfo["convId"] as? String == "200")
        #expect(content.sound != nil)
    }
}
