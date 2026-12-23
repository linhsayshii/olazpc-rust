import AppKit
import Foundation
import OlazCore

// Group calls: the participant picker, for the chat header's video button on a group and for adding people to a
// running call. The limit and the rules are those of the official GROUP_CALL modal.

struct GroupCallPicker: Equatable, Identifiable {
    struct Member: Equatable, Identifiable {
        let id: String
        var name: String
        var avatar: URL?
    }

    /// Request token (single use).
    let id: String
    /// Group conversation ID (`g<grid>` or `<grid>`).
    var groupId: String
    /// The helper asked to add people to a running call (instead of starting one).
    var adding: Bool
    /// nil: unknown (add-participant: the helper does not say whether the running call has video).
    var video: Bool?
    var groupName: String
    var groupAvatar: URL?
    /// Official limit: `maxUsers - 1` (10 when the server sends no `maxUsers`).
    var maxSelectable: Int
    /// Already in the call (add-participant): shown ticked and disabled, not counted.
    var existing: Set<String>
    var members: [Member]

    var title: String { adding ? "Thêm người vào cuộc gọi" : "Tạo cuộc gọi" }
    var confirmTitle: String { adding ? "Thêm" : "Gọi" }
    var searchPlaceholder: String { "Tìm kiếm thành viên" }

    init(id: String, groupId: String = "", adding: Bool, video: Bool?, groupName: String, groupAvatar: URL? = nil, maxSelectable: Int,
         existing: Set<String> = [], members: [Member]) {
        self.id = id
        self.groupId = groupId
        self.adding = adding
        self.video = video
        self.groupName = groupName
        self.groupAvatar = groupAvatar
        self.maxSelectable = maxSelectable
        self.existing = existing
        self.members = members
    }

    /// Official over-limit toast (`STR_MAX_1_MEM_INVITE_TOAST` / `STR_MAX_MEM_INVITE_TOAST`, same text).
    var limitMessage: String { "Bạn chỉ có thể mời \(maxSelectable) người khác" }

    /// Members whose name contains `query` (case / diacritic insensitive; Vietnamese `đ` folds to `d`).
    func members(matching query: String) -> [Member] {
        let needle = Self.fold(query)
        guard !needle.isEmpty else { return members }
        return members.filter { Self.fold($0.name).contains(needle) }
    }

    static func fold(_ text: String) -> String {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "đ", with: "d").replacingOccurrences(of: "Đ", with: "d")
            .folding(options: [.caseInsensitive, .diacriticInsensitive], locale: Locale(identifier: "vi"))
    }

    /// The modal's `onItemClick`: a new item beyond `max_mem` is refused (the toast shows), removing always works.
    /// Members already in the call and ids that are not in the list never change the selection.
    func toggled(_ memberId: String, in selection: [String]) -> (selection: [String], overLimit: Bool) {
        guard !existing.contains(memberId), members.contains(where: { $0.id == memberId }) else { return (selection, false) }
        if let index = selection.firstIndex(of: memberId) {
            var next = selection
            next.remove(at: index)
            return (next, false)
        }
        if selection.count >= maxSelectable { return (selection, true) }
        return (selection + [memberId], false)
    }
}

extension ZaloEngine {
    /// The `gridInfoMap` entry of one group (keys may carry the `g` prefix), for the call picker only.
    nonisolated static func groupCallDetail(cleanGrid: String, gridInfoMap: [String: Any]?) -> [String: Any]? {
        guard !cleanGrid.isEmpty, let gridInfoMap else { return nil }
        for (rawId, rawInfo) in gridInfoMap where ZaloWireParser.cleanGroupId(rawId) == cleanGrid {
            if let info = rawInfo as? [String: Any] { return info }
        }
        return nil
    }

