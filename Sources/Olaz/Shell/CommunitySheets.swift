import SwiftUI

/// "Quản lý nhóm" / "Quản lý cộng đồng" (owner and deputies): what members may do, the group's own settings, the blocked list
/// and, for the owner, "Giải tán nhóm". Each toggle sends the group's whole `setting` with one key changed, as officially.
struct GroupManageSheet: View {
    let groupId: String
    let roles: GroupRoles
    let isOwner: Bool
    var onChange: () -> Void = {}
    var onDisbanded: () -> Void = {}

    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var settings: [String: Int64] = [:]
    @State private var busy = false
    @State private var showBlocked = false
    @State private var confirmDisband = false

    /// Official member permissions: checked means the matching lock is off.
    private static let memberRights: [(key: String, title: String)] = [
        ("blockName", "Thay đổi tên & ảnh đại diện của nhóm"),
        ("setTopicOnly", "Ghim tin nhắn, ghi chú, bình chọn lên đầu hội thoại"),
        ("lockCreatePost", "Tạo mới ghi chú, nhắc hẹn"),
        ("lockCreatePoll", "Tạo mới bình chọn"),
        ("lockSendMsg", "Gửi tin nhắn"),
    ]

    var body: some View {
        VStack(spacing: 0) {
            SheetHeader(title: roles.text("Quản lý nhóm")) { dismiss() }
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Text(roles.text("Cho phép các thành viên trong nhóm:"))
                        .font(.system(size: 12, weight: .semibold))
                    ForEach(Self.memberRights, id: \.key) { right in
                        toggle(roles.text(right.title), key: right.key, inverted: true)
                    }
                    Divider()
                    if roles.community {
                        toggle(roles.text("Chỉ trưởng/phó nhóm xem được đầy đủ danh sách thành viên."), key: "lockViewMember")
                    }
                    toggle("Chế độ phê duyệt thành viên mới", key: "joinAppr",
                           help: roles.text("Khi bật, thành viên mới phải được Trưởng/ phó nhóm duyệt mới có thể tham gia nhóm."))
                    toggle(roles.text("Đánh dấu tin nhắn từ trưởng/phó nhóm"), key: "signAdminMsg",
                           help: roles.text("Khi bật, tin nhắn từ Trưởng/ phó nhóm sẽ có ký hiệu chìa khóa."))
                    toggle("Cho phép thành viên mới đọc tin nhắn gần nhất", key: "enableMsgHistory",
                           help: roles.text("Khi bật, thành viên mới sẽ xem được các tin nhắn trong nhóm trước khi họ tham gia."))
                    Divider()
                    Button(roles.text("Chặn khỏi nhóm"), systemImage: "hand.raised") { showBlocked = true }
                        .buttonStyle(.plain)
                    if isOwner {
                        Button(roles.text("Giải tán nhóm"), systemImage: "trash", role: .destructive) { confirmDisband = true }
                            .buttonStyle(.plain)
                            .foregroundStyle(.red)
                    }
                }
                .padding(16)
                .disabled(busy)
            }
        }
        .frame(width: 440, height: 520)
        .onAppear { settings = roles.settings }
        .sheet(isPresented: $showBlocked) { GroupBlockedSheet(groupId: groupId, roles: roles) }
        .alert(roles.text("Giải tán nhóm"), isPresented: $confirmDisband) {
            Button(roles.text("Giải tán nhóm"), role: .destructive) {
                Task {
                    busy = true
                    let ok = await engine.disperseGroup(groupId)
                    busy = false
                    if ok { dismiss(); onDisbanded() }
                }
            }
            Button("Hủy", role: .cancel) {}
        } message: {
            Text(roles.text("Mời tất cả mọi người rời nhóm và xóa tin nhắn? Nhóm đã giải tán sẽ KHÔNG THỂ khôi phục."))
        }
    }

    private func toggle(_ title: String, key: String, inverted: Bool = false, help: String? = nil) -> some View {
        let on = (settings[key] ?? 0) == 1
        return VStack(alignment: .leading, spacing: 2) {
            Toggle(title, isOn: Binding(get: { inverted ? !on : on }, set: { checked in
                let value = inverted ? !checked : checked
                Task {
                    busy = true
                    if await engine.setGroupSetting(groupId, key: key, on: value) {
                        settings[key] = value ? 1 : 0
                        onChange()
                    }
                    busy = false
                }
            }))
            .toggleStyle(.switch)
            if let help {
                Text(help).font(.system(size: 11.5)).foregroundStyle(.secondary)
            }
        }
    }
}

/// "Chặn khỏi nhóm": people blocked from the group, with "Bỏ chặn".
struct GroupBlockedSheet: View {
    let groupId: String
    let roles: GroupRoles

    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var blocked: [GroupPendingMember]?
    @State private var failed = false
    @State private var busy = false

