import Foundation
import OlazCore

// "Nhóm chung" on a profile and "Gợi ý kết bạn" in Danh bạ, thin glue over `olaz-core` (`suggestions.rs`).

/// One "Gợi ý kết bạn" card (official `recommItems` with `recommType == 1`).
struct FriendSuggestion: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let zaloName: String
    let avatar: URL?
    /// How the server found this person; also the request source of "Kết bạn".
    let source: Int64
    let recommSrc: Int64
    let recommType: Int64
    /// Raw ids of the groups you share.
    let groupIds: [String]
    /// "Có thể bạn quen", "Bạn đã lưu số điện thoại"… (may be empty).
    let sourceText: String
    /// Official greeting prefilled in the request form.
    let defaultMessage: String

    init(record r: FriendSuggestionRecord) {
        id = r.uid
        name = r.name.isEmpty ? "Người dùng Zalo" : r.name
        zaloName = r.zaloName
        avatar = r.avatar.isEmpty ? nil : URL(string: r.avatar)
        source = r.source
        recommSrc = r.recommSrc
        recommType = r.recommType
        groupIds = r.groupIds
        sourceText = r.sourceText
        defaultMessage = r.defaultMessage
    }
}

extension ZaloEngine {
    /// Official `onLoadRecommendFriendList`: a failed load keeps what is shown.
    func loadFriendSuggestions() async {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.loadFriendSuggestions(myName: profile?.displayName ?? "") else { return }
        if let log = res.log { EngineLog.shared.write(log) }
        if let items = res.items { friendSuggestions = items.map(FriendSuggestion.init(record:)) }
    }

    /// Groups of `rawIds` that this account knows and has not hidden (official `checkHiddenChatByPureGroupId`).
    func sharedGroups(_ rawIds: [String]) -> [ContactsState.Group] {
        let byId = Dictionary(contacts.groups.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        return rawIds.compactMap { raw in
            let id = raw.hasPrefix("g") ? raw : "g\(raw)"
            guard let group = byId[id], !conversationActions.isHidden(id) else { return nil }
            return group
        }
    }

    /// "Nhóm chung" with `uid` (official `getProfileExtra(...).groupIds`); nil when it could not be read.
    func mutualGroups(with uid: String) async -> [ContactsState.Group]? {
        guard let core = await ensureCoreEngine(),
              let ids = try? await core.mutualGroupIds(uid: uid) else { return nil }
        return sharedGroups(ids)
    }

    /// "Bỏ qua": the card leaves the list once the server accepted. Returns the error text, nil on success.
    func dismissFriendSuggestion(_ suggestion: FriendSuggestion) async -> String? {
        guard let core = await ensureCoreEngine() else { return "Không thể bỏ qua gợi ý này, vui lòng thử lại" }
        guard let res = try? await core.removeFriendSuggestion(
            uid: suggestion.id, recommSrc: suggestion.recommSrc, recommType: suggestion.recommType) else {
            return "Không thể bỏ qua gợi ý này, vui lòng thử lại"
        }
        if let log = res.log { EngineLog.shared.write(log) }
        guard res.ok else { return res.text }
        friendSuggestions?.removeAll { $0.id == suggestion.id }
        return nil
    }

    /// "Kết bạn" from a suggestion; on success the card leaves the list and "Đã gửi" is read again.
    func sendSuggestedFriendRequest(_ suggestion: FriendSuggestion, message: String) async -> (ok: Bool, text: String) {
        let failed = "Yêu cầu kết bạn không thành công"
        guard let core = await ensureCoreEngine(),
              let res = try? await core.sendSuggestedFriendRequest(
                uid: suggestion.id, message: message, source: suggestion.source) else { return (false, failed) }
        if let log = res.log { EngineLog.shared.write(log) }
        if res.ok {
            friendSuggestions?.removeAll { $0.id == suggestion.id }
            await performContactsSync()
        }
        return (res.ok, res.text ?? (res.ok ? "" : failed))
    }
}
