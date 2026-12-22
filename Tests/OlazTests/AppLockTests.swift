import Foundation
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
        #expect(!lock.coversShell)
        #expect(lock.unlock("1234") == .ok)
        #expect(!lock.isLocked)

        // The lock screen covers the shell while it is built or taken down.
        #expect(lock.coversShell)
        lock.lock(coveringShell: true)
        #expect(lock.isLocked && lock.coversShell)
        lock.uncoverShell()
        #expect(lock.isLocked)
        #expect(lock.unlock("1234") == .ok)
        lock.uncoverShell()
        #expect(!lock.coversShell)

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
        #expect(engine.unlockApp("0000") == .wrong)
        #expect(engine.openConversationId == nil)
        #expect(engine.unlockApp("1234") == .ok)
        #expect(engine.openConversationId == "200")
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
