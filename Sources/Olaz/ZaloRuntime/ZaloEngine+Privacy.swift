import Foundation
import OlazCore

/// Account privacy settings (official `PrivacySettingsConfig`, `getSettings` / `setSettings` on the auth host). The
/// requests and rules live in `olaz-api` / `olaz-core` (`features`, ADR-033); `engine.privacy` is a view cache assigned
/// only from their results. A toggle is 0/1; a picker holds the official option value (`options`).
enum PrivacyKey: String, CaseIterable, Sendable {
    case viewBirthday = "view_birthday"
    case showOnlineStatus = "show_online_status"
    case displaySeenStatus = "display_seen_status"
    case receiveMessage = "receive_message"
    case acceptStrangerCall = "accept_stranger_call"
    case addFriendViaPhone = "add_friend_via_phone"
    case addFriendViaQR = "add_friend_via_qr"
    case addFriendViaGroup = "add_friend_via_group"
    case addFriendViaContact = "add_friend_via_contact"
    case displayOnRecommendFriend = "display_on_recommend_friend"

    /// Official `STR_PRIVACY_*` labels.
    var title: String {
        switch self {
        case .viewBirthday: "Hiện ngày sinh"
        case .showOnlineStatus: "Hiển thị trạng thái truy cập"
        case .displaySeenStatus: "Hiện trạng thái \"Đã xem\""
        case .receiveMessage: "Cho phép nhắn tin"
        case .acceptStrangerCall: "Cho phép gọi điện"
        case .addFriendViaPhone: "Cho phép người lạ tìm thấy và kết bạn qua số điện thoại"
        case .addFriendViaQR: "Mã QR của tôi"
        case .addFriendViaGroup: "Nhóm chung"
        case .addFriendViaContact: "Danh thiếp Zalo"
        case .displayOnRecommendFriend: "Gợi ý \"Có thể bạn quen\""
        }
    }

    /// Picker choices in the official order (`value`, label); empty for a toggle.
    var options: [(value: Int, label: String)] {
        switch self {
        case .viewBirthday: [(0, "Không hiện"), (1, "Hiện đầy đủ ngày, tháng, năm"), (2, "Chỉ hiện ngày, tháng")]
        case .receiveMessage: [(1, "Tất cả mọi người"), (2, "Bạn bè")]
        case .acceptStrangerCall: [(2, "Bạn bè"), (4, "Bạn bè và người lạ từng liên hệ"), (3, "Tất cả mọi người")]
        default: []
        }
    }
}

extension ZaloEngine {
    private static func privacyMap(_ entries: [PrivacyEntryRecord]) -> [PrivacyKey: Int] {
        Dictionary(entries.compactMap { e in PrivacyKey(rawValue: e.key).map { ($0, Int(e.value)) } }, uniquingKeysWith: { _, new in new })
    }

    private var privacyEntries: [PrivacyEntryRecord]? {
        privacy.map { $0.map { PrivacyEntryRecord(key: $0.key.rawValue, value: Int64($0.value)) } }
    }

    func loadPrivacy() async {
        guard let core = await ensureCoreEngine(),
              let entries = try? await core.loadPrivacy(current: privacyEntries) else { return }
        privacy = Self.privacyMap(entries)
    }

    func setPrivacy(_ key: PrivacyKey, value: Int) async {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.setPrivacy(current: privacyEntries, key: key.rawValue, value: Int64(value)) else { return }
        if let log = res.log { EngineLog.shared.write(log) }
        privacy = res.settings.map(Self.privacyMap)
    }
}