    internal func loadGroupCallMembers(groupConvId: String) async -> [GroupCallPicker.Member] {
        let convId = ZaloWireParser.groupConvId(groupConvId)
        let cleanGrid = ZaloWireParser.cleanGroupId(convId)
        let myUid = profile?.userId ?? ""

        // `cachedGroupDetails` mirrors core-owned `GroupsState` (U10). Writing it here would push the
        // whole Swift mirror back through `SeedGroups` and overwrite newer core state, so a detail
        // fetched for the picker stays local.
        var groupInfo = cachedGroupDetails[cleanGrid]
        if groupInfo == nil, let gBox = try? await sessionClient.fetchGroupsList() {
            groupInfo = Self.groupCallDetail(cleanGrid: cleanGrid, gridInfoMap: gBox.dict["gridInfoMap"] as? [String: Any])
        }

        var memberIds: [String] = []
        if let groupInfo {
            if let verList = groupInfo["memVerList"] as? [String] {
                memberIds.append(contentsOf: verList.compactMap { $0.split(separator: "_").first.map(String.init) })
            }
            if memberIds.isEmpty, let mems = groupInfo["memIds"] as? [Any] {
                memberIds.append(contentsOf: mems.map(JSONLossless.string))
            }
            if memberIds.isEmpty, let cur = groupInfo["currentMems"] as? [[String: Any]] {
                memberIds.append(contentsOf: cur.map { JSONLossless.string($0["id"] ?? $0["uid"]) })
            }
        }
        let cleanIds = Array(Set(memberIds.map(ZaloWireParser.stripUserPrefix))).filter { !$0.isEmpty && $0 != "0" && $0 != myUid }
        guard !cleanIds.isEmpty else {
            return (groupMemberCache[convId] ?? [])
                .filter { !$0.isAll && $0.id != "-1" && $0.id != myUid }
                .map { GroupCallPicker.Member(id: $0.id, name: $0.name, avatar: $0.avatar) }
        }

        let missing = cleanIds.filter { lookupPersonInfo($0) == nil }
        for offset in stride(from: 0, to: min(missing.count, 100), by: 50) {
            await cacheProfiles(of: Array(missing[offset..<min(offset + 50, missing.count)]))
        }

        return cleanIds.map { uid in
            let info = lookupPersonInfo(uid)
            let name = (info?.name.isEmpty == false) ? info!.name : "Người dùng Zalo"
            let avatar = info.flatMap { $0.avatar.isEmpty ? nil : URL(string: $0.avatar) }
            return GroupCallPicker.Member(id: uid, name: name, avatar: avatar)
        }.sorted {
            $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
    }

    func confirmGroupPicker(_ picker: GroupCallPicker, selected: [String]) {
        guard call.picker?.id == picker.id else { return }
        call.picker = nil
        let ids = selected.filter { id in picker.members.contains { $0.id == id } && !picker.existing.contains(id) }
        guard !ids.isEmpty, ids.count <= picker.maxSelectable else { return }

        let memberById = Dictionary(picker.members.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let cleanGroupId = ZaloWireParser.cleanGroupId(picker.groupId)
        if picker.adding ? rustCalls.current != nil : rustCalls.isOn {
            let people = ids.map { uid in
                CallPersonRecord(userId: ZaloWireParser.stripUserPrefix(uid), name: memberById[uid]?.name ?? "",
                                 avatar: memberById[uid]?.avatar?.absoluteString ?? "")
            }
            if picker.adding {
                rustCalls.add(people)
            } else {
                EngineLog.shared.write("call: start group people=\(people.count) rust=true")
                rustCalls.start(group: cleanGroupId, name: picker.groupName, avatar: picker.groupAvatar, people: people, video: picker.video ?? true)
            }
            return
        }

        ensureCallBridgeStartedIfNeeded()

        if picker.adding {
            let callees: [[String: Any]] = ids.map { uid in
                [
                    "userId": ZaloWireParser.stripUserPrefix(uid),
                    "avatar": memberById[uid]?.avatar?.absoluteString ?? lookupPersonInfo(uid)?.avatar ?? "",
                ]
            }
            replyToCallHelper("addUser", data: ["groupId": cleanGroupId, "calleeIds": callees])
        } else {
            let partners: [(id: String, name: String, avatar: String)] = ids.map { uid in
                let m = memberById[uid]
                let info = lookupPersonInfo(uid)
                return (
                    id: ZaloWireParser.stripUserPrefix(uid),
                    name: m?.name ?? info?.name ?? "Người dùng Zalo",
                    avatar: m?.avatar?.absoluteString ?? info?.avatar ?? ""
                )
            }
            let makeCallJSON = ZaloVoiceCallProtocol.buildMakeCallJSON(
                partners: partners,
                video: picker.video ?? true,
                groupInfo: (
                    id: cleanGroupId,
                    name: picker.groupName,
                    avatar: picker.groupAvatar?.absoluteString ?? "",
                    maxUsers: picker.maxSelectable + 1
                )
            )
            callBridge?.sendToNative(json: makeCallJSON, optional: false)
        }
    }

    func cancelGroupPicker(_ picker: GroupCallPicker) {
        guard call.picker?.id == picker.id else { return }
        call.picker = nil
        if picker.adding, rustCalls.current == nil {
            replyToCallHelper("addUser", data: [
                "groupId": ZaloWireParser.cleanGroupId(picker.groupId),
                "calleeIds": [] as [[String: Any]],
            ])
        }
    }
}
