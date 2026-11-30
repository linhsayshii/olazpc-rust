import Foundation

/// Group administration (official `addGroupAdmin`, `changeGroupOwner`, `blockMember`, `getPendingMember`,
/// `getGroupLinkDetail` …). Every call is on the `group` service; ids are the bare group id.
struct GroupPendingMember: Identifiable, Equatable, Sendable {
    let id: String
    var name: String
    var avatar: URL?

    /// `pending-mems/list` → {users:[{uid, dpn, avatar}]}.
    static func list(from data: [String: Any]) -> [GroupPendingMember] {
        ((data["users"] as? [[String: Any]]) ?? []).compactMap { row in
            let id = ZaloWireParser.stripUserPrefix(JSONLossless.string(row["uid"] ?? row["id"]))
            guard !id.isEmpty, id != "0" else { return nil }
            let name = [row["dpn"], row["displayName"], row["zaloName"]].map { JSONLossless.string($0) }.first { !$0.isEmpty } ?? ""
            let avatar = JSONLossless.string(row["avatar"])
            return GroupPendingMember(id: id, name: name, avatar: avatar.isEmpty ? nil : URL(string: avatar))
        }
    }
}

/// The group's join link (`link/detail`): {link, expiration_date, enabled}.
struct GroupLink: Equatable, Sendable {
    var link: String
    var enabled: Bool

    static func from(_ data: [String: Any]) -> GroupLink {
        let link = JSONLossless.string(data["link"] ?? data["url"])
        let enabled = JSONLossless.int64(data["enabled"]).map { $0 == 1 } ?? (data["enabled"] as? Bool) ?? !link.isEmpty
        return GroupLink(link: link, enabled: enabled && !link.isEmpty)
    }
}

extension ZaloSessionClient {

    nonisolated static func membersPayload(groupId: String, members: [String], imei: String?) -> [String: Any] {
        var p: [String: Any] = ["grid": ZaloWireParser.cleanGroupId(groupId), "members": members.map(ZaloWireParser.stripUserPrefix)]
        if let imei { p["imei"] = imei }
        return p
    }
}
