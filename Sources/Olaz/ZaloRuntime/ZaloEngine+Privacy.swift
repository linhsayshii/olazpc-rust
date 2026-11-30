import Foundation
import OlazCore

/// Account privacy settings (official `PrivacySettingsConfig`, `getSettings` / `setSettings` on the auth host). The
/// requests and rules live in `olaz-api` / `olaz-core` (`features`, ADR-033); `engine.privacy` is a view cache assigned
/// only from their results.
enum PrivacyKey: String, CaseIterable, Sendable {
    case showOnlineStatus = "show_online_status"
    case displaySeenStatus = "display_seen_status"

    var title: String {
        switch self {
        case .showOnlineStatus: "Hiển thị trạng thái truy cập"
        case .displaySeenStatus: "Hiện trạng thái \"Đã xem\""
        }
    }
}

extension ZaloEngine {
    private static func privacyMap(_ entries: [PrivacyEntryRecord]) -> [PrivacyKey: Bool] {
        Dictionary(entries.compactMap { e in PrivacyKey(rawValue: e.key).map { ($0, e.on) } }, uniquingKeysWith: { _, new in new })
    }

    private var privacyEntries: [PrivacyEntryRecord]? {
        privacy.map { $0.map { PrivacyEntryRecord(key: $0.key.rawValue, on: $0.value) } }
    }

    func loadPrivacy() async {
        guard let core = await ensureCoreEngine(),
              let entries = try? await core.loadPrivacy(current: privacyEntries) else { return }
        privacy = Self.privacyMap(entries)
    }

    func setPrivacy(_ key: PrivacyKey, on: Bool) async {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.setPrivacy(current: privacyEntries, key: key.rawValue, on: on) else { return }
        if let log = res.log { EngineLog.shared.write(log) }
        privacy = res.settings.map(Self.privacyMap)
    }
}
