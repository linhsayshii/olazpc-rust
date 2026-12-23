import SwiftUI

// The alias dialog ("Đặt tên gợi nhớ", EDIT_ALIAS) and the group invite (GROUP_PREVIEW).
// Opening a sheet only reads; every write (alias, join) runs from the sheet's own confirm. Message content, names and ids
// never go to the log.

// MARK: - Alias

struct AliasSheet: View {
    let request: AliasRequest
    var onSaved: ((String) -> Void)? = nil
    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var avatar: URL?
    @State private var saving = false
    @State private var error: String?
    @FocusState private var focused: Bool

    private var draft: AliasDraft { request.draft }
    private var displayName: String { draft.name.isEmpty ? "người này" : draft.name }
    private var isEmpty: Bool { text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    /// Empty field: confirming removes an existing alias (labelled so); with no alias there is nothing to confirm.
    private var removes: Bool { isEmpty && draft.hasAlias == true }
    private var nothingToSave: Bool { isEmpty && draft.hasAlias == false }

    var body: some View {
        VStack(spacing: 14) {
            RemoteAvatar(url: avatar, name: draft.name, size: 84)
            Text("Đặt tên gợi nhớ").font(.system(size: 17, weight: .bold))
            VStack(spacing: 3) {
                Text("Hãy đặt cho \(Text(displayName).bold()) một cái tên dễ nhớ.")
                Text("Lưu ý: Tên gợi nhớ sẽ chỉ hiển thị riêng với bạn.").foregroundStyle(.secondary)
            }
            .font(.system(size: 12.5))
            .multilineTextAlignment(.center)
            VStack(alignment: .trailing, spacing: 4) {
                TextField(draft.placeholder, text: $text)
                    .textFieldStyle(.plain)
                    .font(.system(size: 13.5))
                    .padding(.horizontal, 12).padding(.vertical, 9)
                    .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(.quaternary.opacity(0.5)))
                    .focused($focused)
                    .disabled(saving)
                    .onSubmit(save)
                    .onChange(of: text) { _, new in
                        let clean = AliasDraft.sanitized(new).prefixUTF16(draft.max)
                        if clean != new { text = clean }
                    }
                Text("\(text.utf16.count)/\(draft.max)").font(.system(size: 11)).foregroundStyle(.tertiary)
            }
            if let error { Text(error).font(.system(size: 12)).foregroundStyle(.orange).multilineTextAlignment(.center) }
            HStack(spacing: 10) {
                Button("Hủy") { dismiss() }.keyboardShortcut(.cancelAction).buttonStyle(.glass).disabled(saving)
                Button(action: save) {
                    if saving { ProgressView().controlSize(.small) } else { Text(removes ? "Xoá tên gợi nhớ" : "Xác nhận") }
                }
                .keyboardShortcut(.defaultAction).buttonStyle(.glassProminent).disabled(saving || nothingToSave)
            }
        }
        .padding(24)
        .frame(width: 360)
        .task {
            text = draft.suggest.prefixUTF16(draft.max)
            focused = true
            avatar = await engine.contactProfile(draft.uid)?.avatar
        }
    }

    /// Official `accept`: the trimmed text goes to `setAliasName(uid, name)`; an empty name removes the alias.
    private func save() {
        guard !saving, !nothingToSave else { return }
        saving = true
        error = nil
        let value = text
        Task {
            let result = await engine.saveAlias(uid: draft.uid, name: value)
            saving = false
            if result.ok {
                if let onSaved {
                    onSaved(result.text)
                } else {
                    CardActionCenter.shared.show(result.text, in: request.conversationId)
                }
                dismiss()
            } else {
                error = result.text.isEmpty ? "Có lỗi xảy ra, vui lòng thử lại sau" : result.text
            }
        }
    }
}

// MARK: - Group invite

struct GroupInviteSheet: View {
    let request: GroupInviteRequest
    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var preview: GroupInvitePreview?
    @State private var joining = false
    @State private var error: String?

    private var community: Bool { preview?.community ?? false }
    /// This sheet is still the one on screen, in the conversation it was opened from.
    private var stillPresented: Bool {
        !Task.isCancelled && engine.openConversationId == request.conversationId && CardActionCenter.shared.groupInvite?.id == request.id
    }

