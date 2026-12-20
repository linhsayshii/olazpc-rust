import SwiftUI

// "Nhóm chung" on a profile and "Gợi ý kết bạn" in Lời mời kết bạn, as in the official client (ZaloEngine+Suggestions.swift).

// MARK: - Nhóm chung

/// Official `STR_MUTUAL_1_GROUP` / `STR_MUTUAL_X_GROUP`.
func mutualGroupsText(_ count: Int) -> String { "\(count) nhóm chung" }

/// Form section "Nhóm chung (N)" of a profile card: the groups you share with `uid`, each opening its conversation.
struct MutualGroupsSection: View {
    @Environment(ZaloEngine.self) private var engine
    let uid: String
    @State private var groups: [ContactsState.Group]?

    var body: some View {
        Section(groups.map { "Nhóm chung (\($0.count))" } ?? "Nhóm chung") {
            if let groups {
                if groups.isEmpty {
                    Text("Không có nhóm chung").foregroundStyle(.secondary)
                } else {
                    ForEach(groups) { MutualGroupRow(group: $0) }
                }
            } else {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity)
            }
        }
        .task(id: uid) {
            groups = nil
            let loaded = await engine.mutualGroups(with: uid)
            guard !Task.isCancelled else { return }
            groups = loaded ?? []
        }
    }
}

struct MutualGroupRow: View {
    @Environment(ZaloEngine.self) private var engine
    let group: ContactsState.Group

    var body: some View {
        Button { engine.openContactConversation(group.id) } label: {
            HStack(spacing: 10) {
                RemoteAvatar(url: group.avatar, name: group.name, size: 32)
                VStack(alignment: .leading, spacing: 1) {
                    Text(group.name).font(.system(size: 13, weight: .medium)).lineLimit(1)
                    if group.members > 0 {
                        Text("\(group.members) thành viên").font(.system(size: 11.5)).foregroundStyle(.secondary)
                    }
                }
                Spacer(minLength: 0)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Mở trò chuyện")
        .accessibilityElement(children: .combine)
    }
}

/// Profile sheet line (official stranger profile "Nhóm chung"): the group's name when there is one, else "N nhóm chung";
/// a menu lists them. Hidden while loading and when there is none.
struct MutualGroupsLine: View {
    @Environment(ZaloEngine.self) private var engine
    let uid: String
    var onOpen: () -> Void = {}
    @State private var groups: [ContactsState.Group] = []

    var body: some View {
        Group {
            if !groups.isEmpty {
                Menu {
                    ForEach(groups) { group in
                        Button(group.name) { engine.openContactConversation(group.id); onOpen() }
                    }
                } label: {
                    Label(groups.count == 1 ? groups[0].name : mutualGroupsText(groups.count), systemImage: "person.3")
                        .font(.system(size: 12.5))
                }
                .menuStyle(.borderlessButton)
                .fixedSize()
                .help("Nhóm chung")
            }
        }
        .task(id: uid) {
            let loaded = await engine.mutualGroups(with: uid)
            guard !Task.isCancelled else { return }
            groups = loaded ?? []
        }
    }
}

// MARK: - Gợi ý kết bạn

/// Second line of a suggestion: the shared groups, else how the server found the person (official `Me` card).
@MainActor
func suggestionSubtitle(_ suggestion: FriendSuggestion, engine: ZaloEngine) -> String {
    let shared = engine.sharedGroups(suggestion.groupIds).count
    return shared > 0 ? mutualGroupsText(shared) : suggestion.sourceText
}

struct SuggestionRow: View {
    @Environment(ZaloEngine.self) private var engine
    let suggestion: FriendSuggestion

    var body: some View {
        let subtitle = suggestionSubtitle(suggestion, engine: engine)
        HStack(spacing: 10) {
            RemoteAvatar(url: suggestion.avatar, name: suggestion.name, size: 40)
            VStack(alignment: .leading, spacing: 2) {
                Text(suggestion.name).font(.system(size: 13.5, weight: .medium)).lineLimit(1)
                if !subtitle.isEmpty {
                    Text(subtitle).font(.system(size: 12)).foregroundStyle(.secondary).lineLimit(1)
                }
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }
}

/// Detail column: a suggestion with "Bỏ qua" / "Kết bạn"; "Kết bạn" opens the request form prefilled with the official
/// greeting (nothing is sent until "Gửi lời mời kết bạn").
struct SuggestionCard: View {
    @Environment(ZaloEngine.self) private var engine
    let suggestion: FriendSuggestion
    @State private var composing = false
    @State private var message: String
    @State private var busy = false
    @State private var error: String?

    private let maxMessage = 150

    init(suggestion: FriendSuggestion) {
        self.suggestion = suggestion
        _message = State(initialValue: suggestion.defaultMessage)
    }

    var body: some View {
        let subtitle = suggestionSubtitle(suggestion, engine: engine)
        Form {
            Section {
                ContactCardHeader(avatar: suggestion.avatar, name: suggestion.name, secondaryName: suggestion.zaloName,
                                  status: subtitle.isEmpty ? nil : subtitle, uid: suggestion.id) {
                    HStack(spacing: 10) {
                        Button("Bỏ qua", action: dismiss).buttonStyle(.glass)
                        if !composing {
                            Button { composing = true } label: { Label("Kết bạn", systemImage: "person.badge.plus") }
                                .buttonStyle(.glassProminent)
                        }
                        if busy { ProgressView().controlSize(.small) }
                    }
                    .controlSize(.large)
                    .disabled(busy)
                }
            }
            .listRowBackground(Color.clear)
            if composing {
                Section("Lời nhắn") {
                    TextEditor(text: $message)
                        .font(.system(size: 13))
                        .scrollContentBackground(.hidden)
                        .frame(height: 78)
                        .disabled(busy)
                        .onChange(of: message) { _, new in
                            if new.utf16.count > maxMessage { message = new.prefixUTF16(maxMessage) }
                        }
                    Text("\(message.utf16.count)/\(maxMessage)")
                        .font(.system(size: 11)).foregroundStyle(.tertiary)
                        .frame(maxWidth: .infinity, alignment: .trailing)
                }
                Section {
                    Button(action: send) {
                        if busy { ProgressView().controlSize(.small) } else { Label("Gửi lời mời kết bạn", systemImage: "person.badge.plus") }
                    }
                    .buttonStyle(.glassProminent)
                    .controlSize(.large)
                    .disabled(busy || message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .frame(maxWidth: .infinity)
                }
                .listRowBackground(Color.clear)
            }
            if let error {
                Section { Text(error).foregroundStyle(.orange) }
            }
            MutualGroupsSection(uid: suggestion.id)
        }
        .formStyle(.grouped)
        .navigationTitle(suggestion.name)
    }

    private func dismiss() {
        busy = true
        error = nil
        Task {
            error = await engine.dismissFriendSuggestion(suggestion)
            busy = false
        }
    }

    private func send() {
        busy = true
        error = nil
        let text = message
        Task {
            let result = await engine.sendSuggestedFriendRequest(suggestion, message: text)
            busy = false
            if !result.ok { error = result.text }
        }
    }
}
