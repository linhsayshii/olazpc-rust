import Foundation

// zCloud ("Zalo Cloud" sidebar tab of the official client): storage quota & usage, plan, browsing the media /
// files stored in the cloud, download, delete, auto-free-up setting. Bridged to `HostScripts/zcloud-adapter.js`
// (`window.__zaloCloud`; posts {page:'main', zcloud:{…}} — each key replaces that section). Every call runs through
// the official client's own cloud services (see the adapter header).

enum CloudItemKind: String, Sendable, CaseIterable {
    case photo, video, file, voice, other

    var title: String {
        switch self {
        case .photo: "Ảnh"
        case .video: "Video"
        case .file: "File"
        case .voice: "Tin nhắn thoại"
        case .other: "Khác"
        }
    }

    var symbol: String {
        switch self {
        case .photo: "photo.fill"
        case .video: "play.rectangle.fill"
        case .file: "doc.fill"
        case .voice: "waveform"
        case .other: "questionmark.square.fill"
        }
    }
}

/// One media / file item stored in zCloud, as the official ZCloud table describes it.
struct CloudItem: Identifiable, Hashable, Sendable {
    /// Official `zKey`; the adapter resolves items by it.
    let id: String
    let kind: CloudItemKind
    let conversationId: String
    let conversationName: String
    let size: Int64
    let date: Date?
    /// File name as sent (empty for photos / videos / voice messages).
    let title: String
    let ext: String
    let duration: TimeInterval
    let width: Int
    let height: Int
}

struct CloudPage: Sendable {
    var items: [CloudItem] = []
    var hasMore = false
    var error: String?
}

/// Bytes per category (official usage legend: Ảnh / Video / File / Tin nhắn thoại).
struct CloudBreakdown: Equatable, Sendable {
    var photo: Int64 = 0
    var video: Int64 = 0
    var file: Int64 = 0
    var voice: Int64 = 0
    var total: Int64 { photo + video + file + voice }

    func bytes(_ kind: CloudItemKind) -> Int64 {
        switch kind {
        case .photo: photo
        case .video: video
        case .file: file
        case .voice: voice
        case .other: 0
        }
    }
}

struct CloudState: Equatable {
    enum PlanKind: String, Sendable {
        /// Paid zCloud subscription.
        case paid
        /// Free "Cloud của tôi" only.
        case free
        /// Subscription lapsed, data still downloadable for a while.
        case grace
        /// Free again after the grace period.
        case afterGrace
    }

    struct Plan: Equatable, Sendable {
        var kind: PlanKind
        var name: String
        var quota: Int64
        var usage: Int64
        /// Other family members' usage.
        var family: Int64
        var cloudMedia: Int64
        var messageBackup: Int64
        var myCloud: Int64
        var expireAt: Date?
        /// nil when the server does not say.
        var autoRenew: Bool?
        var months: Int
        /// The personal cloud key (from the phone) is available, so contents can be decrypted.
        var hasKey: Bool
        /// What the phone's storage settings back up automatically (cloud-settings `opt_in`).
        var backupMedia: Bool
        var backupMyCloud: Bool
        var backupMessages: Bool
        var fileLimit: Int64

        var remaining: Int64 { max(0, quota - usage - family) }
        var isPaid: Bool { kind == .paid || kind == .grace }
    }

    struct Conversation: Identifiable, Hashable, Sendable {
        let id: String
        let name: String
        let avatar: URL?
        let isGroup: Bool
        let total: Int64
        let lastActivity: Date?
    }

    struct Settings: Equatable, Sendable {
        var offloadEnabled = false
        /// Plan, cloud key and server flag all allow the feature.
        var offloadAvailable = false
        var lastOffloadAt: Date?
        var lastOffloadSize: Int64 = 0
        var ttlDays = 0
    }

    var plan: Plan?
    var media = CloudBreakdown()
    var myCloudTypes = CloudBreakdown()
    var conversations: [Conversation] = []
    var settings = Settings()
    /// Bumped by the adapter whenever cloud items were added / removed.
    var changed = 0
    var loaded = false
    /// False when the official hidden-chat lookup was not found: conversation-grouped data is withheld (fail closed).
    var hiddenLookup = true
    /// Official My Cloud (send-to-me) conversation id.
    var selfId: String?
}