    var body: some View {
        VStack(spacing: 14) {
            Text(community ? "Thông tin cộng đồng" : "Thông tin nhóm").font(.system(size: 15, weight: .semibold))
            if let preview {
                switch preview.state {
                case .preview: content(preview)
                case .member: ProgressView().controlSize(.small)
                case .error: Text(preview.text.isEmpty ? "Đã có lỗi xảy ra. Vui lòng thử lại" : preview.text).font(.system(size: 12.5)).foregroundStyle(.secondary).multilineTextAlignment(.center)
                }
            } else {
                ProgressView().controlSize(.small).padding(.vertical, 40)
            }
            if let error { Text(error).font(.system(size: 12)).foregroundStyle(.orange).multilineTextAlignment(.center) }
            HStack(spacing: 10) {
                Button("Đóng") { dismiss() }.keyboardShortcut(.cancelAction).buttonStyle(.glass).disabled(joining)
                if preview?.state == .preview {
                    Button(action: join) {
                        if joining { ProgressView().controlSize(.small) } else { Text("Tham gia") }
                    }
                    .keyboardShortcut(.defaultAction).buttonStyle(.glassProminent).disabled(joining)
                }
            }
        }
        .padding(24)
        .frame(width: 360)
        .task {
            let result = await engine.groupInvitePreview(request.url)
            // The sheet may have been closed / reset (another conversation opened) while this was loading: then nothing may navigate.
            guard stillPresented else { return }
            // Official: already a member → no dialog, the conversation opens.
            if result.state == .member {
                engine.openContactConversation(result.groupId)
                dismiss()
                return
            }
            preview = result
        }
    }

    @ViewBuilder private func content(_ group: GroupInvitePreview) -> some View {
        RemoteAvatar(url: group.avatar, name: group.name, size: 84)
            .opensAvatarViewer(url: group.avatar, name: group.name)
        VStack(spacing: 4) {
            Text(group.name).font(.system(size: 17, weight: .bold)).multilineTextAlignment(.center).lineLimit(2)
            Text(subtitle(group)).font(.system(size: 12.5)).foregroundStyle(.secondary).multilineTextAlignment(.center)
        }
        if !group.desc.isEmpty {
            Text(group.desc).font(.system(size: 12.5)).multilineTextAlignment(.center).lineLimit(4).textSelection(.enabled)
        } else {
            Text(community ? "Bạn đang ở phòng chờ. Hãy tham gia chat để cùng trò chuyện với mọi người trong cộng đồng."
                 : "Bạn đang ở phòng chờ. Hãy tham gia chat để cùng trò chuyện với mọi người trong nhóm.")
                .font(.system(size: 12.5)).foregroundStyle(.secondary).multilineTextAlignment(.center)
        }
        if !group.members.isEmpty {
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(group.members) { member in
                        HStack(spacing: 10) {
                            RemoteAvatar(url: member.avatar, name: member.name, size: 28)
                            Text(member.name.isEmpty ? "Người dùng Zalo" : member.name).font(.system(size: 13)).lineLimit(1)
                            if member.admin { Image(systemName: "key.fill").font(.system(size: 10)).foregroundStyle(.secondary).help("Trưởng/phó nhóm") }
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 150)
        }
    }

    private func subtitle(_ group: GroupInvitePreview) -> String {
        var text = "\(group.totalMember) thành viên"
        if !group.creatorName.isEmpty { text += " • Tạo bởi \(group.creatorName)" }
        return text
    }

    /// Official `_join`: only from this button. Approval-required groups answer "request sent"; "already a member" opens the group.
    private func join() {
        guard !joining else { return }
        joining = true
        error = nil
        Task {
            let result = await engine.joinGroup(request.url, previewGroupId: preview?.groupId)
            joining = false
            switch result.state {
            case .joined, .already:
                // Joined for real; only take the user to the group while this sheet is still what they are looking at.
                if stillPresented { engine.openContactConversation(result.groupId) }
                dismiss()
            case .pending:
                CardActionCenter.shared.show(result.text, in: request.conversationId)
                dismiss()
            case .error:
                error = result.text
            }
        }
    }
}
