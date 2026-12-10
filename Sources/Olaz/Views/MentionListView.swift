import SwiftUI

/// Filters of the official "Nhắc bạn" tab (`IMPORTANT_TAB_FILTER`).
enum MentionFilter: String, CaseIterable, Identifiable {
    case all, me, group, urgent, important

    var id: String { rawValue }
    var title: String {
        switch self {
        case .all: "Tất cả"
        case .me: "Nhắc bạn"
        case .group: "Nhắc nhóm"
        case .urgent: "Khẩn cấp"
        case .important: "Quan trọng"
        }
    }

    /// The official `notiType` of a message: urgency first, then a mention of me, else "@All".
    static func kind(of message: ChatMessage, myUid: String) -> MentionFilter {
        if message.urgency == 2 { return .urgent }
        if message.urgency == 1 { return .important }
        return message.mentions.contains { $0.uid == myUid } ? .me : .group
    }
}

/// Middle column of the "Nhắc bạn" sidebar row (official mention tab): the newest messages that @mention you or the
/// whole group, or were sent as important / urgent. A click opens the chat at that message.
struct MentionListColumn: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell
    @State private var items: [MentionItem]?
    @State private var filter: MentionFilter = .all
    @State private var selected: String?

    var body: some View {
        let myUid = engine.profile?.userId ?? ""
        let shown = (items ?? []).filter { filter == .all || $0.kind == filter }
        let isActive = shell.destination == .mentions
        Group {
            if items == nil {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if shown.isEmpty {
                ContentUnavailableView {
                    Label(items?.isEmpty == false ? "Không tìm thấy kết quả." : "Chưa có tin nhắn nhắc đến bạn.", systemImage: "at")
                } description: {
                    if items?.isEmpty != false { Text("Vui lòng kiểm tra lại sau.") }
                }
            } else {
                List(shown, selection: $selected) { item in
                    MentionRow(item: item)
                        .tag(item.id)
                        .contextMenu {
                            Button("Xem tin nhắn gốc", systemImage: "arrow.uturn.right") { open(item.message) }
                        }
                }
                .listStyle(.inset)
                .onChange(of: selected) { _, id in
                    if let item = shown.first(where: { $0.id == id }) { open(item.message) }
                }
            }
        }
        .safeAreaBar(edge: .top) {
            Picker("Lọc", selection: $filter) {
                ForEach(MentionFilter.allCases) { Text($0.title).tag($0) }
            }
            .pickerStyle(.menu)
            .labelsHidden()
            .fixedSize()
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
        }
        // Reload when the tab opens and when a new message arrives anywhere (the list is a store query). The column stays
        // mounted behind the others, so it reads the conversation list only while it is shown.
        .task(id: isActive ? engine.conversations.lazy.compactMap { $0.preview?.date }.max() ?? .distantPast : nil) {
            guard isActive else { return }
            await reload(myUid: myUid)
        }
    }

    private func reload(myUid: String) async {
        let names = Dictionary(engine.conversations.map { ($0.id, $0.displayName) }, uniquingKeysWith: { a, _ in a })
        items = await engine.mentionedMessages().map {
            MentionItem(message: $0, conversationName: names[$0.conversationId] ?? "Nhóm", kind: MentionFilter.kind(of: $0, myUid: myUid))
        }
    }

    private func open(_ message: ChatMessage) {
        shell.messageJump = message
        shell.selection = message.conversationId
    }
}

struct MentionItem: Identifiable, Equatable {
    var message: ChatMessage
    var conversationName: String
    var kind: MentionFilter
    var id: String { message.conversationId + "|" + message.id }
}

private struct MentionRow: View {
    let item: MentionItem
    private var message: ChatMessage { item.message }
    private var kind: MentionFilter { item.kind }

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            RemoteAvatar(url: message.senderAvatar, name: message.senderName, size: 36)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(item.conversationName)
                        .font(.system(size: 13, weight: .semibold))
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    Text(Self.time(message.date))
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                }
                HStack(spacing: 4) {
                    Image(systemName: kind == .urgent ? "bell.badge.fill" : kind == .important ? "exclamationmark.circle.fill" : "at")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(kind == .urgent ? Color.red : Color.orange)
                    Text("\(message.senderName): \(message.text)")
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
            }
        }
        .padding(.vertical, 4)
        .accessibilityElement(children: .combine)
    }

    /// Hour for today, otherwise day/month (official `getHourTimeFromMilisecond` keeps the date for older items).
    static func time(_ date: Date) -> String {
        if Calendar.current.isDateInToday(date) { return ChatFormat.time(date) }
        return date.formatted(.dateTime.day(.twoDigits).month(.twoDigits))
    }
}

extension ZaloEngine {
    /// "Nhắc bạn": newest messages that @mention you or "@All", or were sent as important / urgent (local store).
    func mentionedMessages(limit: Int = 200) async -> [ChatMessage] {
        guard let store = sqliteStore, let myUid = profile?.userId, !myUid.isEmpty else { return [] }
        let rows = (try? await store.mentionedMessages(myUid: myUid, limit: limit)) ?? []
        return rows.filter { !isConversationLocked($0.conversationId) && !conversationActions.isHidden($0.conversationId) }
    }
}
