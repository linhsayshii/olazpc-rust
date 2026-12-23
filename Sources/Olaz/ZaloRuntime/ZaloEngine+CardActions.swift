import AppKit
import Foundation
import OlazCore

// Card buttons (e-card actions, suggested stickers, contact card, info-message links, reminder cards), delegated to
// `olaz-core` (U16). Requests start only after a click or when a card is shown.
// Message content never goes to the log.
extension ZaloEngine {
    func performCardAction(in conversationId: String, message messageId: String, ref: String) async -> CardActionOutcome {
        guard let core = await ensureCoreEngine() else {
            return .unsupported(CardActionOutcome.defaultUnsupported)
        }
        if let existing = messages[conversationId], !existing.isEmpty {
            core.writeThroughReplaceWindow(convId: conversationId, messages: existing.map(ChatMessageRecord.init(message:)))
        }
        guard let rec = try? await core.performCardAction(
            convId: conversationId,
            msgId: messageId,
            actionRef: ref
        ) else {
            return .unsupported(CardActionOutcome.defaultUnsupported)
        }
        await waitForMirrorVersion(core.currentVersion())
        return CardActionOutcome(coreRecord: rec)
    }

    nonisolated internal static func mapCardActionOutcomeToRecord(_ outcome: CardActionOutcome) -> CardActionOutcomeRecord {
        switch outcome {
        case .done: .done
        case .unsupported(let text): .unsupported(text: text)
        case .locked(let text): .locked(text: text)
        case .failed(let text): .failed(text: text)
        case .pending(let text): .pending(text: text)
        }
    }

    func resetCardState() {
        reminderWatchTimerTasks.values.forEach { $0.cancel() }
        reminderWatchTimerTasks.removeAll()
        coreLifecycle.core?.resetCardState()
    }

    func suggestedStickers(in conversationId: String, message messageId: String) async -> [SuggestedSticker] {
        guard let core = await ensureCoreEngine() else { return [] }
        if let existing = messages[conversationId], !existing.isEmpty {
            core.writeThroughReplaceWindow(convId: conversationId, messages: existing.map(ChatMessageRecord.init(message:)))
        }
        guard let rows = try? await core.suggestedStickers(convId: conversationId, msgId: messageId) else {
            return []
        }
        return rows.compactMap { row in
            guard let url = URL(string: row.url) else { return nil }
            return SuggestedSticker(ref: row.stickerRef, url: url)
        }
    }

    func contactCardState(_ uid: String) async -> (isSelf: Bool, isFriend: Bool) {
        guard let core = await ensureCoreEngine() else {
            let clean = ZaloWireParser.normalizeContactUid(uid)
            let myUid = ZaloWireParser.normalizeContactUid(profile?.userId ?? "")
            return (!clean.isEmpty && clean == myUid, contacts.friends.contains { $0.id == clean })
        }
        pushCoreContactsIfRunning()
        guard let res = try? await core.contactCardState(uid: uid) else {
            return (false, false)
        }
        return (res.isSelf, res.isFriend)
    }

    func contactProfile(_ uid: String) async -> ContactProfile? {
        guard let core = await ensureCoreEngine() else { return nil }
        pushCoreIdentitiesIfRunning()
        pushCoreContactsIfRunning()
        guard let rec = try? await core.contactProfile(uid: uid) else { return nil }
        await waitForMirrorVersion(core.currentVersion())
        return ContactProfile(
            uid: rec.uid,
            name: rec.name,
            zaloName: rec.zaloName,
            avatar: rec.avatar.flatMap { $0.isEmpty ? nil : URL(string: $0) },
            bio: rec.bio,
            isSelf: rec.isSelf,
            isFriend: rec.isFriend,
            isOfficialAccount: rec.isOa
        )
    }

    func prepareFriendRequest(to uid: String, from conversationId: String, via: FriendRequestOrigin) async -> FriendRequestPrep {
        guard let core = await ensureCoreEngine() else { return FriendRequestPrep(state: .error) }
        pushCoreContactsIfRunning()
        let viaRec: FriendRequestOriginRecord = switch via {
        case .add: .add
        case .card: .card
        case .none: .none
        }
        guard let rec = try? await core.prepareFriendRequest(uid: uid, convId: conversationId, via: viaRec) else {
            return FriendRequestPrep(state: .error)
        }
        let state = FriendRequestPrep.State(rawValue: rec.state) ?? .error
        let limit = max(1, min(Int(rec.maxMessage), 500))
        return FriendRequestPrep(state: state, defaultMessage: rec.defaultMessage, maxMessage: limit)
    }

    func submitFriendRequest(to uid: String, message: String) async -> (ok: Bool, text: String, pending: Bool) {
        guard let core = await ensureCoreEngine() else {
            return (false, "Không thể gửi lời mời kết bạn.", false)
        }
        guard let rec = try? await core.submitFriendRequest(uid: uid, message: message) else {
            return (false, "Không thể gửi lời mời kết bạn.", false)
        }
        await waitForMirrorVersion(core.currentVersion())
        return (rec.ok, rec.text, rec.pending)
    }

