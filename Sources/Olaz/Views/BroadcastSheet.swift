import SwiftUI
import OlazCore

/// "Gửi tin đồng thời" (official BROADCAST_MSG modal): pick up to 10 friends, type one text, and it goes to each of them in
/// turn; the last recipient's chat opens. Limits and texts come from `olaz-core` (`broadcast`).
struct BroadcastSheet: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell
    @Environment(\.dismiss) private var dismiss

    @State private var query = ""
    @State private var selection: [String] = []
    @State private var text = ""
    @State private var limitNotice = false
    @State private var message: String?
    @State private var busy = false

    private let maxRecipients = Int(broadcastMaxRecipients())

    /// Official list: friends only (no groups, no official accounts, not "Cloud của tôi"), hidden chats left out, A–Z.
    private var friends: [ContactsState.Friend] {
        let folded = query.trimmingCharacters(in: .whitespaces).folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil)
        let all = engine.visibleFriends.filter { $0.id != engine.selfConversationId }
        return folded.isEmpty ? all : all.filter { $0.sortKey.contains(folded) }
    }

    var body: some View {
        VStack(spacing: 0) {
            SheetHeader(title: "Gửi tin đồng thời") { dismiss() }
            searchField
            Divider()
            list
            Divider()
            compose
            SheetFooter(message: message, hint: "Đã chọn \(selection.count)/\(maxRecipients)", action: "Gửi", busy: busy,
                        disabled: selection.isEmpty, cancel: { dismiss() }) {
                Task { await send() }
            }
        }
        .frame(width: 420, height: 620)
    }

    private var searchField: some View {
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
            TextField("Tìm kiếm", text: $query).textFieldStyle(.plain)
        }
        .padding(.horizontal, 12).padding(.vertical, 8)
        .glassEffect(.regular, in: Capsule())
        .padding(.horizontal, 16).padding(.bottom, 10)
    }

    @ViewBuilder private var list: some View {
        let rows = friends
        if rows.isEmpty {
            ContentUnavailableView(query.isEmpty ? "Chưa có bạn bè" : "Không tìm thấy", systemImage: "person.2.slash")
                .frame(maxHeight: .infinity)
        } else {
            ScrollView {
                LazyVStack(spacing: 2) {
                    ForEach(rows) { friend in row(friend) }
                }
                .padding(.horizontal, 10).padding(.vertical, 6)
            }
            .overlay(alignment: .bottom) {
                if limitNotice {
                    Text(broadcastOverLimitText())
                        .font(.system(size: 12)).padding(.horizontal, 10).padding(.vertical, 5)
                        .glassEffect(.regular, in: Capsule())
                        .padding(.bottom, 8)
                        .transition(.opacity)
                }
            }
        }
    }

    private func row(_ friend: ContactsState.Friend) -> some View {
        let checked = selection.contains(friend.id)
        return Button { toggle(friend.id) } label: {
            HStack(spacing: 10) {
                Image(systemName: checked ? "checkmark.circle.fill" : "circle")
                    .font(.system(size: 18))
                    .foregroundStyle(checked ? AnyShapeStyle(.tint) : AnyShapeStyle(Color.secondary.opacity(0.6)))
                RemoteAvatar(url: friend.avatar, name: friend.name, size: 34)
                Text(friend.name).font(.system(size: 14)).lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 8).padding(.vertical, 5)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(friend.name)
        .accessibilityAddTraits(checked ? .isSelected : [])
    }

    private var compose: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Nội dung gửi").font(.system(size: 12.5, weight: .medium))
            TextEditor(text: $text)
                .font(.system(size: 13.5))
                .scrollContentBackground(.hidden)
                .frame(height: 80)
                .padding(6)
                .background(RoundedRectangle(cornerRadius: 8).strokeBorder(.quaternary))
                .overlay(alignment: .topLeading) {
                    if text.isEmpty {
                        Text("Nhập nội dung tin nhắn...").font(.system(size: 13.5)).foregroundStyle(.tertiary)
                            .padding(.horizontal, 11).padding(.vertical, 6).allowsHitTesting(false)
                    }
                }
        }
        .padding(.horizontal, 16).padding(.top, 10)
    }

    private func toggle(_ id: String) {
        if let i = selection.firstIndex(of: id) {
            selection.remove(at: i)
        } else if selection.count >= maxRecipients {
            withAnimation { limitNotice = true }
            Task {
                try? await Task.sleep(for: .seconds(2))
                withAnimation { limitNotice = false }
            }
        } else {
            selection.append(id)
        }
    }

    private func send() async {
        busy = true; message = nil
        let refusal = await engine.broadcast(text, to: selection) { id in shell.open(conversation: id) }
        busy = false
        if let refusal { message = refusal } else { dismiss() }
    }
}
