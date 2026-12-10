import Foundation
import OlazCore

/// One member's marks in a conversation: newest message ids received and seen (0 = none).
struct ReadReceipt: Equatable, Sendable {
    var seen: Int64
    var deliver: Int64
}

/// What the status line under my last message shows (official `MessageStatus.getMetaInfo` + `seen-msg-stt`).
struct ReadState: Equatable {
    /// Members (not me) who have seen the message, and those who received it without seeing it.
    var seenBy: [String] = []
    var deliveredTo: [String] = []
    /// The group is small enough for the official avatar row ("Đã xem:", at most `maxMembersShowingSeen` members).
    var showsMembers = false
    /// Every other member has seen it (the tooltip then ends with "Tất cả").
    var seenByAll = false

    var status: DeliveryStatus? {
        if !seenBy.isEmpty { return .seen }
        if !deliveredTo.isEmpty { return .delivered }
        return nil
    }
}

extension ZaloEngine {
    /// Official `max_member_group_show_seen`: "Đã xem" / "Đã nhận" details only for groups up to this size.
    static let maxMembersShowingSeen = 20

    /// `readReceipts[convId]`, observed for this conversation only.
    func readReceipts(in convId: String) -> [String: ReadReceipt] {
        readReceiptSignal.track(convId)
        return _readReceipts[convId] ?? [:]
    }

    /// Who has seen / received `message` (mine, sent) in its conversation.
    func readState(of message: ChatMessage, isGroup: Bool) -> ReadState {
        guard message.isMine, let id = Int64(message.id) else { return ReadState() }
        let marks = readReceipts(in: message.conversationId)
        var state = ReadState()
        for (uid, mark) in marks.sorted(by: { $0.value.seen > $1.value.seen || ($0.value.seen == $1.value.seen && $0.key < $1.key) }) {
            if mark.seen >= id {
                state.seenBy.append(uid)
            } else if mark.deliver >= id {
                state.deliveredTo.append(uid)
            }
        }
        if isGroup, let members = groupMemberIds(message.conversationId) {
            state.showsMembers = members.total > 0 && members.total <= Self.maxMembersShowingSeen
            state.seenByAll = state.seenBy.count + 1 >= members.total
        }
        return state
    }

    /// Asks the server who has received / seen the newest messages of `convId` (official `getStatusForConversation`).
    /// Large groups are skipped like the official client; a repeat for the same last message within 30 s is too.
    func refreshReadReceipts(convId: String, lastMessageId: String) async {
        let now = Date()
        if let last = readReceiptFetches[convId], last.msgId == lastMessageId, now.timeIntervalSince(last.at) < 30 { return }
        readReceiptFetches[convId] = (lastMessageId, now)
        var members: [String] = []
        if ZaloWireParser.isGroupId(convId) {
            guard let info = groupMemberIds(convId), info.total <= Self.maxMembersShowingSeen, !info.ids.isEmpty else { return }
            members = info.ids
        }
        guard let api = sessionClient.coreApi(), let core = await ensureCoreEngine(),
              let rows = try? await api.fetchMessageStatus(convId: convId, memberIds: members), !rows.isEmpty else { return }
        core.applyMessageStatus(convId: convId, entries: rows)
    }

    /// Member ids of a group (without me) and its member count, from the cached group detail or the @mention list.
    func groupMemberIds(_ convId: String) -> (ids: [String], total: Int)? {
        let myUid = profile?.userId ?? ""
        let detail = cachedGroupDetails[ZaloWireParser.cleanGroupId(convId)]
        var ids: [String] = []
        if let verList = detail?["memVerList"] as? [String] {
            ids = verList.compactMap { $0.split(separator: "_").first.map(String.init) }
        }
        if ids.isEmpty, let mems = detail?["memIds"] as? [Any] { ids = mems.map(JSONLossless.string) }
        if ids.isEmpty {
            ids = (groupMemberCache[ZaloWireParser.groupConvId(convId)] ?? []).filter { !$0.isAll }.map(\.id)
        }
        let clean = Array(Set(ids.map(ZaloWireParser.stripUserPrefix))).filter { !$0.isEmpty && $0 != "0" && $0 != "-1" && $0 != myUid }.sorted()
        let total = (detail?["totalMember"] as? NSNumber)?.intValue
            ?? conversations.first(where: { $0.id == convId })?.members
            ?? 0
        guard total > 0 || !clean.isEmpty else { return nil }
        return (clean, total > 0 ? total : clean.count + 1)
    }

    /// Mirrors core's read-receipt table (`CoreChangesRecord.readReceipts`).
    func applyReadReceiptsMirror(_ rows: [ReadReceiptRecord]) {
        var next: [String: [String: ReadReceipt]] = [:]
        for row in rows {
            next[row.convId, default: [:]][row.uid] = ReadReceipt(seen: row.seen, deliver: row.deliver)
        }
        if next != readReceipts { readReceipts = next }
    }
}