    // MARK: Native sheets of card actions

    /// Whether the "Đặt tên gợi nhớ" entry point should be shown for `id` (1-1 friend only).
    func canEditAlias(for id: String, isGroup: Bool? = nil, isOfficialAccount: Bool = false) -> Bool {
        _ = (contacts, profile)
        let conv = conversations.first { $0.id == id }
        let group = isGroup ?? conv?.isGroup ?? ZaloWireParser.isGroupId(id)
        let clean = ZaloWireParser.normalizeContactUid(id)
        let isFriend = contacts.friends.contains { ZaloWireParser.normalizeContactUid($0.id) == clean }
        return AliasDraft.canEditAlias(
            uid: id,
            isGroup: group,
            myUid: profile?.userId,
            selfConversationId: selfConversationId,
            isFriend: isFriend,
            isOfficialAccount: isOfficialAccount
        )
    }

    /// Builds an `AliasDraft` for a 1-1 contact from current contact & alias state.
    func aliasDraft(for uid: String, fallbackName: String = "", fallbackZaloName: String = "", max: Int = AliasDraft.fallbackMax) -> AliasDraft {
        let clean = ZaloWireParser.normalizeContactUid(uid)
        let friend = contacts.friends.first { ZaloWireParser.normalizeContactUid($0.id) == clean }
        let conv = conversations.first { $0.id == uid || ZaloWireParser.normalizeContactUid($0.id) == clean }
        let currentAlias = cachedAliases[clean] ?? cachedAliases[uid]
        let zaloName = !fallbackZaloName.isEmpty ? fallbackZaloName : (friend?.zaloName ?? "")
        let displayName = friend?.name ?? (fallbackName.isEmpty ? (conv?.displayName ?? "") : fallbackName)
        return AliasDraft.forContact(
            uid: clean,
            displayName: displayName,
            zaloName: zaloName,
            currentAlias: currentAlias,
            max: max
        )
    }

    /// Live display name for a contact, preferring any saved alias and tracking `identityCacheVersion`.
    func aliasDisplayName(for uid: String, fallback: String) -> String {
        _ = identityCacheVersion
        let clean = ZaloWireParser.normalizeContactUid(uid)
        if let alias = cachedAliases[clean], !alias.isEmpty { return alias }
        if let alias = cachedAliases[uid], !alias.isEmpty { return alias }
        return fallback
    }

    func saveAlias(uid: String, name: String) async -> (ok: Bool, text: String) {
        guard let core = await ensureCoreEngine(),
              let rec = try? await core.saveAlias(uid: uid, name: name) else {
            return (false, "Không lưu được tên gợi nhớ.")
        }
        if let v = try? await core.settle() {
            await waitForMirrorVersion(v)
        } else {
            await waitForMirrorVersion(core.currentVersion())
        }
        return (rec.ok, rec.text)
    }

    func groupInvitePreview(_ url: URL) async -> GroupInvitePreview {
        guard let core = await ensureCoreEngine() else { return GroupInvitePreview() }
        pushCoreContactsIfRunning()
        guard let rec = try? await core.groupInvitePreview(url: url.absoluteString) else {
            return GroupInvitePreview()
        }
        var preview = GroupInvitePreview()
        switch rec.state {
        case "member": preview.state = .member
        case "preview": preview.state = .preview
        default:
            preview.text = rec.text
            return preview
        }
        preview.groupId = rec.groupId
        preview.name = rec.name
        preview.avatar = rec.avatar.flatMap { WebLink.sanitized(URL(string: $0)) }
        preview.totalMember = Int(rec.totalMember)
        preview.desc = rec.desc
        preview.community = rec.community
        preview.creatorName = rec.creatorName
        preview.members = rec.members.prefix(12).map {
            .init(id: $0.id, name: $0.name, avatar: $0.avatar.flatMap { WebLink.sanitized(URL(string: $0)) }, admin: $0.admin)
        }
        return preview
    }

    func joinGroup(_ url: URL, previewGroupId: String? = nil) async -> GroupJoinResult {
        guard let core = await ensureCoreEngine() else {
            return GroupJoinResult(state: .error, text: "Vào nhóm không thành công.")
        }
        guard let rec = try? await core.joinGroup(url: url.absoluteString, previewGroupId: previewGroupId) else {
            return GroupJoinResult(state: .error, text: "Vào nhóm không thành công.")
        }
        await waitForMirrorVersion(core.currentVersion())
        let state: GroupJoinResult.State = switch rec.state {
        case "joined": .joined
        case "already": .already
        case "pending": .pending
        default: .error
        }
        return GroupJoinResult(state: state, groupId: rec.groupId, text: rec.text)
    }