enum CloudFetch: Sendable {
    case ready(CloudFile)
    case expired
    case failed(String)
}

/// A cloud item downloaded (through the official path) to the official zCloud cache.
struct CloudFile: Sendable {
    let url: URL
    let kind: CloudItemKind
    let title: String
    let ext: String
    let size: Int64
    let date: Date?
}

struct CloudActionResult: Sendable {
    var ok: Bool
    /// Keys actually deleted / not deleted (delete only).
    var deleted: [String] = []
    var failed: [String] = []
    var error: String?
}

extension ZaloEngine {
    // MARK: Actions

    /// `backfill`: then walk the whole "Cloud của tôi" history into the store in the background (launch and the
    /// zCloud tab), like the official client's "get full" job.
    func refreshCloud(backfill: Bool = false) {
        guard traceU4Host("refresh_cloud") else {
            return
        }
        guard let core = coreLifecycle.core else { return }
        cloudRefreshTask = Task { [weak self] in
            if let version = try? await core.refreshCloudAsync() {
                if backfill { core.startCloudBackfill() }
                await self?.waitForMirrorVersion(version)
            }
        }
    }

    func performRefreshCloud() async {
        guard let core = coreLifecycle.core else { return }
        if let version = try? await core.refreshCloudAsync() {
            await waitForMirrorVersion(version)
        }
    }

    func cloudList(conversationId: String?, kind: CloudItemKind?, sortBySize: Bool, ascending: Bool, offset: Int, limit: Int = 60) async -> CloudPage {
        guard let core = coreLifecycle.core else { return CloudPage(items: [], hasMore: false, error: "Không đọc được dữ liệu zCloud từ bộ nhớ cục bộ.") }
        if let record = try? await core.cloudList(
            convId: conversationId,
            kind: kind?.coreRecord,
            sortBySize: sortBySize,
            ascending: ascending,
            offset: Int64(offset),
            limit: Int64(limit)
        ) {
            return CloudPage(coreRecord: record)
        }
        return CloudPage(items: [], hasMore: false, error: "Không đọc được dữ liệu zCloud từ bộ nhớ cục bộ.")
    }

    func cloudThumbnail(for key: String) async -> MediaResolution {
        guard let core = coreLifecycle.core else { return .unavailable }
        guard let record = try? await core.cloudThumbnail(key: key) else { return .unavailable }
        return MediaResolution(coreRecord: record)
    }

    func cloudFetch(_ key: String) async -> CloudFetch {
        guard let core = coreLifecycle.core else { return .failed("Không tải được nội dung này lúc này. Vui lòng thử lại sau.") }
        guard let record = try? await core.cloudFetch(key: key) else {
            return .failed("Không tải được nội dung này lúc này. Vui lòng thử lại sau.")
        }
        return CloudFetch(coreRecord: record)
    }

    func cloudDelete(_ keys: [String]) async -> CloudActionResult {
        guard let core = coreLifecycle.core else { return CloudActionResult(ok: false, deleted: [], failed: keys) }
        guard let record = try? await core.cloudDelete(keys: keys) else {
            await waitForCoreMirrorDrain()
            return CloudActionResult(ok: false, deleted: [], failed: keys)
        }
        await waitForCoreMirrorDrain()
        return CloudActionResult(coreRecord: record)
    }

    func cloudSetOffload(_ enabled: Bool) async -> CloudActionResult {
        guard let core = coreLifecycle.core else { return CloudActionResult(ok: false, error: "Tự động giải phóng dung lượng zCloud hiện chưa được hỗ trợ trên Olaz. Vui lòng quản lý trên Zalo điện thoại.") }
        guard let record = try? await core.cloudSetOffload(enabled: enabled) else {
            await waitForCoreMirrorDrain()
            return CloudActionResult(
                ok: false,
                error: "Tự động giải phóng dung lượng zCloud hiện chưa được hỗ trợ trên Olaz. Vui lòng quản lý trên Zalo điện thoại."
            )
        }
        await waitForCoreMirrorDrain()
        return CloudActionResult(coreRecord: record)
    }

    func resetCloud() {
        cloud = CloudState()
        coreLifecycle.core?.resetCloud()
        CloudThumbnails.shared.reset()
        CloudFiles.purgeAll()
    }
}
