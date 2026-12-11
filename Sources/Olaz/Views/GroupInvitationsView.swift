import SwiftUI
import OlazCore

// "Lời mời vào nhóm" (official contacts tab GROUP_INVITATION): invitations in the content column, the selected one as a
// card in the detail column with "Từ chối" / "Tham gia" (ZaloEngine+GroupInvitation.swift).

private func invitationSubtitle(_ inv: GroupInvitationRecord) -> String {
    inv.pendingReview ? "Chờ phê duyệt" : groupInvitationExpiryText(expiredTs: inv.expiredTs, nowMs: Int64(Date().timeIntervalSince1970 * 1000))
}

private func avatarURL(_ s: String) -> URL? { s.isEmpty ? nil : URL(string: s) }

/// Content column.
struct GroupInvitationsList: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell

    var body: some View {
        @Bindable var shell = shell
        Group {
            if let invitations = engine.groupInvitations, !invitations.isEmpty {
                List(selection: $shell.contactSelection) {
                    ForEach(invitations, id: \.groupId) { inv in
                        HStack(spacing: 10) {
                            RemoteAvatar(url: avatarURL(inv.avatar), name: inv.name, size: 40)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(inv.name).font(.system(size: 13.5, weight: .medium)).lineLimit(1)
                                Text("\(inv.inviterName) đã mời bạn tham gia nhóm")
                                    .font(.system(size: 12)).foregroundStyle(.secondary).lineLimit(1)
                                Text(invitationSubtitle(inv)).font(.system(size: 10.5)).foregroundStyle(.tertiary).lineLimit(1)
                            }
                        }
                        .padding(.vertical, 2)
                        .accessibilityElement(children: .combine)
                        .tag(inv.groupId)
                    }
                }
                .scrollEdgeEffectStyle(.soft, for: .top)
            } else if engine.groupInvitations == nil {
                ContactsLoading(text: "Đang tải lời mời…")
            } else {
                ContentUnavailableView("Không còn lời mời vào nhóm", systemImage: "envelope.open")
            }
        }
    }
}

/// Detail column.
struct GroupInvitationDetail: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell
    @State private var busy = false
    @State private var declining: GroupInvitationRecord?

    var body: some View {
        Group {
            if let id = shell.contactSelection, let inv = engine.groupInvitations?.first(where: { $0.groupId == id }) {
                card(inv).id(inv.groupId)
            } else if engine.groupInvitations?.isEmpty ?? true {
                ContentUnavailableView("Không còn lời mời vào nhóm", systemImage: "envelope.open")
            } else {
                ContentUnavailableView("Chọn một lời mời", systemImage: "envelope.open",
                                       description: Text("Chọn lời mời ở danh sách bên cạnh để xem và trả lời."))
            }
        }
        .sheet(item: Binding(get: { declining.map(DecliningItem.init) }, set: { declining = $0?.invitation })) { item in
            DeclineSheet(invitation: item.invitation) { blockGroup, blockInviter in
                declining = nil
                run { await engine.declineGroupInvitation(item.invitation, blockGroup: blockGroup, blockInviter: blockInviter) }
            }
        }
    }

    private func card(_ inv: GroupInvitationRecord) -> some View {
        Form {
            Section {
                ContactCardHeader(avatar: avatarURL(inv.avatar), name: inv.name,
                                  status: inv.totalMember > 0 ? "\(inv.totalMember) thành viên" : nil) {
                    HStack(spacing: 10) {
                        if inv.pendingReview {
                            Button("Đã yêu cầu tham gia") {}.buttonStyle(.glassProminent).disabled(true)
                        } else {
                            Button("Từ chối") { declining = inv }.buttonStyle(.glass)
                            Button { run { await engine.joinGroupInvitation(inv) } } label: { Text("Tham gia") }
                                .buttonStyle(.glassProminent)
                        }
                        if busy { ProgressView().controlSize(.small) }
                    }
                    .controlSize(.large)
                    .disabled(busy)
                }
            }
            .listRowBackground(Color.clear)
            Section("Lời mời từ") {
                HStack(spacing: 10) {
                    RemoteAvatar(url: avatarURL(inv.inviterAvatar), name: inv.inviterName, size: 32)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("\(inv.inviterName) đã mời bạn tham gia nhóm").font(.system(size: 13))
                        Text(invitationSubtitle(inv)).font(.system(size: 12)).foregroundStyle(.secondary)
                    }
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle(inv.name)
    }

    private func run(_ work: @escaping () async -> Void) {
        busy = true
        Task {
            await work()
            busy = false
        }
    }
}

private struct DecliningItem: Identifiable {
    let invitation: GroupInvitationRecord
    var id: String { invitation.groupId }
}

/// Official GROUP_INVITATION_DECLINE popup: two block options, then "Từ chối".
private struct DeclineSheet: View {
    let invitation: GroupInvitationRecord
    let decline: (_ blockGroup: Bool, _ blockInviter: Bool) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var blockGroup = false
    @State private var blockInviter = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Từ chối lời mời vào nhóm?").font(.headline)
            Text("Nếu thấy phiền, bạn cũng có thể chặn người mời và nhóm này.")
                .font(.system(size: 13)).foregroundStyle(.secondary)
            Toggle("Chặn tất cả lời mời tham gia nhóm này", isOn: $blockGroup)
            Toggle("Chặn \(invitation.inviterName)", isOn: $blockInviter)
            HStack {
                Spacer()
                Button("Hủy", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Từ chối", role: .destructive) { decline(blockGroup, blockInviter) }
                    .keyboardShortcut(.defaultAction)
            }
            .padding(.top, 6)
        }
        .toggleStyle(.checkbox)
        .padding(20)
        .frame(width: 380)
    }
}
