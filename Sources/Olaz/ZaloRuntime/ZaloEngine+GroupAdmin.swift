import Foundation
import OlazCore

/// The roles of a group (from its detail): owner and deputies.
struct GroupRoles: Equatable, Sendable {
    var owner: String = ""
    var admins: Set<String> = []
    /// Official `setting.joinAppr`: new members wait for approval.
    var joinApproval = false
    /// Official `isCommunityFromInfo`: info `type == 2`, or more than 100 members.
    var community = false
    var totalMember = 0
    /// The group's `setting` flags (`blockName`, `lockSendMsg`, …), 1 = on.
    var settings: [String: Int64] = [:]

    func isOwner(_ uid: String) -> Bool { !uid.isEmpty && uid == owner }
    func isAdmin(_ uid: String) -> Bool { admins.contains(uid) }
    func canManage(_ uid: String) -> Bool { isOwner(uid) || isAdmin(uid) }

    static func from(_ info: [String: Any]) -> GroupRoles {
        guard !info.isEmpty,
              JSONSerialization.isValidJSONObject(info),
              let data = try? JSONSerialization.data(withJSONObject: info),
              let json = String(data: data, encoding: .utf8) else {
            return GroupRoles()
        }
        let rec = groupRolesFromJsonFfi(infoJson: json)
        return GroupRoles(owner: rec.owner, admins: Set(rec.admins), joinApproval: rec.joinApproval,
                          community: rec.community, totalMember: Int(rec.totalMember), settings: rec.settings)
    }

    func setting(_ key: String) -> Bool { (settings[key] ?? 0) == 1 }

    /// Official `HnA5.get`: a community's wording says "cộng đồng" where a group's says "nhóm".
    func text(_ groupText: String) -> String {
        guard community else { return groupText }
        return groupText.replacingOccurrences(of: "nhóm", with: "cộng đồng")
            .replacingOccurrences(of: "Nhóm", with: "Cộng đồng")
    }
}

/// What the account still needs before creating a community or upgrading a group.
enum CommunityGate: Equatable, Sendable {
    case ready
    /// "Định danh tài khoản" popup.
    case verify(text: String)
    case refused(String)
}

extension ZaloEngine {
    func groupRoles(_ groupId: String) -> GroupRoles {
        GroupRoles.from(cachedGroupDetails[ZaloWireParser.cleanGroupId(groupId)] ?? [:])
    }

    @discardableResult
    func setGroupAdmin(_ groupId: String, uid: String, admin: Bool) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.setGroupAdmin(groupId: groupId, uid: uid, admin: admin, nowMs: nowMs()) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        return res.ok
    }

    @discardableResult
    func changeGroupOwner(_ groupId: String, uid: String) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.changeGroupOwner(groupId: groupId, uid: uid, nowMs: nowMs()) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        return res.ok
    }

    @discardableResult
    func blockGroupMember(_ groupId: String, uid: String) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.blockGroupMember(groupId: groupId, uid: uid, nowMs: nowMs()) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        return res.ok
    }

    func groupPendingMembers(_ groupId: String) async -> [GroupPendingMember]? {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.fetchGroupPending(groupId: groupId) else {
            return nil
        }
        await waitForMirrorVersion(res.version)
        return res.members?.map {
            GroupPendingMember(id: $0.id, name: $0.name, avatar: $0.avatar.flatMap(URL.init(string:)))
        }
    }

    @discardableResult
    func reviewGroupPending(_ groupId: String, uids: [String], approve: Bool) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.reviewGroupPending(groupId: groupId, uids: uids, approve: approve, nowMs: nowMs()) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        return res.ok
    }

    /// "Chế độ phê duyệt thành viên mới": the group's settings with `joinAppr` changed (all of them are sent, as officially).
    @discardableResult
    func setGroupJoinApproval(_ groupId: String, on: Bool) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.setGroupJoinApproval(groupId: groupId, on: on, nowMs: nowMs()) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        return res.ok
    }

    func groupLink(_ groupId: String) async -> GroupLink? {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.fetchGroupLink(groupId: groupId) else {
            return nil
        }
        await waitForMirrorVersion(res.version)
        return res.link.map { GroupLink(link: $0.link, enabled: $0.enabled) }
    }

    func setGroupLink(_ groupId: String, renew: Bool) async -> GroupLink? {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.setGroupLink(groupId: groupId, renew: renew) else {
            return nil
        }
        await waitForMirrorVersion(res.version)
        return res.link.map { GroupLink(link: $0.link, enabled: $0.enabled) }
    }

    /// One of the manage panel's settings (`blockName`, `lockSendMsg`, `joinAppr`…); all of them are sent, as officially.
    @discardableResult
    func setGroupSetting(_ groupId: String, key: String, on: Bool) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.setGroupSetting(groupId: groupId, key: key, on: on, nowMs: nowMs()) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        return res.ok
    }

    func groupBlockedMembers(_ groupId: String) async -> [GroupPendingMember]? {
        guard let core = await ensureCoreEngine(),
              let list = try? await core.fetchGroupBlocked(groupId: groupId) else {
            return nil
        }
        return list.map {
            GroupPendingMember(id: $0.id, name: $0.name, avatar: $0.avatar.flatMap(URL.init(string:)))
        }
    }

    @discardableResult
    func unblockGroupMember(_ groupId: String, uid: String) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.unblockGroupMember(groupId: groupId, uid: uid, nowMs: nowMs()) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        return res.ok
    }

    @discardableResult
    func upgradeGroupToCommunity(_ groupId: String) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.upgradeGroupToCommunity(groupId: groupId, nowMs: nowMs()) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        return res.ok
    }

    /// "Giải tán nhóm" (owner): everyone leaves and the conversation goes away.
    @discardableResult
    func disperseGroup(_ groupId: String) async -> Bool {
        let gid = ZaloWireParser.groupConvId(groupId)
        guard let core = await ensureCoreEngine(),
              let res = try? await core.disperseGroup(groupId: groupId) else {
            return false
        }
        await waitForMirrorVersion(res.version)
        if res.ok, openConversationId == gid {
            openConversationId = nil
            dropMessagePrompts()
        }
        return res.ok
    }

    /// Before "Tạo cộng đồng" (`groupId` nil) or "Nâng cấp lên cộng đồng".
    func checkCommunity(upgrading groupId: String?) async -> CommunityGate {
        let failure = CommunityGate.refused("Có lỗi xảy ra. Vui lòng thử lại.")
        guard let core = await ensureCoreEngine() else { return failure }
        let rec: CommunityGateRecord?
        if let groupId {
            rec = try? await core.checkCommunityUpgrade(groupId: groupId)
        } else {
            rec = try? await core.checkCommunityCreate()
        }
        switch rec {
        case .ready: return .ready
        case .verify(_, let text): return .verify(text: text)
        case .refused(let text): return .refused(text)
        case nil: return failure
        }
    }

    /// "Gửi tin nhắn định danh": (sent, toast text).
    func sendCommunityVerification(groupName: String?, upgrading: Bool) async -> (Bool, String) {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.sendCommunityVerification(uid: ZaloWireParser.stripUserPrefix(profile?.userId ?? ""), groupName: groupName, upgrade: upgrading) else {
            return (false, "Có lỗi xảy ra. Vui lòng thử lại.")
        }
        return (res.ok, res.text)
    }
}
