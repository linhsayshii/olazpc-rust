import CommonCrypto
import Foundation
import Observation

/// "Khóa màn hình" (official Settings ▸ Bảo mật and ⌘L): a 4-digit code, kept on this Mac only (`pin-vault` scope
/// `app-lock`, mode `local`), covers the window until it is typed. It locks on every launch while a code is set, never on
/// idle. The code is stored as salted PBKDF2 in the Keychain. It hides the app, it does not encrypt the local database.
@MainActor @Observable
final class AppLock {
    enum Verdict: Equatable { case ok, wrong, lockedOut, unreadable }

    /// Official `pin-vault` lockout: the 6th wrong code blocks for 3 minutes, the next block for 6, then 9…
    struct Lockout: Codable, Equatable {
        var attempts = 0
        var until: Date?
        var multiplier = 1
    }

    private struct Credential: Codable {
        var uid: String
        var salt: Data
        var hash: Data
        var iterations: Int
    }

    static let maxAttempts = 6
    static let lockoutBase: TimeInterval = 180
    static let enabledKey = "olaz.appLock.enabled"
    static let lockoutKey = "olaz.appLock.lockout"
    private static let account = "applock"
    private static let iterations = 210_000

    private(set) var hasCode: Bool
    private(set) var isLocked = false
    /// The shell stays in the window, hidden under the lock screen (`AppLockCover`): building it again takes almost half a second.
    private(set) var keepsShell = false
    /// Unlike the official client this survives a restart: quitting must not give six new tries.
    private(set) var lockout: Lockout {
        didSet { defaults.set(try? JSONEncoder().encode(lockout), forKey: Self.lockoutKey) }
    }

    @ObservationIgnored private let defaults: UserDefaults
    /// Stands in for the Keychain where it may not be used (tests).
    @ObservationIgnored private var memory: Data?
    @ObservationIgnored private let useKeychain: Bool
    /// The user chose "Đăng xuất": the code goes once the session is really gone.
    @ObservationIgnored private var signOutRequested = false
    /// The chat that was open when the lock closed it.
    @ObservationIgnored var conversationToReopen: String?

    init(useKeychain: Bool, defaults: UserDefaults) {
        self.useKeychain = useKeychain
        self.defaults = defaults
        hasCode = defaults.bool(forKey: Self.enabledKey)
        lockout = defaults.data(forKey: Self.lockoutKey).flatMap { try? JSONDecoder().decode(Lockout.self, from: $0) } ?? Lockout()
    }

    /// Posted when the app locks, for what goes on without being seen (a playing voice message).
    static let didLock = Notification.Name("olaz.appLock.didLock")

    func lock(keepingShell: Bool = false) {
        guard hasCode else { return }
        isLocked = true
        keepsShell = keepingShell
        NotificationCenter.default.post(name: Self.didLock, object: nil)
    }

    /// The shell can no longer stay hidden under the lock screen: it is taken down instead.
    func dropShell() {
        if isLocked { keepsShell = false }
    }

    func unlock(_ code: String, now: Date = .now) -> Verdict {
        let verdict = verify(code, now: now)
        if verdict == .ok { isLocked = false }
        return verdict
    }

    func setCode(_ code: String, uid: String) throws {
        let salt = Data((0..<16).map { _ in UInt8.random(in: .min ... .max) })
        let credential = Credential(uid: uid, salt: salt, hash: Self.derive(code, salt: salt, iterations: Self.iterations),
                                    iterations: Self.iterations)
        let data = try JSONEncoder().encode(credential)
        if useKeychain { try Keychain.write(account: Self.account, data: data) } else { memory = data }
        lockout = Lockout()
        defaults.set(true, forKey: Self.enabledKey)
        hasCode = true
    }

    /// Removing the code asks for it first.
    func removeCode(_ code: String, now: Date = .now) -> Verdict {
        let verdict = verify(code, now: now)
        if verdict == .ok { clear() }
        return verdict
    }

    /// How long codes are refused, nil when one may be typed.
    func blockedFor(now: Date = .now) -> TimeInterval? {
        lockout.until.map { $0.timeIntervalSince(now) }.flatMap { $0 > 0 ? $0 : nil }
    }

    // MARK: Session

    func signOutStarted() { signOutRequested = true }

    /// The QR screen shows. After "Đăng xuất" the code is forgotten, the way out for someone who forgot it (signing in
    /// again takes the phone). A session that merely expired keeps it.
    func sessionEnded() {
        if signOutRequested { clear() }
    }

    /// The code belongs to the account that set it.
    func signedIn(uid: String) {
        guard hasCode, let credential = storedCredential(), credential.uid != uid else { return }
        clear()
    }

    // MARK: Internals

    private func verify(_ code: String, now: Date) -> Verdict {
        if blockedFor(now: now) != nil { return .lockedOut }
        guard let credential = storedCredential() else { return .unreadable }
        var next = lockout
        if next.until != nil { next = Lockout(multiplier: next.multiplier + 1) }
        if Self.derive(code, salt: credential.salt, iterations: credential.iterations) == credential.hash {
            lockout = Lockout()
            return .ok
        }
        next.attempts += 1
        if next.attempts >= Self.maxAttempts { next.until = now.addingTimeInterval(Self.lockoutBase * Double(next.multiplier)) }
        lockout = next
        return next.until == nil ? .wrong : .lockedOut
    }

    /// nil when the Keychain refuses or holds nothing: the lock then stays closed and only "Đăng xuất" leads out.
    private func storedCredential() -> Credential? {
        var data = memory
        if useKeychain {
            switch Keychain.read(account: Self.account) {
            case .found(let found): data = found
            case .notFound: EngineLog.shared.write("app lock: no code in the Keychain")
            case .failed(let status): EngineLog.shared.write("app lock: Keychain read failed (\(status))")
            }
        }
        return data.flatMap { try? JSONDecoder().decode(Credential.self, from: $0) }
    }

    private func clear() {
        if useKeychain { Keychain.delete(account: Self.account) } else { memory = nil }
        defaults.removeObject(forKey: Self.enabledKey)
        lockout = Lockout()
        hasCode = false
        isLocked = false
        signOutRequested = false
        conversationToReopen = nil
    }

    private static func derive(_ code: String, salt: Data, iterations: Int) -> Data {
        var out = [UInt8](repeating: 0, count: 32)
        let status = CCKeyDerivationPBKDF(CCPBKDFAlgorithm(kCCPBKDF2), code, code.utf8.count, [UInt8](salt), salt.count,
                                          CCPseudoRandomAlgorithm(kCCPRFHmacAlgSHA256), UInt32(iterations), &out, 32)
        precondition(status == kCCSuccess, "PBKDF2 failed (\(status))")
        return Data(out)
    }
}

extension ZaloEngine {
    /// Locks and closes the open chat: the core neither counts nor announces messages of an open one.
    func lockApp(keepingShell: Bool = false) {
        guard appLock.hasCode, !appLock.isLocked else { return }
        appLock.lock(keepingShell: keepingShell)
        appLock.conversationToReopen = openConversationId
        if openConversationId != nil { closeConversation() }
    }

    func unlockApp(_ code: String) -> AppLock.Verdict {
        let verdict = appLock.unlock(code)
        if verdict == .ok, let id = appLock.conversationToReopen {
            appLock.conversationToReopen = nil
            if conversationActions.hiddenKnown, !isConversationLocked(id) { openConversation(id) }
        }
        return verdict
    }
}