    var body: some View {
        VStack(spacing: 0) {
            SheetHeader(title: roles.text("Chặn khỏi nhóm")) { dismiss() }
            Divider()
            Group {
                if let blocked {
                    if blocked.isEmpty {
                        Text("Chưa có thành viên nào bị chặn").foregroundStyle(.secondary)
                            .frame(maxWidth: .infinity, minHeight: 60)
                    } else {
                        ScrollView {
                            VStack(spacing: 8) {
                                ForEach(blocked) { person in
                                    HStack(spacing: 10) {
                                        RemoteAvatar(url: person.avatar, name: person.name, size: 28)
                                        Text(person.name.isEmpty ? "Người dùng Zalo" : person.name).lineLimit(1)
                                        Spacer()
                                        Button("Bỏ chặn") { Task { await unblock(person) } }
                                    }
                                }
                            }
                        }
                        .frame(maxHeight: 300)
                    }
                } else if failed {
                    Text("Có lỗi xảy ra. Vui lòng thử lại.").foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, minHeight: 60)
                } else {
                    ProgressView().frame(maxWidth: .infinity, minHeight: 60)
                }
            }
            .padding(16)
            .disabled(busy)
        }
        .frame(width: 400)
        .task {
            blocked = await engine.groupBlockedMembers(groupId)
            failed = blocked == nil
        }
    }

    private func unblock(_ person: GroupPendingMember) async {
        busy = true
        if await engine.unblockGroupMember(groupId, uid: person.id) {
            blocked?.removeAll { $0.id == person.id }
        }
        busy = false
    }
}

/// "Định danh tài khoản": a community needs a verified account; the verification message arrives from "Zalo Định danh Tài khoản".
struct CommunityVerifySheet: View {
    let text: String
    let groupName: String?
    let upgrading: Bool

    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var sending = false
    @State private var sent = false
    @State private var answer: String?

    var body: some View {
        VStack(spacing: 0) {
            SheetHeader(title: "Định danh tài khoản") { dismiss() }
            Divider()
            VStack(alignment: .leading, spacing: 12) {
                Text(text)
                Text("1. Nhấn \"Gửi tin nhắn định danh\"")
                Text("2. Trên Zalo điện thoại, trong tin nhắn từ Zalo Định danh Tài khoản, nhấn \"Định danh tài khoản\"")
                if let answer {
                    Text(answer).font(.system(size: 12)).foregroundStyle(sent ? Color.secondary : Color.red)
                }
                HStack {
                    Spacer()
                    Button("Đóng") { dismiss() }
                    Button(sent ? "Đã gửi tin nhắn định danh" : "Gửi tin nhắn định danh") {
                        Task {
                            sending = true
                            let (ok, reply) = await engine.sendCommunityVerification(groupName: groupName, upgrading: upgrading)
                            sending = false
                            sent = ok
                            answer = reply
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(sending || sent)
                }
            }
            .padding(16)
        }
        .frame(width: 420)
    }
}

/// "Nâng cấp lên cộng đồng" (owner): the server's quota check, verification, then "Xác nhận nâng cấp".
struct CommunityUpgradeSheet: View {
    let groupId: String
    let groupName: String
    var onDone: () -> Void = {}

    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var gate: CommunityGate?
    @State private var upgrading = false

    var body: some View {
        switch gate {
        case .verify(let text):
            CommunityVerifySheet(text: text, groupName: groupName, upgrading: true)
        default:
            VStack(spacing: 0) {
                SheetHeader(title: "Nâng cấp lên cộng đồng") { dismiss() }
                Divider()
                VStack(alignment: .leading, spacing: 10) {
                    switch gate {
                    case nil:
                        ProgressView().frame(maxWidth: .infinity, minHeight: 60)
                    case .refused(let text):
                        Text(text).foregroundStyle(.secondary)
                    default:
                        Label("Mở rộng quy mô đến 1000 thành viên.", systemImage: "person.3")
                        Label("Dành cho các trò chuyện kinh doanh, giúp tiếp cận khách hàng hiệu quả hơn", systemImage: "briefcase")
                        Label("Hỗ trợ các tính năng giúp nâng cao quyền riêng tư", systemImage: "lock.shield")
                        HStack {
                            Spacer()
                            Button("Hủy") { dismiss() }
                            Button("Xác nhận nâng cấp") {
                                Task {
                                    upgrading = true
                                    let ok = await engine.upgradeGroupToCommunity(groupId)
                                    upgrading = false
                                    if ok { dismiss(); onDone() }
                                }
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(upgrading)
                        }
                    }
                }
                .padding(16)
            }
            .frame(width: 420)
            .task { gate = await engine.checkCommunity(upgrading: groupId) }
        }
    }
}