    func sendCategorySticker(in conversationId: String, category: Int, sticker: Int) async -> CardActionOutcome {
        let urlStr = ZaloWireParser.stickerCDNURL(cateId: category, stickerId: "\(sticker)")
        let entry = StickerEntry(
            cateId: category,
            stickerId: sticker,
            url: URL(string: urlStr)!,
            animation: nil
        )
        return await sendSticker(entry, in: conversationId, source: .category)
    }

    // MARK: Reminders (delegated to `olaz-core`)

    private static func mapReminderSnapshotRecord(_ rec: ReminderSnapshotRecord) -> ReminderSnapshot {
        var snap = ReminderSnapshot()
        snap.variant = ReminderSnapshot.Variant(rawValue: rec.variant) ?? .hidden
        snap.id = rec.id
        snap.title = rec.title
        snap.start = rec.startMs.map { Date(timeIntervalSince1970: Double($0) / 1000.0) }
        snap.repeatLabel = rec.repeatLabel
        snap.creatorName = rec.creatorName
        snap.onlyMe = rec.onlyMe
        snap.isGroup = rec.isGroup
        snap.mine = ReminderSnapshot.Answer(rawValue: rec.mine)
        snap.acceptedCount = Int(rec.acceptedCount)
        snap.rejectedCount = Int(rec.rejectedCount)
        snap.canRsvp = rec.canRsvp
        snap.canView = rec.canView
        snap.deleted = rec.deleted
        snap.sig = rec.sig
        return snap
    }

    func reminderWatch(in conversationId: String, message messageId: String, signature: String) async -> ReminderSnapshot? {
        guard let core = await ensureCoreEngine() else { return nil }
        pushCoreIdentitiesIfRunning()
        pushCoreContactsIfRunning()
        pushCorePinsIfRunning(for: conversationId)
        if let existing = messages[conversationId], !existing.isEmpty {
            core.writeThroughReplaceWindow(convId: conversationId, messages: existing.map(ChatMessageRecord.init(message:)))
        }
        guard let rec = try? await core.reminderWatch(
            convId: conversationId,
            msgId: messageId,
            signature: signature
        ) else {
            return nil
        }
        return Self.mapReminderSnapshotRecord(rec)
    }

    func respondToReminder(in conversationId: String, message messageId: String, accept: Bool) async -> (ok: Bool, text: String, snapshot: ReminderSnapshot?) {
        guard let core = await ensureCoreEngine() else {
            return (false, "Không thực hiện được thao tác.", nil)
        }
        pushCoreIdentitiesIfRunning()
        pushCoreContactsIfRunning()
        pushCorePinsIfRunning(for: conversationId)
        if let existing = messages[conversationId], !existing.isEmpty {
            core.writeThroughReplaceWindow(convId: conversationId, messages: existing.map(ChatMessageRecord.init(message:)))
        }
        guard let rec = try? await core.respondReminder(
            convId: conversationId,
            msgId: messageId,
            accept: accept
        ) else {
            return (false, "Không thực hiện được thao tác.", nil)
        }
        return (rec.ok, rec.text, rec.snapshot.map(Self.mapReminderSnapshotRecord))
    }

    func reminderResponders(in conversationId: String, message messageId: String) async -> ReminderResponders? {
        guard let core = await ensureCoreEngine() else { return nil }
        pushCoreIdentitiesIfRunning()
        pushCoreContactsIfRunning()
        pushCorePinsIfRunning(for: conversationId)
        if let existing = messages[conversationId], !existing.isEmpty {
            core.writeThroughReplaceWindow(convId: conversationId, messages: existing.map(ChatMessageRecord.init(message:)))
        }
        guard let rec = try? await core.reminderResponders(convId: conversationId, msgId: messageId) else {
            return nil
        }
        await waitForMirrorVersion(core.currentVersion())
        func people(_ list: [ReminderResponderPersonRecord]) -> [ReminderResponders.Person] {
            list.map { .init(uid: $0.uid, name: $0.name, avatar: $0.avatar.flatMap { URL(string: $0) }, isMe: $0.isMe) }
        }
        return ReminderResponders(
            accept: people(rec.accept), reject: people(rec.reject),
            acceptTotal: Int(rec.acceptTotal), rejectTotal: Int(rec.rejectTotal),
            acceptMore: Int(rec.acceptMore), rejectMore: Int(rec.rejectMore)
        )
    }
}

/// How the add-friend form was reached; it decides which request source the official client records.
enum FriendRequestOrigin: String, Sendable {
    /// The contact card's KẾT BẠN (`_onAddFriend`).
    case add
    /// The profile opened by tapping the card (`_showUserInfo` with the e-card source).
    case card
    /// A profile action (`action.open.profile`): no source is recorded.
    case none
}
