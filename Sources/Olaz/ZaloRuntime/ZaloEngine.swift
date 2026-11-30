import AppKit
import Foundation
import Observation
import OlazCore
import os

private let engineLog = Logger(subsystem: "app.olaz", category: "engine")

/// Pure Swift Native Protocol Engine for Olaz (`URLSession` + `URLSessionWebSocketTask` `zpw_ws` +
/// `SQLite3` + `CryptoKit`/`CommonCrypto`). Zero `WKWebView`, zero Node, zero idle helpers.
@MainActor
@Observable
final class ZaloEngine {
    enum Phase: Equatable {
        case starting
        case preparing(RuntimeSetup)
        case login(LoginState)
        case signingIn
        case ready
    }

    struct RuntimeSetup: Equatable {
        var step: ZaloRuntimeInstaller.Step = .looking
        var failure: String?
    }

    struct LoginState: Equatable {
        enum Step: Equatable {
            case generating
            case waitingScan
            case waitingConfirm(name: String, avatar: URL?)
            case expired
            case failed(String)
        }
        var step: Step = .generating
        var qrPNG: Data?
    }

    struct Profile: Equatable {
        var userId: String
        var displayName: String
        var avatar: URL?
        var phone: String?
    }

    struct ConversationSummary: Identifiable, Equatable {
        struct Preview: Equatable {
            var text: String
            var date: Date?
            var fromMe: Bool
        }
        var id: String
        var isGroup: Bool
        var name: String
        var avatar: URL?
        var pinned: Bool
        var members: Int
        var unread: Int
        var preview: Preview?

        var displayName: String { name.isEmpty ? (isGroup ? "Nhóm" : "Người dùng Zalo") : name }
    }

    private(set) var phase: Phase = .starting
    var conversations: [ConversationSummary] = [] {
        didSet {
            conversationFallbackById = nil
            if !isApplyingCoreMirror {
                coreLifecycle.core?.syncConversationsSnapshot(list: conversations.map(\.coreRecord))
            }
        }
    }
    private(set) var profile: Profile?
    static var nativeClientVersion: String { "\(ZaloDomains.zpwVer) (Native)" }
    static let attestWarningText = "Zalo đã bật xác thực ứng dụng cho tài khoản hoặc phiên bản này. Olaz có thể không đăng nhập được nữa."

    private(set) var signOutNotice: String?
    private(set) var attestEnforced = false
    private(set) var clientVersion: String? = ZaloEngine.nativeClientVersion
    private(set) var recentLog: [String] = []

    var openConversationId: String? {
        didSet {
            if !isApplyingCoreMirror {
                coreLifecycle.core?.setOpenConversation(id: openConversationId)
            }
        }
    }
    var failedDrafts = FailedDraftStore()
    @ObservationIgnored internal var isSuppressingDirectMessageSync = false
    var messages: [String: [ChatMessage]] = [:] {
        didSet {
            messageSignal.changed(from: oldValue, to: messages)
            syncDirectMessageChangesToCore(from: oldValue, to: messages)
        }
    }
    /// Accounts I blocked (messages and calls), from `/api/friend/blocklistv2`; nil until loaded.
    var blockedUsers: [BlockedUser]? {
        didSet { pushCoreBlockedUsersIfRunning() }
    }
    /// "Tin nhắn tự xóa" per conversation (ms); nil until loaded.
    var autoDelete: [String: Int64]? {
        didSet { syncAutoDeleteToCore(from: oldValue, to: autoDelete) }
    }
    /// Account privacy settings (Cài đặt ▸ Quyền riêng tư); nil until loaded.
    var privacy: [PrivacyKey: Bool]?
    /// "Tin nhắn nhanh"; nil until loaded.
    var quickMessages: [QuickMessage]?
    var hasMoreHistory: [String: Bool] = [:] {
        didSet { hasMoreSignal.changed(from: oldValue, to: hasMoreHistory) }
    }
    var historyTicks: [String: Int] = [:]
    var typing: [String: TypingStatus] = [:] {
        didSet { typingSignal.changed(from: oldValue, to: typing) }
    }
    // Per-conversation observation of the three dictionaries above (see `KeyedSignal`). Views read them through
    // `messages(in:)`, `hasMoreHistory(in:)` and `typingName(in:)` so a change in one chat does not re-render another.
    @ObservationIgnored let messageSignal = KeyedSignal()
    @ObservationIgnored let hasMoreSignal = KeyedSignal()
    @ObservationIgnored let typingSignal = KeyedSignal()
    var transfer: MessageTransferState?
    var canStartTransfer = false
    var transferStartBlockedReason: String?

    var selfConversationId: String?
    @ObservationIgnored internal var lastMirroredGroupNavigationRequest: String?
    var navigationRequest: String? {
        didSet {
            if !isApplyingCoreMirror, navigationRequest == nil, lastMirroredGroupNavigationRequest != nil {
                lastMirroredGroupNavigationRequest = nil
                coreLifecycle.core?.clearGroupNavigationRequest()
            }
        }
    }
    var conversationExtras = ConversationExtras()
    var conversationActions = ConversationActionsState()
    let conversationUI = ConversationActionUI()
    var conversationPrompt: ConversationPrompt? {
        didSet {
            if !isApplyingCoreMirror {
                if let core = coreLifecycle.core {
                    core.setConversationPrompt(prompt: conversationPrompt?.coreRecord)
                } else if let offline = offlineConvCore {
                    _ = offline.setConversationPrompt(prompt: conversationPrompt?.coreRecord)
                }
            }
        }
    }
    var contacts = ContactsState() {
        didSet {
            friendsById = nil
            groupsById = nil
            pushCoreIdentitiesIfRunning()
            pushCoreContactsIfRunning()
        }
    }
    /// Monotonic counter bumped whenever `@ObservationIgnored` identity caches (`cachedAliases`,
    /// `cachedProfiles`, `cachedGroups`, `cachedFriendGlobalIds`) mutate so `@Observable` views reading
    /// `lookupPersonInfo` / `mentionDisplayName` / `lookupConversationIdentity` re-evaluate without FFI hops.
    internal var identityCacheVersion: UInt64 = 0
    var notificationSettings = NotificationSettingsState()
    var cloud = CloudState()
    var call = CallState()
    var polls = PollStore()
    var composerConfirm: ComposerConfirm?
    @ObservationIgnored internal var queuedComposerConfirms: [ComposerConfirm] = []

    var forwardRequest: ForwardRequest?
    /// "Chọn nhiều tin nhắn" in progress (one conversation at a time).
    var messageSelection: MessageSelection?
    var messageConfirm: MessageActionConfirm?
    @ObservationIgnored internal var mirroredMessageConfirmCoreId: UInt64?
    var deleteUndo: DeleteUndo?
    var pins: [String: PinnedList] = [:] { didSet { pushAllCorePinsIfRunning() } }
    @ObservationIgnored internal var messageActionsBusy: Set<String> = []

    @ObservationIgnored internal let mediaHostIO = MediaHostIOState()
    @ObservationIgnored internal let sessionClient: ZaloSessionClient
    @ObservationIgnored internal let webSocket = ZaloWebSocket()
    @ObservationIgnored internal let dataDirectory: URL
    @ObservationIgnored internal let userDefaults: UserDefaults
    @ObservationIgnored internal var sqliteStore: ZaloSQLiteStore? {
        didSet {
            if let core = coreLifecycle.core {
                if let store = sqliteStore {
                    core.attachStore(store: store.coreStoreHandle)
                } else {
                    core.detachStore()
                }
            }
        }
    }
    @ObservationIgnored internal var callBridge: CallBridge?

