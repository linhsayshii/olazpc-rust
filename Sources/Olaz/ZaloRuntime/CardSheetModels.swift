import Foundation

// Models of the alias ("Đặt tên gợi nhớ") and group invite sheets.

/// Official `groupLinkRegEx`: `^https?://(zaloapp.com|zalo.me)/g/`.
enum GroupInviteLink {
    static func isInvite(_ url: URL?) -> Bool {
        guard let url = WebLink.sanitized(url), let host = url.host?.lowercased(), host == "zalo.me" || host == "zaloapp.com" else { return false }
        return url.path.hasPrefix("/g/")
    }
}

/// The pre-filled "Đặt tên gợi nhớ" dialog (official EDIT_ALIAS).
struct AliasDraft: Equatable, Sendable {
    var uid: String
    var name: String
    /// The card's `suggestName` (the dialog's initial text).
    var suggest: String
    var placeholder: String
    /// Official input limit: `group_config.max_group_name_length` (UTF-16 units).
    var max: Int
    /// Whether an alias is set now (nil = unknown). An empty confirm removes it.
    var hasAlias: Bool?

    static let fallbackMax = 50

    /// Control characters 0-7 are stripped, as the official `stripInvalidChar` does.
    static func sanitized(_ text: String) -> String {
        String(String.UnicodeScalarView(text.unicodeScalars.filter { $0.value > 7 }))
    }

    /// Official Vietnamese menu / dialog label (`pc-dist/lazy/lang-vi.bd6430df3fbb9dc6dc93.js` @ 324655 `STR_RENAME_ALIAS`).
    static let menuTitle = "Đặt tên gợi nhớ"

    /// Official visibility rule (`pc-dist/compact-app-pc.cfeba43a9a8e4e40dda3.js` @ 3062897, 20725899, 579492, 10632573):
    /// shown only for a normal 1-1 friend — hidden for groups, self, Cloud của tôi (`sendToMeId`),
    /// Official Accounts, and strangers (`enable_stranger_alias` defaults off; server rejects strangers with error 239).
    static func canEditAlias(
        uid: String,
        isGroup: Bool,
        myUid: String?,
        selfConversationId: String?,
        isFriend: Bool,
        isOfficialAccount: Bool = false
    ) -> Bool {
        guard !isGroup, isFriend, !isOfficialAccount else { return false }
        let trimmed = uid.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !ZaloWireParser.isGroupId(trimmed) else { return false }
        let clean = ZaloWireParser.normalizeContactUid(trimmed)
        guard !clean.isEmpty else { return false }
        if let myUid {
            let cleanMe = ZaloWireParser.normalizeContactUid(myUid)
            if !cleanMe.isEmpty, clean == cleanMe { return false }
        }
        if let selfConversationId, !selfConversationId.isEmpty {
            let cleanSelfConv = ZaloWireParser.normalizeContactUid(selfConversationId)
            if trimmed == selfConversationId || (!cleanSelfConv.isEmpty && clean == cleanSelfConv) {
                return false
            }
        }
        return true
    }

    /// Builds a pre-filled `AliasDraft` for a 1-1 contact using the official fallback length limit unless overridden.
    static func forContact(
        uid: String,
        displayName: String,
        zaloName: String = "",
        currentAlias: String? = nil,
        max: Int = fallbackMax
    ) -> AliasDraft {
        let cleanUid = ZaloWireParser.normalizeContactUid(uid)
        let trimmedAlias = (currentAlias ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let hasAlias = !trimmedAlias.isEmpty
        let limit = max > 0 ? min(max, 200) : fallbackMax
        let baseName = !zaloName.isEmpty ? zaloName : displayName
        let effectiveName = baseName.isEmpty ? displayName : baseName
        let suggest = hasAlias ? sanitized(trimmedAlias).prefixUTF16(limit) : ""
        let placeholder = effectiveName.isEmpty ? "Nhập tên gợi nhớ" : effectiveName
        return AliasDraft(
            uid: cleanUid,
            name: effectiveName,
            suggest: suggest,
            placeholder: placeholder,
            max: limit,
            hasAlias: hasAlias
        )
    }
}

/// The group an invite link points at (official `getGroupInfoByLink`).
struct GroupInvitePreview: Equatable, Sendable {
    enum State: Sendable { case preview, member, error }

    struct Member: Identifiable, Equatable, Sendable {
        var id: String
        var name: String
        var avatar: URL?
        var admin: Bool
    }

    var state: State = .error
    /// Conversation id with its "g" prefix.
    var groupId = ""
    var name = ""
    var avatar: URL?
    var totalMember = 0
    var desc = ""
    var community = false
    var creatorName = ""
    var members: [Member] = []
    /// Why there is no preview; "" when the server gave no reason.
    var text = ""
}

/// Result of "Tham gia" on a group invite.
struct GroupJoinResult: Equatable, Sendable {
    enum State: Sendable { case joined, pending, already, error }
    var state: State = .error
    var groupId = ""
    var text = ""
}