    @ObservationIgnored private var started = false
    internal var isEngineStarted: Bool { started }
    @ObservationIgnored internal let coreLifecycle = CoreEngineLifecycle()
    @ObservationIgnored internal var coreInitTask: Task<CoreEngine?, Never>?
    @ObservationIgnored internal var pendingCoreCommands: [PendingCoreCommand] = []
    @ObservationIgnored internal var appliedMirrorVersion: UInt64 = 0
    @ObservationIgnored internal var isApplyingCoreMirror = false
    @ObservationIgnored internal var lastPushedIdentityKey: IdentityPushKey?
    @ObservationIgnored internal var onCoreUpdateIdentities: (() -> Void)?
    @ObservationIgnored internal var offlineConvCore: CoreOfflineConversations?
    @ObservationIgnored internal var mirrorVersionWaiters: [(target: UInt64, continuation: CheckedContinuation<Void, Never>)] = []
    @ObservationIgnored internal var cachedQRPayload: String?
    @ObservationIgnored internal var cachedQRPNG: Data?
    @ObservationIgnored private let u4HostTraceActive = OSAllocatedUnfairLock<Bool>(initialState: false)
    nonisolated internal var hasU4HostTrace: Bool {
        u4HostTraceActive.withLock { $0 }
    }
    @ObservationIgnored internal var hostTrace: ((String, [String: Any]) -> Bool)? {
        didSet {
            let active = (hostTrace != nil) && traceU4HostEnabled
            u4HostTraceActive.withLock { $0 = active }
        }
    }
    @ObservationIgnored internal var sendE2EETextHostHandler: (([String: Any]) async throws -> SendMessageResult)?
    @ObservationIgnored internal var sendE2EEStickerHostHandler: (([String: Any]) async throws -> SendMessageResult?)?
    @ObservationIgnored internal var resolveMediaHostHandler: (([String: Any]) async -> MediaResolution)?
    @ObservationIgnored internal var resolveFileHostHandler: (([String: Any]) async -> FileResolution)?
    @ObservationIgnored internal var fetchMediaDataHostHandler: (([String: Any]) async -> Data?)?
    @ObservationIgnored internal var sendMediaHostHandler: (([String: Any]) async -> ComposerOutcome)?
    @ObservationIgnored internal var sendFilesHostHandler: (([String: Any]) async -> ComposerOutcome)?
    @ObservationIgnored internal var forwardTempPhotoURL: (() -> URL)?
    @ObservationIgnored internal var sendE2EEContactCardHostHandler: (([String: Any]) async throws -> SendMessageResult)?
    @ObservationIgnored internal var readOutgoingFileHostHandler: (([String: Any]) async -> OutgoingFileProbeResult)?
    @ObservationIgnored internal var imageDimensionsHostHandler: (([String: Any]) async -> (width: Int, height: Int))?
    @ObservationIgnored internal var videoMetadataHostHandler: (([String: Any]) async -> VideoMetadata)?
    @ObservationIgnored internal var uploadPhotoHostHandler: (([String: Any]) async throws -> UploadedMediaResult)?
    @ObservationIgnored internal var uploadVideoHostHandler: (([String: Any]) async throws -> UploadedVideoResult)?
    @ObservationIgnored internal var uploadFileHostHandler: (([String: Any]) async throws -> UploadedMediaResult)?
    @ObservationIgnored internal var mediaCacheLookupHostHandler: (([String: Any]) async -> URL?)?
    @ObservationIgnored internal var videoPosterHostHandler: (([String: Any]) async -> URL?)?
    @ObservationIgnored internal var allowedLocalFileHostHandler: (([String: Any]) async -> Bool)?
    @ObservationIgnored internal var mediaLoaderFetchHostHandler: (([String: Any]) async throws -> MediaLoaderFetchResult)?
    @ObservationIgnored internal var stageFileHostHandler: ((URL, String, String?) async -> URL?)?
    @ObservationIgnored internal var simulateSharedMediaStoreErrorOnce: Bool = false
    @ObservationIgnored internal var traceU4HostEnabled: Bool = false {
        didSet {
            let active = (hostTrace != nil) && traceU4HostEnabled
            u4HostTraceActive.withLock { $0 = active }
        }
    }
    @ObservationIgnored internal var traceNotifyHostEnabled: Bool = false
    @ObservationIgnored internal var optimisticMessageOverlays: [OptimisticMessageOverlay] = []
    @ObservationIgnored internal var optimisticOverlayFenceTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored internal var lastOptimisticDeletedMessages: [String: [ChatMessage]] = [:]
    @ObservationIgnored internal var stateTrace: (() -> Void)?
    @ObservationIgnored private let transportSettleTraceActive = OSAllocatedUnfairLock<Bool>(initialState: false)
    nonisolated internal var hasTransportSettleTrace: Bool {
        transportSettleTraceActive.withLock { $0 }
    }
    @ObservationIgnored internal var transportSettleTrace: (() -> Void)? {
        didSet {
            let active = transportSettleTrace != nil
            transportSettleTraceActive.withLock { $0 = active }
        }
    }
    @ObservationIgnored internal var nowMs: () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) }
    @ObservationIgnored internal var randomTag4: () -> String = { String(UUID().uuidString.prefix(4)) }
    @ObservationIgnored internal var recordedQRPayload: String?
    @ObservationIgnored internal var recordedSessionPrefs: [String: String] = [:]
    @ObservationIgnored internal var pendingCleanupTask: Task<Void, Never>?
    @ObservationIgnored internal var bootTask: Task<Void, Never>?
    @ObservationIgnored internal var qrTask: Task<Void, Never>?
    @ObservationIgnored internal var transferTask: Task<Void, Never>?
    @ObservationIgnored internal var openConversationTask: Task<Void, Never>?
    @ObservationIgnored internal var loadOlderTask: Task<Void, Never>?
    @ObservationIgnored internal var persistConversationsTask: Task<Void, Never>?
    @ObservationIgnored internal var notifyTypingTask: Task<Void, Never>?
    @ObservationIgnored internal var markReadTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored internal var deleteUndoTimerTask: Task<Void, Never>?
    @ObservationIgnored internal var messageActionTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored internal var contactsTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored internal var pollRefreshTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored internal var cloudRefreshTask: Task<Void, Never>?
    @ObservationIgnored internal var notificationTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored internal var pollDebounceSleep: (@MainActor (Int) async -> Bool)?
    @ObservationIgnored internal var localPollSyncEpoch: UInt64 = 0
    @ObservationIgnored internal var notifyBannerHook: ((NotifyBannerRecord) -> Void)?
    @ObservationIgnored internal var requestNotifAuthHostHandler: (@MainActor () async -> NotificationSettingsState.Authorization)?
    @ObservationIgnored internal var notificationCalendar: Calendar = .current
    @ObservationIgnored internal var reminderWatchSleep: (@MainActor (Double) async -> Bool)?
    @ObservationIgnored internal var reminderWatchTimerTasks: [UInt64: Task<Void, Never>] = [:]
    @ObservationIgnored internal var composerConfirmTask: Task<Void, Never>?
    @ObservationIgnored internal var composerConfirmSleep: (@MainActor (Int) async -> Bool)?
    @ObservationIgnored internal var activeSendTask: Task<Bool, Never>?
    @ObservationIgnored internal var batchImportTask: Task<Void, Never>?
    @ObservationIgnored internal var activeSyncBatchTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored internal var lastSyncConvFlushAt: Date = .distantPast
    @ObservationIgnored internal var phoneSyncConvTimestamps: [String: UInt64] = [:]
    @ObservationIgnored internal var syncAttemptedProfileUids: Set<String> = []
    @ObservationIgnored internal var syncStage2Progress = SyncStage2ProgressState()
    @ObservationIgnored internal var syncInitialEmptyDB = false
    /// Shape-only msgType / attach statistics of the running phone sync (engine.log at stage-2 end).
    @ObservationIgnored internal var syncShapeStats = SyncShapeStats()
    @ObservationIgnored internal let phoneSync = ZaloPhoneSyncCoordinator()
    @ObservationIgnored internal let e2eeManager: ZaloE2EEManager
    @ObservationIgnored internal var isTransferHidden = false
    @ObservationIgnored internal var phoneSyncStatusSignal: ZaloMobileSyncEvent?
    @ObservationIgnored internal var pollState = ZaloPollState()
    @ObservationIgnored internal var typingResetTasks: [String: Task<Void, Never>] = [:]
    @ObservationIgnored internal var pendingDeletedMessages: [String: [ChatMessage]] = [:]
    internal struct PendingLocalReaction {
        let id: UUID
        let convId: String
        let msgId: String
        let cliMsgId: String
        let rType: String
        var reactClientId: String
        let createdAt: Date
    }
    @ObservationIgnored internal var pendingLocalReactions: [PendingLocalReaction] = []
    @ObservationIgnored internal var seenReactionEventIds: Set<String> = []
    @ObservationIgnored internal var seenReactionEventOrder: [String] = []
    @ObservationIgnored internal var reactionBusyKeys: Set<String> = []
    @ObservationIgnored internal var groupMemberCache: [String: [MentionCandidate]] = [:] { didSet { pushCoreGroupsIfRunning() } }
    @ObservationIgnored internal var cachedSentRequestsRaw: [[String: Any]] = []
    @ObservationIgnored internal var cachedReceivedRequestsRaw: [[String: Any]] = []
    @ObservationIgnored internal var cachedGroupDetails: [String: [String: Any]] = [:] { didSet { pushCoreGroupsIfRunning() } }
    @ObservationIgnored internal var cachedFriendGlobalIds: [String: String] = [:] {
        didSet {
            friendUidByGlobalId = nil
            identityCacheVersion &+= 1
            pushCoreIdentitiesIfRunning()
        }
    }
    /// `cachedFriendGlobalIds` reversed (global id → uid), built on first use in deterministic key order.
    @ObservationIgnored private var friendUidByGlobalId: [String: String]?
    /// O(1) local mirror indexes rebuilt lazily when `contacts` or `conversations` mutate (U9).
    @ObservationIgnored private var friendsById: [String: ContactsState.Friend]?
    @ObservationIgnored private var groupsById: [String: ContactsState.Group]?
    @ObservationIgnored private var conversationFallbackById: [String: (name: String, avatar: String)]?
    @ObservationIgnored internal var cachedPinnedIds: Set<String> = []
    @ObservationIgnored internal var cachedArchivedIds: Set<String> = []
    @ObservationIgnored internal var cachedStarredIds: Set<String> = []
    @ObservationIgnored internal var cachedUnreadMarks: Set<String> = []
    @ObservationIgnored internal var cachedAliases: [String: String] = [:] {
        didSet {
            identityCacheVersion &+= 1
            pushCoreIdentitiesIfRunning()
        }
    }
    @ObservationIgnored internal var cachedProfiles: [String: ZaloWebKitMigrator.CachedProfile] = [:] {
        didSet {
            identityCacheVersion &+= 1
            pushCoreIdentitiesIfRunning()
        }
    }
    @ObservationIgnored internal var cachedGroups: [String: ZaloWebKitMigrator.CachedGroup] = [:] {
        didSet {
            identityCacheVersion &+= 1
            pushCoreIdentitiesIfRunning()
        }
    }
    @ObservationIgnored internal var cachedActivityRanks: [String: Int64] = [:] { didSet { pushCoreIdentitiesIfRunning() } }
    /// Per-conversation result of the launch preload probe (see `ZaloEngine+HistoryFreshness.swift`).
    @ObservationIgnored internal var historyFreshness: [String: HistoryFreshness] = [:] { didSet { pushCoreHistoryFreshnessIfRunning() } }
    @ObservationIgnored internal var historyFullRefreshDue = false
    @ObservationIgnored internal var cachedBoardRawTopics: [String: (version: Int64, topics: [String: [String: Any]])] = [:]

    @ObservationIgnored internal var webkitMigrateTask: Task<Void, Never>?
    @ObservationIgnored internal var e2eePrepareTask: Task<Void, Never>?

    /// Kept for menu toggle binding compatibility; native engine has no hidden WebKit window.
    var isDebugRendererVisible = false
    /// Remembers user-saved `~/Downloads` destinations keyed by message/file key so file cards reflect saved state across scroll.
    var downloadedFilePaths: [String: URL] = [:] {
        didSet {
            if !isApplyingCoreMirror, let core = coreLifecycle.core {
                let entries = downloadedFilePaths.keys.sorted().compactMap { key -> DownloadedFilePathEntryRecord? in
                    guard let url = downloadedFilePaths[key] else { return nil }
                    return DownloadedFilePathEntryRecord(key: key, path: url.path)
                }
                core.seedDownloadedFilePaths(entries: entries)
            }
        }
    }

    /// Strictly side-effect-free initializer so unit tests and previews instantiate safely.
    init(
        dataDirectory: URL = ZaloPlatform.defaultUserData,
        useKeychain: Bool = true,
        domains: ZaloDomains = ZaloDomains(),
        userDefaultsSuiteName: String? = nil,
        cookieStorage: HTTPCookieStorage = .shared
    ) {
        let resolvedDefaults = userDefaultsSuiteName.flatMap { UserDefaults(suiteName: $0) } ?? .standard
        self.dataDirectory = dataDirectory
        self.userDefaults = resolvedDefaults
        self.e2eeManager = ZaloE2EEManager(mode: E2EERustMode.resolve(defaults: resolvedDefaults))
        self.sessionClient = ZaloSessionClient(
            dataDirectory: dataDirectory,
            useKeychain: useKeychain,
            domains: domains,
            userDefaultsSuiteName: userDefaultsSuiteName,
            cookieStorage: cookieStorage
        )
        self.notificationSettings.showsPreview = resolvedDefaults.object(forKey: NotificationSettingsState.previewDefaultsKey) as? Bool ?? true
        self.conversationUI.onRelock = { [weak self] in
            self?.coreLifecycle.core?.relockHidden()
        }
        self.conversationUI.onDropUnlock = { [weak self] in
            self?.coreLifecycle.core?.dropHiddenUnlock()
        }
        self.conversationUI.onShowToast = { [weak self] kind, text in
            guard let self, let core = self.coreLifecycle.core else { return false }
            let result: ConversationActionResult
            switch kind {
            case .success: result = ConversationActionResult(ok: true, text: text)
            case .neutral: result = ConversationActionResult(ok: true, text: text, neutral: true)
            case .failure: result = ConversationActionResult(ok: false, text: text)
            }
            core.reportConversationActionResult(result: result.coreRecord)
            return true
        }
    }

    deinit {
        mediaHostIO.releaseAll()
        coreLifecycle.shutdown()
    }

    /// Writes the session mirror fields exclusively from `olaz-core` change batches (ADR-016).
    internal func applySessionMirror(
        phase: Phase,
        profile: Profile?,
        signOutNotice: String?,
        selfConversationId: String?,
        clientVersion: String?,
        attestEnforced: Bool = false,
        qrPayload: String? = nil
    ) {
        var traceChanged = false
        if self.recordedQRPayload != qrPayload {
            self.recordedQRPayload = qrPayload
            traceChanged = true
        }
        if self.phase != phase {
            self.phase = phase
            traceChanged = true
        }
        if self.profile != profile {
            self.profile = profile
            traceChanged = true
        }
        if self.signOutNotice != signOutNotice {
            self.signOutNotice = signOutNotice
            traceChanged = true
        }
        if self.selfConversationId != selfConversationId {
            self.selfConversationId = selfConversationId
            traceChanged = true
        }
        if self.attestEnforced != attestEnforced {
            self.attestEnforced = attestEnforced
            traceChanged = true
        }
        if self.clientVersion != clientVersion { self.clientVersion = clientVersion }
        if traceChanged {
            stateTrace?()
        }
    }

    // MARK: - Lifecycle

    func start() {
        guard !started else { return }
        started = true
        EngineLog.shared.onAppend = { [weak self] line in
            self?.recentLog.append(line)
            if let count = self?.recentLog.count, count > 200 {
                self?.recentLog.removeFirst(count - 200)
            }
        }
        EngineLog.shared.write("engine: start native runtime core=rust (zpw_ver=\(ZaloDomains.zpwVer))")
        NativeNotifier.shared.attach(engine: self)
        ZaloRuntime.prepareForLaunch()
        call.helperInstalled = CallBridge.isHelperInstalled()
        call.rendererReady = true
        call.supported = call.helperInstalled
        call.videoSupported = call.helperInstalled

        dispatchCoreCommand(.start)
    }

    /// Checks if the local `ZaloRuntime` needs a fresh install or a staged upgrade from an older pinned release
    /// (e.g. 26.10.20 → 26.11.10) into `ZaloRuntime.pending`, without blocking app startup.
    func scheduleRuntimeUpgradeCheck() {
        let env = ProcessInfo.processInfo.environment
        guard env["OLAZ_UI_SMOKE"] == nil, env["OLAZ_PERF_PROBE"] == nil else { return }
        guard ZaloRuntime.plannedAction() != .upToDate else { return }
        Task.detached(priority: .utility) { [weak self] in
            do {
                if let version = try await ZaloRuntimeInstaller().ensureUpToDate() {
                    await MainActor.run {
                        guard let self else { return }
                        EngineLog.shared.write("runtime: prepared Zalo \(version)")
                        self.call.helperInstalled = CallBridge.isHelperInstalled()
                        self.call.supported = self.call.helperInstalled
                        self.call.videoSupported = self.call.helperInstalled
                    }
                }
            } catch {
                await MainActor.run {
                    EngineLog.shared.write("runtime: upgrade check failed: \(error.localizedDescription)")
                }
            }
        }
    }

    func retryRuntimeSetup() {
        refreshQR()
    }

    func refreshQR() {
        dispatchCoreCommand(.refreshQr)
    }

    func logOut() {
        EngineLog.shared.write("engine: logOut")
        dispatchCoreCommand(.logOut)
    }

    internal func handleSessionExpiredNotice(_ reason: String) {
        dispatchCoreCommand(.sessionExpired(reason))
    }

    /// Tears down all Swift-owned domains and closes SQLite when requested by `CoreHost.resetDomains()`.
    /// Session mirror fields (`phase`, `profile`, `signOutNotice`, `selfConversationId`) are owned by Rust.
    internal func hostResetDomains() async {
        transferTask?.cancel(); transferTask = nil
        batchImportTask?.cancel(); batchImportTask = nil
        activeSyncBatchTasks.values.forEach { $0.cancel() }
        activeSyncBatchTasks = [:]
        webkitMigrateTask?.cancel(); webkitMigrateTask = nil
        e2eePrepareTask?.cancel(); e2eePrepareTask = nil
        typingResetTasks.values.forEach { $0.cancel() }
        typingResetTasks = [:]

        callBridge?.shutdown()
        callBridge = nil
        let oldStore = sqliteStore
        sqliteStore = nil
        resetSessionState()
        failedDrafts = FailedDraftStore()

        await phoneSync.resetAll()
        await e2eeManager.reset()
        await webSocket.stop()
        await oldStore?.close()
    }

    private func resetSessionState() {
        isApplyingCoreMirror = true
        defer { isApplyingCoreMirror = false }
        offlineConvCore = nil
        lastPushedIdentityKey = nil
        pollState = ZaloPollState()
        conversations = []
        openConversationId = nil
        messages = [:]
        hasMoreHistory = [:]
        historyTicks = [:]
        typing = [:]
        transfer = nil
        canStartTransfer = false
        transferStartBlockedReason = nil
        syncAttemptedProfileUids = []
        syncStage2Progress = SyncStage2ProgressState()
        syncInitialEmptyDB = false
        syncShapeStats = SyncShapeStats()
        lastMirroredGroupNavigationRequest = nil
        navigationRequest = nil
        conversationExtras = ConversationExtras()
        conversationActions = ConversationActionsState()
        conversationPrompt = nil
        conversationUI.reset()
        contacts = ContactsState()
        notificationSettings = NotificationSettingsState()
        notificationSettings.showsPreview = userDefaults.object(forKey: NotificationSettingsState.previewDefaultsKey) as? Bool ?? true
        call = CallState()
        call.helperInstalled = CallBridge.isHelperInstalled()
        call.rendererReady = true
        call.supported = call.helperInstalled
        call.videoSupported = call.helperInstalled
        resetComposer()
        resetMessageActions()
        resetPolls()
        resetStickers()
        resetCardState()
        resetCloud()
        resetMedia()
        pendingDeletedMessages = [:]
        pendingLocalReactions = []
        seenReactionEventIds = []
        seenReactionEventOrder = []
        reactionBusyKeys = []
        groupMemberCache = [:]
        cachedSentRequestsRaw = []
        cachedReceivedRequestsRaw = []
        cachedGroupDetails = [:]
        cachedFriendGlobalIds = [:]
        phoneSyncConvTimestamps = [:]
        historyFreshness = [:]
        historyFullRefreshDue = false
        isTransferHidden = false
        phoneSyncStatusSignal = nil
        cachedPinnedIds = []
        cachedArchivedIds = []
        cachedStarredIds = []
        cachedUnreadMarks = []
        cachedAliases = [:]
        cachedBoardRawTopics = [:]
        failedDrafts = FailedDraftStore()
    }

    internal func applyAccountProfile(_ account: ZaloLoginAccount) async {
        await applyCoreAccountProfile(account)
    }

    internal func prepareStoreAndLocalCache(for account: ZaloLoginAccount) async {
        canStartTransfer = true
        transferStartBlockedReason = nil
        if !traceHost("prepare_store", args: ["user_id": account.userId]) {
            return
        }
        let dbURL = dataDirectory
            .appendingPathComponent("accounts", isDirectory: true)
            .appendingPathComponent(account.userId, isDirectory: true)
            .appendingPathComponent("history.sqlite3")
        do {
            let store = try ZaloSQLiteStore(path: dbURL.path)
            self.sqliteStore = store

            var preAliases: [String: String] = [:]
            if let aliasesData = try? await store.getPreferenceData(key: "aliases"),
               let dict = (try? JSONSerialization.jsonObject(with: aliasesData)) as? [String: String] {
                preAliases = dict
            }
            let prePinned = Set((try? await store.getPreferenceStrings(key: "pinnedIds")) ?? [])
            let selfId = account.send2MeId.isEmpty ? account.userId : account.send2MeId
            let migResult = await ZaloWebKitMigrator.migrateBootstrapIfNeeded(
                account: account,
                selfConvId: selfId,
                into: store,
                existingAliases: preAliases,
                existingPinnedIds: prePinned
            )

            await loadLocalAccountState(from: store, account: account)

            if let migResult, let cursor = migResult.remainingCursorRecordID {
                let profilesCopy = self.cachedProfiles
                let aliasesCopy = self.cachedAliases
                let dbPath = migResult.dbPath
                webkitMigrateTask?.cancel()
                webkitMigrateTask = Task.detached(priority: .utility) {
                    _ = await ZaloWebKitMigrator.migrateRemainingMessages(
                        dbPath: dbPath,
                        startBeforeRecordID: cursor,
                        account: account,
                        selfConvId: selfId,
                        aliases: aliasesCopy,
                        profiles: profilesCopy,
                        into: store
                    )
                }
            }
        } catch {
            EngineLog.shared.write("sqlite open error: \(error.localizedDescription)")
        }

        // Load notification authorization status right after sign-in.
        let status = await NativeNotifier.shared.authorizationStatus()
        applyInitialNotificationAuth(status)
    }

    private func applyInitialNotificationAuth(_ status: NativeNotifier.Authorization) {
        switch status {
        case .unavailable: notificationSettings.authorization = .unavailable
        case .notDetermined: notificationSettings.authorization = .notDetermined
        case .denied: notificationSettings.authorization = .denied
        case .authorized: notificationSettings.authorization = .authorized
        }
    }

    internal func loadLocalAccountState(from store: ZaloSQLiteStore, account: ZaloLoginAccount? = nil) async {
        let effectiveMyUid = account?.userId ?? profile?.userId ?? ""
        // Self-heal any legacy raw Signal ciphertexts / broken E2EE sticker URLs / corrupted legacy reactions in SQLite before hydrating UI.
        if let repairedCount = try? await store.repairUndecryptedE2EEMessages(), repairedCount > 0 {
            EngineLog.shared.write("e2ee: repaired \(repairedCount) legacy ciphertext rows")
        }
        if let repairedReactCount = try? await store.repairLegacyReactions(myUid: effectiveMyUid), repairedReactCount > 0 {
            EngineLog.shared.write("reactions: repaired \(repairedReactCount) legacy rows")
        }
        if let savedSeen = try? await store.getPreferenceStrings(key: "seenReactionEventIds"), !savedSeen.isEmpty {
            let capped = Array(savedSeen.suffix(1000))
            seenReactionEventOrder = capped
            seenReactionEventIds = Set(capped)
            coreLifecycle.core?.seedSeenReactionKeys(keys: capped)
        }
        if let pollData = try? await store.getPreferenceData(key: "pollState"),
           let savedPoll = try? JSONDecoder().decode(ZaloPollState.self, from: pollData) {
            pollState = savedPoll
        }
        if let wsData = try? await store.getPreferenceData(key: "wsQueueCursors"),
           let savedCursors = try? JSONDecoder().decode([String: ZaloWSQueueCursorSnapshot].self, from: wsData) {
            await webSocket.seedQueueCursors(savedCursors)
        }
        await e2eeManager.loadPersistedThreads(store: store)
        let persistedE2EE = e2eeManager.e2eeThreadIdsSync()
        if !persistedE2EE.isEmpty {
            coreLifecycle.core?.setE2eeThreads(threads: persistedE2EE)
        }
        let client = sessionClient
        // The owner of an E2EE quote is nearly always one of the two people in the chat: their global ids come from
        // `/api/gid/encrypt` (cached), the same call that builds our own quotes; anyone else goes through `/api/gid/decrypt`.
        await e2eeManager.setGlobalIdResolver { gid, candidates in
            let known = await client.encryptGlobalIds(candidates)
            for (index, uid) in candidates.map(ZaloWireParser.stripUserPrefix).enumerated() where known[uid] == gid {
                return (uid, index == 0 ? "own" : "sender")
            }
            if let uid = await client.decryptGlobalIds([gid])[gid] { return (uid, "decrypt") }
            return nil
        }
        if !effectiveMyUid.isEmpty {
            let myUid = effectiveMyUid
            let mgr = e2eeManager
            e2eePrepareTask?.cancel()
            e2eePrepareTask = Task.detached(priority: .utility) {
                await mgr.prepare(uid: myUid, store: store)
            }
        }

        // Load identity & non-U3 preference caches; U3 conversations/actions/labels/hidden state are hydrated by `olaz-core`.
        cachedStarredIds = Set((try? await store.getPreferenceStrings(key: "starredIds")) ?? [])

        let aliasesData = try? await store.getPreferenceData(key: "aliases")
        let profData = try? await store.getPreferenceData(key: "cachedProfiles")
        let grpData = try? await store.getPreferenceData(key: "cachedGroups")
        let ranksData = try? await store.getPreferenceData(key: "activityRanks")
        let gidData = try? await store.getPreferenceData(key: "gidToUidMap")

        let decodedAliases = aliasesData.flatMap {
            (try? JSONSerialization.jsonObject(with: $0)) as? [String: String]
        }
        let decodedProfiles = profData.flatMap {
            try? JSONDecoder().decode([String: ZaloWebKitMigrator.CachedProfile].self, from: $0)
        }
        let decodedGroups = grpData.flatMap {
            try? JSONDecoder().decode([String: ZaloWebKitMigrator.CachedGroup].self, from: $0)
        }
        let decodedRanks: [String: Int64]? = ranksData.flatMap { data in
            guard let rawRanks = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return nil }
            var parsed: [String: Int64] = [:]
            for (k, v) in rawRanks {
                if let val = JSONLossless.int64(v), val > 0 { parsed[k] = val }
            }
            return parsed
        }
        let decodedGidToUid = gidData.flatMap {
            (try? JSONSerialization.jsonObject(with: $0)) as? [String: String]
        }
        if let decodedGidToUid {
            await sessionClient.seedGlobalIdMappings(decodedGidToUid)
        }

        // All awaits complete before raising the mirror guard; push once below.
        isApplyingCoreMirror = true
        if let decodedAliases, decodedAliases != cachedAliases {
            cachedAliases = decodedAliases
        }
        if let decodedProfiles, decodedProfiles != cachedProfiles {
            cachedProfiles = decodedProfiles
        }
        if let decodedGroups, decodedGroups != cachedGroups {
            cachedGroups = decodedGroups
        }
        if let decodedRanks, decodedRanks != cachedActivityRanks {
            cachedActivityRanks = decodedRanks
        }
        if let decodedGidToUid {
            var nextGlobalIds = cachedFriendGlobalIds
            nextGlobalIds.reserveCapacity(nextGlobalIds.count + decodedGidToUid.count)
            for (gid, uid) in decodedGidToUid where !gid.isEmpty && !uid.isEmpty {
                nextGlobalIds[uid] = gid
            }
            if nextGlobalIds != cachedFriendGlobalIds {
                cachedFriendGlobalIds = nextGlobalIds
            }
        }
        isApplyingCoreMirror = false

        pushCoreIdentitiesIfRunning()
        await loadNotificationPreferences(from: store)
    }

    // MARK: - Online Bootstrap & WebSocket Loop

    func performBootstrapSync() async {
        guard let core = await ensureCoreEngine() else { return }
        pushCoreIdentitiesIfRunning()
        pushCoreContactsIfRunning()
        pushCoreHistoryFreshnessIfRunning()
        let currentNowMs = nowMs()
        if let v = try? await core.bootstrap(nowMs: currentNowMs) {
            await waitForMirrorVersion(v)
        }
        await syncCachedIdentityPreferencesFromStore()
    }

    @discardableResult
    internal func drainChatPolling(maxBatches: Int = 3, notifyIncoming: Bool = false) async -> Int {
        guard maxBatches > 0, let core = await ensureCoreEngine() else { return 0 }
        let applied = Int((try? await core.drainChatPolling(
            maxBatches: UInt32(maxBatches),
            notifyIncoming: notifyIncoming
        )) ?? 0)
        if let v = try? await core.flushAll() {
            await waitForMirrorVersion(v)
        }
        return applied
    }

    internal func resolveMissingConversationNames() async {
        guard let core = await ensureCoreEngine() else { return }
        if let v = try? await core.resolveMissingNames() {
            await waitForMirrorVersion(v)
        }
        if let store = sqliteStore,
           let profData = try? await store.getPreferenceData(key: "cachedProfiles"),
           let decoded = try? JSONDecoder().decode([String: ZaloWebKitMigrator.CachedProfile].self, from: profData) {
            isApplyingCoreMirror = true
            cachedProfiles = decoded
            isApplyingCoreMirror = false
        }
    }

    @discardableResult
    internal func applyBatchResponse(
        _ root: Any,
        defaultCmd: UInt16 = 0,
        fallbackConvId: String? = nil,
        isGroupHint: Bool? = nil,
        incrementUnread: Bool = false,
        notifyIncoming: Bool = false,
        persistConversations: Bool = true,
        probeFreshness: Bool = false
    ) async -> Int {
        guard let rootDict = root as? [String: Any],
              let core = await ensureCoreEngine() else { return 0 }
        pushCoreIdentitiesIfRunning()
        let myUid = profile?.userId ?? ""
        let effectiveDict: [String: Any]
        if !myUid.isEmpty {
            effectiveDict = (await e2eeManager.decryptEnvelopeIfNeeded(
                ZaloJSONBox(rootDict),
                myUid: myUid,
                store: sqliteStore
            )).dict
        } else {
            effectiveDict = rootDict
        }
        let payloadJson = Self.jsonString(for: effectiveDict)
        let count = (try? await core.applyBatchDirect(
            payloadJson: payloadJson,
            defaultCmd: defaultCmd,
            fallbackConvId: fallbackConvId,
            isGroupHint: isGroupHint,
            incrementUnread: incrementUnread,
            notifyIncoming: notifyIncoming,
            persistConversations: persistConversations,
            probeFreshness: probeFreshness,
            nowMs: nowMs()
        )) ?? 0
        await waitForMirrorVersion(core.currentVersion())
        return Int(count)
    }

    /// Applies parsed wire events through `olaz-core` (`Command::ApplyParsedEventsDirect`).
    @discardableResult
    internal func applyParsedEvents(
        _ events: [ParsedWireEvent],
        incrementUnread: Bool = false,
        notifyIncoming: Bool = false,
        persistConversations: Bool = true
    ) async -> Int {
        guard !events.isEmpty, let core = await ensureCoreEngine() else { return 0 }
        pushCoreIdentitiesIfRunning()
        let wireEvents = ZaloWireParser.wireEvents(from: events)
        let count = (try? await core.applyParsedEventsDirect(
            events: wireEvents,
            incrementUnread: incrementUnread,
            notifyIncoming: notifyIncoming,
            persistConversations: persistConversations
        )) ?? 0
        await waitForMirrorVersion(core.currentVersion())
        return Int(count)
    }

    internal func notifyIncomingBatchMessages(_ incomingForNotice: [ChatMessage]) async {
        guard !incomingForNotice.isEmpty, let core = await ensureCoreEngine() else { return }
        let records = incomingForNotice.map(ChatMessageRecord.init(message:))
        if let v = try? await core.notifyIncomingBatch(messages: records, nowMs: nowMs()) {
            await waitForMirrorVersion(v)
        }
    }

    internal func ensureKnownContactsInConversations() {
        if let core = coreLifecycle.core {
            core.ensureKnownContacts()
            return
        }
        let batch = offlineConversationsCore().ensureKnownContacts()
        applyCoreChanges(batch)
    }

    /// Classifies a control envelope through `olaz-core` (`classify_control_envelope`) and dispatches
    /// each resulting route to its Swift domain handler.
    internal func processControlEnvelope(_ payload: [String: Any], cmd: UInt16 = 0) async {
        guard JSONSerialization.isValidJSONObject(payload),
              let data = try? JSONSerialization.data(withJSONObject: payload),
              let jsonText = String(data: data, encoding: .utf8) else {
            return
        }
        let routes = classifyControlEnvelope(
            cmd: cmd,
            payloadJson: jsonText,
            myUid: profile?.userId ?? "",
            nowUnixSecs: Int64(Date().timeIntervalSince1970)
        )
        for route in routes {
            switch route {
            case .recordFileDone(let fileId, let url):
                await webSocket.recordFileDone(fileId: fileId, url: url)
            case .logUndecodedControl(let routeCmd, let encrypt, let dataIsString):
                EngineLog.shared.write("ctrl: undecoded cmd=\(routeCmd) encrypt=\(encrypt) data=\(dataIsString ? "string" : "other")")
            case .voipControl(let act, let rawDataJson, let dataJson):
                let dataBox = ZaloJSONBox(JSONLossless.parseObject(string: dataJson) ?? [:])
                await hostHandleVoipControl(act: act, rawDataJson: rawDataJson, dataBox: dataBox)
            case .logTypingShape(let shape):
                if Self.loggedTypingShapes.insert(shape).inserted {
                    EngineLog.shared.write("typing: shape \(shape)")
                }
            case .showTyping(let convId, let uid, let onPc):
                if traceHost("show_typing", args: ["conv_id": convId, "uid": uid, "on_pc": onPc]) {
                    let name = lookupPersonInfo(uid)?.name ?? "Ai đó"
                    showTyping(convId: convId, name: name, onPC: onPc)
                }
            case .pinTopic(let convId):
                if traceHost("pin_topic", args: ["conv_id": convId]) {
                    handlePinTopicEvent(conversationId: convId)
                }
            case .groupNotice(let act, let dataJson, let ts):
                let dataBox = ZaloJSONBox(JSONLossless.parseObject(string: dataJson) ?? [:])
                await hostHandleGroupNotice(act: act, dataBox: dataBox, ts: ts)
            case .mute(let convId, let set, let start, let startExplicit, let duration):
                await hostApplyMute(
                    convId: convId,
                    set: set,
                    start: start,
                    startExplicit: startExplicit,
                    duration: duration
                )
            }
        }
    }

    // MARK: - Shared Helpers for Extensions

    /// The list preview of `msg`: `messagePreviewLabel` with its @mentions showing the member's current name (alias first),
    /// as in the chat.
    internal func conversationPreviewText(_ msg: ChatMessage) -> String {
        let label = Self.messagePreviewLabel(msg)
        guard !msg.mentions.isEmpty, label == msg.text.trimmingCharacters(in: .whitespacesAndNewlines) else { return label }
        return ChatFormat.renamingMentions(msg.text, mentions: msg.mentions, name: { self.mentionDisplayName($0) })
            .text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Stored list previews hold the text as sent: redo those that may carry an @mention from the newest stored message.
    internal func refreshMentionPreviews() async {
        guard let core = await ensureCoreEngine() else { return }
        if let v = try? await core.refreshMentionPreviews() {
            await waitForMirrorVersion(v)
        }
    }

    internal static func messagePreviewLabel(_ msg: ChatMessage) -> String {
        let trimmed = msg.text.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { return trimmed }
        switch msg.kind {
        case .photo: return "[Hình ảnh]"
        case .video: return "[Video]"
        case .sticker: return "[Sticker]"
        case .gif: return "[GIF]"
        case .voice: return "[Tin nhắn thoại]"
        case .file(let name, _, _): return name.isEmpty ? "[Tệp đính kèm]" : name
        case .location: return "[Vị trí]"
        case .contactCard(let c): return "[Danh thiếp] \(c.name)"
        case .call(let video, _, _, let title, _): return title.isEmpty ? (video ? "Cuộc gọi video" : "Cuộc gọi thoại") : title
        case .poll(let p): return p.question.isEmpty ? "[Bình chọn]" : p.question
        case .ecard(let e): return e.title.isEmpty ? "[Thiệp]" : e.title
        case .placeholder(_, let pText): return pText.contains("Sticker") ? "[Sticker]" : "🔒 Tin nhắn mã hóa đầu cuối"
        case .recalled: return "Tin nhắn đã được thu hồi"
        default: return "[Tin nhắn]"
        }
    }

    private func ensureFriendsById() -> [String: ContactsState.Friend] {
        if let existing = friendsById { return existing }
        var map: [String: ContactsState.Friend] = [:]
        map.reserveCapacity(contacts.friends.count)
        for f in contacts.friends where map[f.id] == nil {
            map[f.id] = f
        }
        friendsById = map
        return map
    }

    private func ensureGroupsById() -> [String: ContactsState.Group] {
        if let existing = groupsById { return existing }
        var map: [String: ContactsState.Group] = [:]
        map.reserveCapacity(contacts.groups.count)
        for g in contacts.groups where map[g.id] == nil {
            map[g.id] = g
        }
        groupsById = map
        return map
    }

    private func ensureConversationFallbackById() -> [String: (name: String, avatar: String)] {
        if let existing = conversationFallbackById { return existing }
        var map: [String: (name: String, avatar: String)] = [:]
        map.reserveCapacity(conversations.count)
        for conv in conversations {
            let trimmedName = conv.name.trimmingCharacters(in: .whitespacesAndNewlines)
            let validName = (!trimmedName.isEmpty && trimmedName != conv.id && trimmedName != ReactionDetail.unknownName) ? trimmedName : ""
            let avt = conv.avatar?.absoluteString ?? ""
            if (!validName.isEmpty || !avt.isEmpty), map[conv.id] == nil {
                map[conv.id] = (validName, avt)
            }
        }
        conversationFallbackById = map
        return map
    }

    internal func lookupPersonInfo(_ uid: String) -> (name: String, avatar: String)? {
        _ = (contacts, conversations, identityCacheVersion)
        let clean = ZaloWireParser.stripUserPrefix(uid)
        guard !clean.isEmpty, clean != "0", clean != "-1", clean != "__legacy__", clean != "unknown" else {
            return nil
        }
        var candidates: [String] = [clean]
        let norm = ZaloWireParser.normalizeContactUid(clean)
        if !norm.isEmpty, norm != clean {
            candidates.append(norm)
        }
        if let sanitized = ZaloWireParser.sanitizeProfileUid(clean), !candidates.contains(sanitized) {
            candidates.append(sanitized)
        }
        if friendUidByGlobalId == nil {
            var rev: [String: String] = [:]
            rev.reserveCapacity(cachedFriendGlobalIds.count)
            for key in cachedFriendGlobalIds.keys.sorted() {
                if let gid = cachedFriendGlobalIds[key], rev[gid] == nil {
                    rev[gid] = key
                }
            }
            friendUidByGlobalId = rev
        }
        if let mappedUid = candidates.lazy.compactMap({ self.friendUidByGlobalId?[$0] }).first,
           !candidates.contains(mappedUid) {
            candidates.append(mappedUid)
        }

        let cleanMyUid = ZaloWireParser.normalizeContactUid(profile?.userId ?? "")
        let sanitizedMyUid = ZaloWireParser.sanitizeProfileUid(cleanMyUid) ?? cleanMyUid
        if !cleanMyUid.isEmpty, candidates.contains(where: { $0 == cleanMyUid || $0 == sanitizedMyUid }) {
            return ("Bạn", profile?.avatar?.absoluteString ?? "")
        }

        let friendMap = ensureFriendsById()
        for candidate in candidates {
            let alias = cachedAliases[candidate]
            if let f = friendMap[candidate] {
                let avt = f.avatar?.absoluteString ?? cachedProfiles[candidate]?.avatar ?? ""
                return (alias?.isEmpty == false ? alias! : f.name, avt)
            }
            if let p = cachedProfiles[candidate] {
                let best = (alias?.isEmpty == false) ? alias! : p.name
                let validBest = (best == ReactionDetail.unknownName) ? "" : best
                if !validBest.isEmpty || !p.avatar.isEmpty {
                    return (validBest, p.avatar)
                }
            }
            if let alias, !alias.isEmpty, alias != ReactionDetail.unknownName {
                return (alias, "")
            }
        }
        let convFallbacks = ensureConversationFallbackById()
        for candidate in candidates {
            if let fallback = convFallbacks[candidate] {
                return fallback
            }
        }
        return nil
    }

    internal func lookupConversationIdentity(_ convId: String) -> (name: String, avatar: URL?, members: Int) {
        _ = (contacts, identityCacheVersion)
        if convId == selfConversationId {
            return ("Cloud của tôi", nil, 0)
        }
        if ZaloWireParser.isGroupId(convId) {
            if let g = ensureGroupsById()[convId] {
                return (g.name, g.avatar, g.members)
            }
            if let cg = cachedGroups[convId] {
                return (
                    cg.name.isEmpty ? convId : cg.name,
                    cg.avatar.isEmpty ? nil : URL(string: cg.avatar),
                    cg.members
                )
            }
            return (convId, nil, 0)
        }
        let clean = ZaloWireParser.normalizeContactUid(convId)
        let alias = cachedAliases[clean]
        if let f = ensureFriendsById()[clean] {
            let avt = f.avatar ?? cachedProfiles[clean].flatMap { $0.avatar.isEmpty ? nil : URL(string: $0.avatar) }
            return ((alias?.isEmpty == false) ? alias! : f.name, avt, 0)
        }
        if let p = cachedProfiles[clean] {
            let bestName = (alias?.isEmpty == false) ? alias! : p.name
            let avt = p.avatar.isEmpty ? nil : URL(string: p.avatar)
            return (bestName, avt, 0)
        }
        if let alias, !alias.isEmpty {
            return (alias, nil, 0)
        }
        return ("", nil, 0)
    }

    /// The sender's current name / avatar from the contact caches, for a message about to enter memory.
    private func withKnownSender(_ rawMsg: ChatMessage) -> ChatMessage {
        var msg = rawMsg
        if !msg.isMine, !msg.senderId.isEmpty, msg.senderId != "0",
           let info = lookupPersonInfo(msg.senderId) {
            if !info.name.isEmpty, info.name != msg.senderId, info.name != "Người dùng Zalo" {
                msg.senderName = info.name
            }
            if msg.senderAvatar == nil, !info.avatar.isEmpty, let url = URL(string: info.avatar) {
                msg.senderAvatar = url
            }
        }
        return msg
    }

    /// Many messages of one chat at once (a jump to an old pin / search match loads up to thousands): one write and one
    /// sort, instead of `mergeMessageIntoMemory` per row (an array copy, a sort and an observer invalidation each, which
    /// froze the main thread). Rows that may replace or match a row already in memory still go through the single merge.
    internal func mergeMessagesIntoMemory(_ rows: [(message: ChatMessage, clientId: String?)], in convId: String) {
        var known = Set<String>()
        for m in messages[convId] ?? [] {
            known.insert(m.id)
            if !m.clientId.isEmpty { known.insert(m.clientId) }
        }
        var fresh: [ChatMessage] = []
        var colliding: [(message: ChatMessage, clientId: String?)] = []
        fresh.reserveCapacity(rows.count)
        for row in rows {
            let m = row.message
            let keys = [m.id, m.clientId, row.clientId ?? ""].filter { !$0.isEmpty }
            if m.conversationId != convId || keys.contains(where: known.contains) {
                colliding.append(row)
                continue
            }
            known.formUnion(keys)
            fresh.append(withKnownSender(m))
        }
        if !fresh.isEmpty {
            var list = messages[convId] ?? []
            list.append(contentsOf: fresh)
            list.sort { a, b in
                if a.date != b.date { return a.date < b.date }
                return a.id < b.id
            }
            messages[convId] = list
        }
        for row in colliding { mergeMessageIntoMemory(row.message, replacingClientId: row.clientId) }
        if !isApplyingCoreMirror, let core = coreLifecycle.core, let current = messages[convId] {
            core.writeThroughReplaceWindow(convId: convId, messages: current.map(ChatMessageRecord.init(message:)))
        }
    }

    internal func mergeMessageIntoMemory(_ rawMsg: ChatMessage, replacingClientId clientId: String? = nil) {
        var msg = withKnownSender(rawMsg)
        var list = messages[msg.conversationId] ?? []
        let originalCount = list.count
        let incomingIsLockedPlaceholder: Bool = {
            if case .placeholder = msg.kind, msg.isE2EE { return true }
            return false
        }()
        let resolvedClientId = (clientId?.isEmpty == false) ? clientId : (msg.clientId.isEmpty ? nil : msg.clientId)
        var preservedReactions: [ChatMessage.Reaction] = []
        if let existingById = list.first(where: { $0.id == msg.id }) {
            if !existingById.reactions.isEmpty {
                preservedReactions = existingById.reactions
            }
            if msg.clientId.isEmpty && !existingById.clientId.isEmpty {
                msg.clientId = existingById.clientId
            }
        } else if let cid = resolvedClientId,
                  let existingByCli = list.first(where: { $0.id == cid || $0.clientId == cid }) {
            if !existingByCli.reactions.isEmpty {
                preservedReactions = existingByCli.reactions
            }
            if msg.clientId.isEmpty {
                msg.clientId = existingByCli.clientId.isEmpty ? cid : existingByCli.clientId
            }
        }
        if msg.reactions.isEmpty && !preservedReactions.isEmpty && msg.kind != .recalled {
            msg.reactions = preservedReactions
        }
        if let clientId, !clientId.isEmpty, clientId != msg.id {
            if incomingIsLockedPlaceholder {
                if let idx = list.firstIndex(where: { existing in
                    guard existing.id == clientId else { return false }
                    if case .placeholder = existing.kind, existing.isE2EE { return false }
                    return true
                }) {
                    list[idx].id = msg.id
                    if list[idx].clientId.isEmpty {
                        list[idx].clientId = clientId
                    }
                    messages[msg.conversationId] = list
                    return
                }
                if list.contains(where: { existing in
                    guard existing.clientId == clientId && existing.id != clientId else { return false }
                    if case .placeholder = existing.kind, existing.isE2EE { return false }
                    return true
                }) {
                    return
                }
            } else {
                list.removeAll { $0.id == clientId }
            }
        }
        if let idx = list.firstIndex(where: { $0.id == msg.id }) {
            // The same message again (history refresh, WAL re-read): no write, so observers (the open chat) are not invalidated.
            let untouched = list.count == originalCount
            if untouched, list[idx] == msg { return }
            if incomingIsLockedPlaceholder {
                if case .placeholder = list[idx].kind, list[idx].isE2EE {
                    list[idx] = msg
                } else if untouched {
                    return
                }
            } else {
                list[idx] = msg
            }
        } else if let last = list.last,
                  (last.date < msg.date || (last.date == msg.date && last.id < msg.id)) {
            list.append(msg)
        } else {
            list.append(msg)
            list.sort { a, b in
                if a.date != b.date { return a.date < b.date }
                return a.id < b.id
            }
        }
        isSuppressingDirectMessageSync = true
        messages[msg.conversationId] = list
        isSuppressingDirectMessageSync = false
        if !isApplyingCoreMirror, let core = coreLifecycle.core {
            core.writeThroughUpsertMessage(msg: ChatMessageRecord(message: msg), replacingClientId: clientId)
        }
    }

    internal func updateConversationOnMessage(_ msg: ChatMessage, incrementUnread: Bool) {
        let input = messagePreviewInputRecord(for: msg)
        if let core = coreLifecycle.core {
            core.updateConversationOnMessage(msg: input, incrementUnread: incrementUnread)
            return
        }
        let batch = offlineConversationsCore().updateConversationOnMessage(msg: input, incrementUnread: incrementUnread)
        applyCoreChanges(batch)
        if batch.conversations != nil {
            persistConversationsTask = Task { await persistConversationsToSQLite() }
        }
    }

    internal func sortConversations(_ list: inout [ConversationSummary]) {
        let ranks = cachedActivityRanks.map { RankEntry(convId: $0.key, rank: $0.value) }
        list = sortConversationsOrder(items: list.map(\.coreRecord), activityRanks: ranks)
            .map(ConversationSummary.init(coreRecord:))
    }

    internal func persistConversationsToSQLite() async {
        if let core = coreLifecycle.core {
            if let v = try? await core.persistConversations() {
                await waitForMirrorVersion(v)
            }
            return
        }
        guard let store = sqliteStore else { return }
        let rows = conversations.map { c in
            StoredConversation(
                id: c.id,
                isGroup: c.isGroup,
                name: c.name,
                avatar: c.avatar?.absoluteString ?? "",
                pinned: c.pinned,
                members: c.members,
                unread: c.unread,
                previewText: c.preview?.text ?? "",
                previewTsMs: Int64(((c.preview?.date?.timeIntervalSince1970 ?? 0) * 1000).rounded()),
                previewFromMe: c.preview?.fromMe ?? false,
                updatedAtMs: Int64(Date().timeIntervalSince1970 * 1000)
            )
        }
        try? await store.saveConversations(rows)
    }

    @MainActor static var loggedTypingShapes: Set<String> = []

    internal func showTyping(convId: String, name: String, onPC: Bool = false) {
        if let core = coreLifecycle.core {
            core.showTypingIndicator(convId: convId, name: name, onPc: onPC)
            return
        }
        let status = TypingStatus(name: name, onPC: onPC)
        if typing[convId] != status { typing[convId] = status }
        typingResetTasks[convId]?.cancel()
        typingResetTasks[convId] = Task { [weak self] in
            try? await Task.sleep(for: .seconds(TypingStatus.displaySeconds))
            guard !Task.isCancelled else { return }
            self?.typing[convId] = nil
            self?.typingResetTasks[convId] = nil
        }
    }

    internal func persistPollState() async {
        guard traceHost("persist_poll_state", args: ["state": Self.serializePollState(pollState)]) else { return }
        guard let store = sqliteStore,
              let data = try? JSONEncoder().encode(pollState) else { return }
        try? await store.setPreferenceData(key: "pollState", data: data)
    }

    internal func persistWSQueueCursors(_ cursors: [String: ZaloWSQueueCursorSnapshot]) async {
        guard traceHost("persist_ws_cursors", args: ["cursors": Self.serializeWSQueueCursors(cursors)]) else { return }
        guard let store = sqliteStore,
              let data = try? JSONEncoder().encode(cursors) else { return }
        try? await store.setPreferenceData(key: "wsQueueCursors", data: data)
    }

    internal func recordSeenReactionKeys(_ keys: [String]) async {
        var insertedAny = false
        var trimmedKeys: [String] = []
        for rawKey in keys {
            let key = rawKey.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !key.isEmpty else { continue }
            trimmedKeys.append(key)
            if seenReactionEventIds.insert(key).inserted {
                seenReactionEventOrder.append(key)
                insertedAny = true
            }
        }
        if seenReactionEventOrder.count > 1000 {
            let overflow = seenReactionEventOrder.count - 1000
            let evicted = seenReactionEventOrder.prefix(overflow)
            seenReactionEventOrder.removeFirst(overflow)
            for old in evicted {
                seenReactionEventIds.remove(old)
            }
        }
        if let core = coreLifecycle.core {
            if !trimmedKeys.isEmpty {
                try? await core.recordSeenReactionKeys(keys: trimmedKeys)
            }
            return
        }
        guard insertedAny else { return }
        try? await sqliteStore?.setPreferenceStrings(key: "seenReactionEventIds", value: seenReactionEventOrder)
    }

    internal func refreshReactionNames(in targetConvId: String? = nil) {
        let myUid = ZaloWireParser.sanitizeProfileUid(profile?.userId ?? "") ?? ZaloWireParser.stripUserPrefix(profile?.userId ?? "")
        let convKeys = targetConvId.map { [$0] } ?? Array(messages.keys)
        var changedRows: [StoredMessage] = []

        for convId in convKeys {
            guard var list = messages[convId] else { continue }
            var listChanged = false
            for idx in list.indices where !list[idx].reactions.isEmpty {
                var msg = list[idx]
                var reactionsChanged = false
                for rIdx in msg.reactions.indices {
                    var r = msg.reactions[rIdx]
                    var orderedUids = Array(r.userCounts.keys).filter {
                        !$0.isEmpty && $0 != "__legacy__" && $0 != "unknown" && $0 != "-1" && (r.userCounts[$0] ?? 0) > 0
                    }.sorted()
                    if r.includesMe, !myUid.isEmpty {
                        orderedUids.removeAll { $0 == myUid || $0 == "0" || $0 == "me" }
                        orderedUids.insert(myUid, at: 0)
                    }
                    guard !orderedUids.isEmpty else { continue }
                    var refreshed: [String] = []
                    for uid in orderedUids where refreshed.count < 3 {
                        if uid == myUid || uid == "0" || uid == "me" {
                            refreshed.append("Bạn")
                        } else if let name = lookupPersonInfo(uid)?.name.trimmingCharacters(in: .whitespacesAndNewlines),
                                  !name.isEmpty, name != ReactionDetail.unknownName, name != uid {
                            refreshed.append(name)
                        }
                    }
                    if refreshed != r.names {
                        r.names = refreshed
                        msg.reactions[rIdx] = r
                        reactionsChanged = true
                    }
                }
                if reactionsChanged {
                    list[idx] = msg
                    listChanged = true
                    if let stored = ZaloWireParser.encodeChatMessage(msg) {
                        changedRows.append(stored)
                    }
                }
            }
            if listChanged {
                let prevSuppress = isSuppressingDirectMessageSync
                isSuppressingDirectMessageSync = true
                messages[convId] = list
                isSuppressingDirectMessageSync = prevSuppress
            }
        }

        if !changedRows.isEmpty {
            coreLifecycle.core?.refreshReactionNames(convId: targetConvId)
            if let store = sqliteStore {
                trackMessageActionTask {
                    try? await store.saveMessages(changedRows, preserveExistingReactions: false)
                }
            }
        }
    }

    internal static func mutateReactions(
        _ reactions: inout [ChatMessage.Reaction],
        actorUid: String,
        myUid: String,
        isMe: Bool,
        rType: String,
        rIcon: String,
        allowDuplicateSameUser: Bool,
        nameLookup: (String) -> String
    ) {
        let trimmedType = rType.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedIcon = rIcon.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedType.isEmpty || !trimmedIcon.isEmpty else { return }

        let cleanMyUid = ZaloWireParser.sanitizeProfileUid(myUid) ?? ZaloWireParser.stripUserPrefix(myUid)
        let myKey = cleanMyUid.isEmpty ? "me" : cleanMyUid
        let cleanActor = ZaloWireParser.stripUserPrefix(actorUid)
        let normalizedActor = isMe ? myKey : (ZaloWireParser.sanitizeProfileUid(cleanActor) ?? cleanActor)
        let sentinelKeys: Set<String> = ["", "__legacy__", "unknown", "-1"]
        if !isMe && sentinelKeys.contains(normalizedActor) {
            return
        }

        func rebuildDerivedFields(_ reaction: inout ChatMessage.Reaction) {
            reaction.userCounts = reaction.userCounts.filter { !sentinelKeys.contains($0.key) && $0.value > 0 }
            let totalCount = reaction.userCounts.values.reduce(0, +)
            reaction.count = totalCount
            reaction.includesMe = (reaction.userCounts[myKey] ?? 0) > 0
            reaction.people = reaction.userCounts.count

            var orderedUids = Array(reaction.userCounts.keys).sorted()
            if reaction.includesMe {
                orderedUids.removeAll { $0 == myKey }
                orderedUids.insert(myKey, at: 0)
            }
            var rebuiltNames: [String] = []
            for uid in orderedUids where rebuiltNames.count < 3 {
                if uid == myKey {
                    rebuiltNames.append("Bạn")
                } else {
                    let resolved = nameLookup(uid).trimmingCharacters(in: .whitespacesAndNewlines)
                    if !resolved.isEmpty && resolved != ReactionDetail.unknownName && resolved != uid {
                        rebuiltNames.append(resolved)
                    }
                }
            }
            reaction.names = rebuiltNames
        }

        let isRemoval = trimmedType == "-1" || ((Int(trimmedType) ?? 0) < 0)
        if isRemoval {
            reactions = reactions.compactMap { existing in
                var r = existing
                if !r.userCounts.isEmpty {
                    r.userCounts.removeValue(forKey: "__legacy__")
                    r.userCounts.removeValue(forKey: "unknown")
                    if isMe {
                        r.userCounts.removeValue(forKey: myKey)
                        r.userCounts.removeValue(forKey: "0")
                        r.userCounts.removeValue(forKey: "me")
                    } else {
                        r.userCounts.removeValue(forKey: normalizedActor)
                        if cleanActor != normalizedActor {
                            r.userCounts.removeValue(forKey: cleanActor)
                        }
                    }
                    rebuildDerivedFields(&r)
                    return r.count > 0 ? r : nil
                } else {
                    let hadKnownPeople = existing.people > 0
                    if isMe {
                        guard r.includesMe else { return r }
                        r.includesMe = false
                        r.names.removeAll { $0 == "Bạn" }
                        r.people = max(0, existing.people - 1)
                        r.count = (hadKnownPeople && r.people == 0) ? 0 : max(0, existing.count - 1)
                    } else {
                        let actorName = nameLookup(normalizedActor).trimmingCharacters(in: .whitespacesAndNewlines)
                        let matchedName = !actorName.isEmpty && r.names.contains(actorName)
                        if matchedName || (!r.includesMe && r.people <= 1) {
                            if matchedName {
                                r.names.removeAll { $0 == actorName }
                            }
                            r.people = max(0, existing.people - 1)
                            r.count = (hadKnownPeople && r.people == 0) ? 0 : max(0, existing.count - 1)
                        }
                    }
                    return r.count > 0 ? r : nil
                }
            }
            return
        }

        guard let icon = ZaloWireParser.reactionIcon(rType: trimmedType, rIcon: trimmedIcon) else {
            return
        }

        if let rIdx = reactions.firstIndex(where: { $0.icon.type == icon.type }) {
            var r = reactions[rIdx]
            if r.userCounts.isEmpty && r.count > 0 && r.includesMe {
                r.userCounts[myKey] = 1
            }
            if allowDuplicateSameUser || r.userCounts[normalizedActor] == nil {
                r.userCounts[normalizedActor, default: 0] += 1
            }
            rebuildDerivedFields(&r)
            reactions[rIdx] = r
        } else {
            var created = ChatMessage.Reaction(
                icon: icon,
                count: 1,
                includesMe: isMe,
                names: [],
                people: 1,
                userCounts: [normalizedActor: 1]
            )
            rebuildDerivedFields(&created)
            reactions.append(created)
        }
    }

    internal func applyRemoteReaction(
        convId: String,
        msgId: String,
        cliMsgId: String,
        senderId: String,
        rType: String,
        rIcon: String,
        eventId: String = "",
        reactClientId: String = "",
        senderName: String = ""
    ) async {
        if let core = coreLifecycle.core {
            let ev: ParsedWireEvent = .reaction(
                convId: convId,
                msgId: msgId,
                cliMsgId: cliMsgId,
                senderId: senderId,
                rType: rType,
                rIcon: rIcon,
                eventId: eventId,
                reactClientId: reactClientId,
                tsMs: nowMs(),
                seqId: 0,
                senderName: senderName
            )
            _ = try? await core.applyParsedEventsDirect(
                events: ZaloWireParser.wireEvents(from: [ev]),
                incrementUnread: false,
                notifyIncoming: false,
                persistConversations: true
            )
            await waitForMirrorVersion(core.currentVersion())
            return
        }
        guard traceU4Host("apply_remote_reaction", args: [
            "conv_id": convId,
            "msg_id": msgId,
            "cli_msg_id": cliMsgId,
            "sender_id": senderId,
            "r_type": rType,
            "r_icon": rIcon,
            "event_id": eventId,
            "react_client_id": reactClientId,
            "sender_name": senderName,
        ]) else {
            return
        }
        let trimmedConv = convId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedMsg = msgId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedCli = cliMsgId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedType = rType.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedIcon = rIcon.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedEventId = eventId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedReactCli = reactClientId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedWireSenderName = senderName.trimmingCharacters(in: .whitespacesAndNewlines)

        guard !trimmedConv.isEmpty,
              (!trimmedMsg.isEmpty || !trimmedCli.isEmpty),
              (!trimmedType.isEmpty || !trimmedIcon.isEmpty) else {
            return
        }

        let sanitizedConv = ZaloWireParser.isGroupId(trimmedConv)
            ? trimmedConv
            : (ZaloWireParser.sanitizeProfileUid(trimmedConv) ?? trimmedConv)
        let dedupConv = sanitizedConv
        let targetKey = !trimmedMsg.isEmpty ? trimmedMsg : trimmedCli

        var candidateDedupKeys: [String] = []
        if !trimmedEventId.isEmpty {
            candidateDedupKeys.append("\(dedupConv)|\(targetKey)|\(trimmedEventId)|\(trimmedType)")
        }
        if !trimmedReactCli.isEmpty {
            if !trimmedMsg.isEmpty {
                candidateDedupKeys.append("\(dedupConv)|\(trimmedMsg)|cli:\(trimmedReactCli)|\(trimmedType)")
            }
            if !trimmedCli.isEmpty && trimmedCli != trimmedMsg {
                candidateDedupKeys.append("\(dedupConv)|\(trimmedCli)|cli:\(trimmedReactCli)|\(trimmedType)")
            }
        }
        if candidateDedupKeys.contains(where: { seenReactionEventIds.contains($0) }) {
            return
        }
        await recordSeenReactionKeys(candidateDedupKeys)

        let myUid = profile?.userId ?? ""
        let sanitizedMyUid = ZaloWireParser.sanitizeProfileUid(myUid) ?? ZaloWireParser.stripUserPrefix(myUid)
        let cleanSender = ZaloWireParser.stripUserPrefix(senderId)
        if cleanSender == "-1" { return }
        let sanitizedSender = ZaloWireParser.sanitizeProfileUid(cleanSender)
        let isMe = (!myUid.isEmpty && (cleanSender == myUid || sanitizedSender == sanitizedMyUid))
            || cleanSender == "0"
            || cleanSender.isEmpty

        if !isMe {
            let canonicalActor = sanitizedSender ?? cleanSender
            if !canonicalActor.isEmpty,
               !trimmedWireSenderName.isEmpty,
               trimmedWireSenderName != ReactionDetail.unknownName,
               trimmedWireSenderName != canonicalActor {
                let existing = lookupPersonInfo(canonicalActor)
                if existing == nil || existing?.name.isEmpty == true || existing?.name == canonicalActor {
                    let existingAvatar = existing?.avatar ?? cachedProfiles[canonicalActor]?.avatar ?? ""
                    cachedProfiles[canonicalActor] = ZaloWebKitMigrator.CachedProfile(name: trimmedWireSenderName, avatar: existingAvatar)
                }
            }
        }

        let now = Date(timeIntervalSince1970: Double(nowMs()) / 1000.0)
        pendingLocalReactions.removeAll { now.timeIntervalSince($0.createdAt) > 20 }
        if isMe, let matchIdx = pendingLocalReactions.firstIndex(where: { pending in
            guard pending.convId == trimmedConv || pending.convId == sanitizedConv else { return false }
            let msgMatches = (!trimmedMsg.isEmpty && (pending.msgId == trimmedMsg || pending.cliMsgId == trimmedMsg))
                || (!trimmedCli.isEmpty && (pending.msgId == trimmedCli || pending.cliMsgId == trimmedCli))
            guard msgMatches else { return false }
            if !trimmedReactCli.isEmpty && pending.reactClientId == trimmedReactCli {
                return true
            }
            return pending.rType == trimmedType
        }) {
            pendingLocalReactions.remove(at: matchIdx)
            return
        }

        func matchesMessage(_ m: ChatMessage) -> Bool {
            if !trimmedMsg.isEmpty && (m.id == trimmedMsg || m.clientId == trimmedMsg) {
                return true
            }
            if !trimmedCli.isEmpty && (m.id == trimmedCli || m.clientId == trimmedCli) {
                return true
            }
            return false
        }

        let memoryConvKey: String? = {
            if messages[trimmedConv]?.contains(where: matchesMessage) == true { return trimmedConv }
            if sanitizedConv != trimmedConv, messages[sanitizedConv]?.contains(where: matchesMessage) == true { return sanitizedConv }
            return nil
        }()

        if let convKey = memoryConvKey,
           var list = messages[convKey],
           let idx = list.firstIndex(where: matchesMessage) {
            var msg = list[idx]
            Self.mutateReactions(
                &msg.reactions,
                actorUid: cleanSender,
                myUid: myUid,
                isMe: isMe,
                rType: trimmedType,
                rIcon: trimmedIcon,
                allowDuplicateSameUser: !trimmedEventId.isEmpty,
                nameLookup: { [weak self] uid in
                    self?.lookupPersonInfo(uid)?.name ?? ""
                }
            )
            list[idx] = msg
            messages[convKey] = list
            coreLifecycle.core?.writeThroughUpsertMessage(msg: ChatMessageRecord(message: msg), replacingClientId: nil)
            if let stored = ZaloWireParser.encodeChatMessage(msg) {
                try? await sqliteStore?.saveMessages([stored], preserveExistingReactions: false)
            }
            return
        }

        if let store = sqliteStore {
            let convCandidates = (sanitizedConv == trimmedConv) ? [trimmedConv] : [trimmedConv, sanitizedConv]
            var storedRow: DecodedMessageRow?
            for candidateConv in convCandidates where storedRow == nil {
                if !trimmedMsg.isEmpty {
                    storedRow = try? await store.decodedMessage(convId: candidateConv, idOrClientId: trimmedMsg)
                }
                if storedRow == nil && !trimmedCli.isEmpty {
                    storedRow = try? await store.decodedMessage(convId: candidateConv, idOrClientId: trimmedCli)
                }
            }
            if var decoded = storedRow?.message {
                Self.mutateReactions(
                    &decoded.reactions,
                    actorUid: cleanSender,
                    myUid: myUid,
                    isMe: isMe,
                    rType: trimmedType,
                    rIcon: trimmedIcon,
                    allowDuplicateSameUser: !trimmedEventId.isEmpty,
                    nameLookup: { [weak self] uid in
                        self?.lookupPersonInfo(uid)?.name ?? ""
                    }
                )
                if let updated = ZaloWireParser.encodeChatMessage(decoded) {
                    try? await store.saveMessages([updated], preserveExistingReactions: false)
                }
            }
        }
    }

    @discardableResult
    internal func applyRemoteRecall(
        convId: String,
        msgId: String,
        cliMsgId: String,
        updateConversationPreview: Bool = true,
        persistConversations: Bool = true
    ) async -> ConvPreviewOverrideRecord? {
        if let core = coreLifecycle.core {
            let ev: ParsedWireEvent = .undo(convId: convId, msgId: msgId, cliMsgId: cliMsgId)
            _ = try? await core.applyParsedEventsDirect(
                events: ZaloWireParser.wireEvents(from: [ev]),
                incrementUnread: false,
                notifyIncoming: false,
                persistConversations: updateConversationPreview && persistConversations
            )
            await waitForMirrorVersion(core.currentVersion())
            return nil
        }
        guard traceU4Host("apply_remote_recall", args: [
            "conv_id": convId,
            "msg_id": msgId,
            "cli_msg_id": cliMsgId,
        ]) else {
            return nil
        }
        let targetId = !msgId.isEmpty ? msgId : cliMsgId
        guard !convId.isEmpty, !targetId.isEmpty else { return nil }

        var foundInMemory = false
        var recalledLast: (targetDateMs: Int64, fromMe: Bool)?
        if var list = messages[convId],
           let idx = list.firstIndex(where: {
               (!msgId.isEmpty && ($0.id == msgId || $0.clientId == msgId))
                   || (!cliMsgId.isEmpty && ($0.clientId == cliMsgId || $0.id == cliMsgId))
           }) {
            foundInMemory = true
            let recalledId = list[idx].id
            let wasLast = (idx == list.count - 1)
            let msgDateMs = Int64((list[idx].date.timeIntervalSince1970 * 1000).rounded())
            let msgFromMe = list[idx].isMine

            list[idx].kind = .recalled
            list[idx].text = ""
            list[idx].reactions = []
            list[idx].quote = nil
            list[idx].cardButtons = []
            list[idx].menu.recall = false
            list[idx].menu.forward = .hidden
            list[idx].menu.pin = false
            list[idx].menu.star = nil
            list[idx].menu.starred = false
            messages[convId] = list
            coreLifecycle.core?.writeThroughUpsertMessage(msg: ChatMessageRecord(message: list[idx]), replacingClientId: nil)

            if cachedStarredIds.remove(recalledId) != nil {
                try? await sqliteStore?.setPreferenceStrings(key: "starredIds", value: Array(cachedStarredIds))
            }

            if wasLast {
                recalledLast = (msgDateMs, msgFromMe)
            }
        }

        try? await sqliteStore?.markRecalled(convId: convId, id: targetId, cliMsgId: cliMsgId)

        if !foundInMemory,
           let latest = try? await sqliteStore?.messages(convId: convId, limit: 1).last,
           latest.kindTag == "recalled",
           (latest.id == targetId
               || latest.clientId == targetId
               || (!cliMsgId.isEmpty && (latest.id == cliMsgId || latest.clientId == cliMsgId))) {
            recalledLast = (latest.tsMs, latest.isMine)
        }

        let override: ConvPreviewOverrideRecord? = recalledLast.map { targetMs, fromMe in
            ConvPreviewOverrideRecord(
                convId: convId,
                targetDateMs: targetMs,
                preview: ConversationPreviewRecord(
                    text: "Tin nhắn đã được thu hồi",
                    dateMs: targetMs,
                    fromMe: fromMe
                )
            )
        }
        if updateConversationPreview, let override {
            await commitPreviewOverrideToCore(override, persistConversations: persistConversations)
        }
        return override
    }

    @discardableResult
    internal func applyRemoteDelete(
        convId: String,
        msgId: String,
        cliMsgId: String,
        updateConversationPreview: Bool = true,
        persistConversations: Bool = true
    ) async -> ConvPreviewOverrideRecord? {
        if let core = coreLifecycle.core {
            let ev: ParsedWireEvent = .delete(convId: convId, msgId: msgId, cliMsgId: cliMsgId)
            _ = try? await core.applyParsedEventsDirect(
                events: ZaloWireParser.wireEvents(from: [ev]),
                incrementUnread: false,
                notifyIncoming: false,
                persistConversations: updateConversationPreview && persistConversations
            )
            await waitForMirrorVersion(core.currentVersion())
            return nil
        }
        guard traceU4Host("apply_remote_delete", args: [
            "conv_id": convId,
            "msg_id": msgId,
            "cli_msg_id": cliMsgId,
        ]) else {
            return nil
        }
        let targetId = !msgId.isEmpty ? msgId : cliMsgId
        guard !convId.isEmpty, !targetId.isEmpty else { return nil }

        var deletedTsMs: Int64?
        var memLatest: ConversationPreviewRecord?
        if var list = messages[convId] {
            for m in list where
                m.id == targetId
                || m.clientId == targetId
                || (!cliMsgId.isEmpty && (m.id == cliMsgId || m.clientId == cliMsgId)) {
                let ts = Int64((m.date.timeIntervalSince1970 * 1000).rounded())
                deletedTsMs = deletedTsMs.map { max($0, ts) } ?? ts
            }
            let removedIds = list.filter {
                $0.id == targetId
                    || $0.clientId == targetId
                    || (!cliMsgId.isEmpty && ($0.id == cliMsgId || $0.clientId == cliMsgId))
            }.map(\.id)
            list.removeAll {
                $0.id == targetId
                    || $0.clientId == targetId
                    || (!cliMsgId.isEmpty && ($0.id == cliMsgId || $0.clientId == cliMsgId))
            }
            messages[convId] = list
            if !removedIds.isEmpty {
                coreLifecycle.core?.writeThroughRemoveMessages(convId: convId, ids: removedIds)
            }
            if let last = list.last {
                memLatest = ConversationPreviewRecord(
                    text: Self.messagePreviewLabel(last),
                    dateMs: Int64((last.date.timeIntervalSince1970 * 1000).rounded()),
                    fromMe: last.isMine
                )
            }
        }

        if deletedTsMs == nil {
            if let existing = try? await sqliteStore?.message(convId: convId, idOrClientId: targetId) {
                deletedTsMs = existing.tsMs
            } else if !cliMsgId.isEmpty,
                      let existing = try? await sqliteStore?.message(convId: convId, idOrClientId: cliMsgId) {
                deletedTsMs = existing.tsMs
            }
        }


        try? await sqliteStore?.deleteMessage(convId: convId, id: targetId)
        if !cliMsgId.isEmpty, cliMsgId != targetId {
            try? await sqliteStore?.deleteMessage(convId: convId, id: cliMsgId)
        }

        var storeLatest: ConversationPreviewRecord?
        if let row = try? await sqliteStore?.messages(convId: convId, limit: 1).last {
            if let decoded = ZaloWireParser.decodeStoredMessage(row) {
                storeLatest = ConversationPreviewRecord(
                    text: Self.messagePreviewLabel(decoded),
                    dateMs: Int64((decoded.date.timeIntervalSince1970 * 1000).rounded()),
                    fromMe: decoded.isMine
                )
            } else {
                let text = row.kindTag == "recalled" ? "Tin nhắn đã được thu hồi" : row.text
                storeLatest = ConversationPreviewRecord(
                    text: text,
                    dateMs: row.tsMs,
                    fromMe: row.isMine
                )
            }
        }

        guard let targetMs = deletedTsMs else { return nil }
        let bestRemaining: ConversationPreviewRecord? = {
            switch (memLatest, storeLatest) {
            case let (a?, b?):
                return (a.dateMs ?? 0) >= (b.dateMs ?? 0) ? a : b
            case let (a?, nil):
                return a
            case let (nil, b?):
                return b
            case (nil, nil):
                return nil
            }
        }()
        if let remDate = bestRemaining?.dateMs, remDate > targetMs {
            return nil
        }

        let override = ConvPreviewOverrideRecord(
            convId: convId,
            targetDateMs: targetMs,
            preview: bestRemaining
        )
        if updateConversationPreview {
            await commitPreviewOverrideToCore(override, persistConversations: persistConversations)
        }
        return override
    }

    nonisolated static func listOrder(_ conversations: [ConversationSummary]) -> [ConversationSummary] {
        sortConversationsOrder(items: conversations.map(\.coreRecord), activityRanks: [])
            .map(ConversationSummary.init(coreRecord:))
    }
}

// MARK: - Per-conversation reads for views

extension ZaloEngine {
    /// `messages[id]`, observed for this conversation only.
    func messages(in id: String) -> [ChatMessage]? {
        messageSignal.track(id)
        return _messages[id]
    }

    /// `hasMoreHistory[id]`, observed for this conversation only.
    func hasMoreHistory(in id: String) -> Bool? {
        hasMoreSignal.track(id)
        return _hasMoreHistory[id]
    }

    /// Who is typing in `id` (`typing[id]`), observed for this conversation only.
    func typingStatus(in id: String) -> TypingStatus? {
        typingSignal.track(id)
        return _typing[id]
    }
}
