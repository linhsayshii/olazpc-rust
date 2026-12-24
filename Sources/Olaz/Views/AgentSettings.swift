import SwiftUI

/// Settings ▸ "Agent": which chats AI agents may use over MCP, how much they may send, and what they did.
struct AgentSettings: View {
    @Environment(ZaloEngine.self) private var engine
    @State private var picking = false
    @State private var copied: String?
    @State private var showsAllDoings = false
    /// How many of the last things agents did are shown before "Xem tất cả".
    private static let fewDoings = 10

    var body: some View {
        @Bindable var agents = engine.agents
        Section {
            Toggle(isOn: $agents.isOn) {
                Text("Cho agent dùng \(AppBrand.name)")
                Text("Claude, Codex, Antigravity, Hermes Agent và các agent hỗ trợ MCP trên máy này nhắn tin được bằng tài khoản của bạn, trong những cuộc trò chuyện bạn chọn.")
            }
            if agents.isOn {
                Picker(selection: $agents.perMinute) {
                    ForEach(AgentAccess.limits, id: \.self) { Text($0 == 0 ? "Chỉ đọc, không gửi" : "\($0) tin mỗi phút").tag($0) }
                } label: {
                    Text("Agent được gửi")
                    Text("\(AppBrand.name) không hỏi lại trước khi gửi. Tính chung tin nhắn, tệp và cảm xúc của mọi agent.")
                }
            }
        } footer: {
            if agents.isOn {
                Text("Tin nhắn agent đọc, kể cả tin mã hóa đầu cuối, được gửi tới dịch vụ AI của agent đó. Người nhắn cho bạn có thể viết tin để lừa agent làm theo ý họ.")
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        if agents.isOn {
            chats
            files
            connection
            doings
        }
    }

    private var chats: some View {
        Section {
            let chats = engine.agentChats
            if chats.isEmpty { Text("Chưa chọn cuộc trò chuyện nào").foregroundStyle(.secondary) }
            ForEach(chats) { chat in
                HStack(spacing: 10) {
                    RemoteAvatar(url: chat.avatar, name: chat.displayName, size: 28)
                    Text(chat.displayName).lineLimit(1)
                    Spacer()
                    Button("Bỏ") { change { $0.remove(chat.id) } }
                        .accessibilityLabel("Bỏ \(chat.displayName)")
                }
            }
        } header: {
            HStack {
                Text("Cuộc trò chuyện agent được dùng")
                Spacer()
                Button("Thêm") { picking = true }
                    .disabled(engine.profile == nil || !engine.conversationActions.hiddenKnown)
            }
        }
        .sheet(isPresented: $picking) {
            AgentChatPicker { ids in change { $0.formUnion(ids) } }
        }
    }

    private var files: some View {
        Section {
            if let folder = engine.agents.folder {
                HStack(spacing: 10) {
                    Text((folder as NSString).abbreviatingWithTildeInPath).lineLimit(1).truncationMode(.middle).help(folder)
                    Spacer()
                    Button("Bỏ") { engine.agents.folder = nil }
                        .accessibilityLabel("Bỏ thư mục")
                }
            } else {
                Text("Chưa chọn thư mục nào, agent không gửi được tệp").foregroundStyle(.secondary)
            }
        } header: {
            HStack {
                Text("Thư mục agent được lấy tệp để gửi")
                Spacer()
                Button(engine.agents.folder == nil ? "Chọn thư mục" : "Đổi", action: pickFolder)
            }
        } footer: {
            Text("Agent gửi được mọi tệp trong thư mục này và các thư mục con, trừ tệp ẩn. Nên chọn một thư mục riêng, chỉ để những tệp bạn muốn gửi.")
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func pickFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.message = "Thư mục agent được lấy tệp để gửi"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        engine.agents.folder = url.path
    }

    private var connection: some View {
        Section {
            ForEach(AgentPipe.setups, id: \.agent) { setup in
                LabeledContent {
                    Button(copied == setup.agent ? "Đã sao chép" : "Sao chép") {
                        NSPasteboard.general.clearContents()
                        copied = NSPasteboard.general.setString(setup.text, forType: .string) ? setup.agent : nil
                    }
                    .accessibilityLabel("Sao chép cho \(setup.agent)")
                } label: {
                    Text(setup.agent)
                    Text(setup.note ?? setup.text).textSelection(.enabled)
                }
            }
            LabeledContent {} label: {
                Text("Agent khác")
                Text("Thêm một máy chủ MCP với lệnh \(AgentPipe.program) và tham số --mcp").textSelection(.enabled)
            }
            LabeledContent("Đang kết nối") {
                let names = engine.agents.here.sorted { $0.key < $1.key }.map(\.value)
                Text(names.isEmpty ? "Chưa có agent nào" : names.joined(separator: ", "))
            }
        } header: {
            Text("Kết nối")
        } footer: {
            Text("Với các lệnh: dán vào Terminal và chạy một lần, trong lúc \(AppBrand.name) đang mở.")
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    @ViewBuilder private var doings: some View {
        // What was done in a hidden chat is not told.
        let done = engine.agents.done.filter { !($0.chat.map(engine.conversationActions.isHidden) ?? false) }
        if !done.isEmpty {
            Section {
                ForEach(done.prefix(showsAllDoings ? done.count : Self.fewDoings)) { one in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(one.what).lineLimit(2)
                        Text(detail(one)).font(.caption).foregroundStyle(.secondary)
                    }
                }
            } header: {
                HStack {
                    Text("Agent vừa làm")
                    Spacer()
                    if done.count > Self.fewDoings {
                        Button(showsAllDoings ? "Thu gọn" : "Xem tất cả") { showsAllDoings.toggle() }
                    }
                }
            }
        }
    }

    private func detail(_ one: AgentAccess.Done) -> String {
        let chat = one.chat.flatMap { id in engine.conversations.first { $0.id == id }?.displayName }
        return [one.at.formatted(date: .omitted, time: .shortened), one.agent, chat].compactMap(\.self).joined(separator: " · ")
    }

    private func change(_ change: (inout Set<String>) -> Void) {
        guard let me = engine.profile?.userId else { return }
        var picked = engine.agents.picked(by: me)
        change(&picked)
        engine.agents.pick(picked, for: me)
    }
}

/// "Cho agent dùng": the chats to add, hidden ones left out.
private struct AgentChatPicker: View {
    let add: (Set<String>) -> Void

    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var search = ""
    @State private var selected: Set<String> = []

    private var rows: [ZaloEngine.ConversationSummary] {
        let taken = Set(engine.agentChats.map(\.id))
        let needle = ZaloEngine.contactFold(search).trimmingCharacters(in: .whitespaces)
        return engine.visibleConversations.filter {
            !taken.contains($0.id)
                && (needle.isEmpty || ZaloEngine.contactFold($0.displayName).contains(needle))
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            SheetHeader(title: "Cho agent dùng") { dismiss() }
            TextField("Tìm cuộc trò chuyện", text: $search).textFieldStyle(.roundedBorder)
                .padding(.horizontal, 16).padding(.bottom, 10)
            let rows = rows
            List(rows) { chat in
                Toggle(isOn: Binding(get: { selected.contains(chat.id) },
                                     set: { if $0 { selected.insert(chat.id) } else { selected.remove(chat.id) } })) {
                    HStack(spacing: 10) {
                        RemoteAvatar(url: chat.avatar, name: chat.displayName, size: 30)
                        Text(chat.displayName).lineLimit(1)
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .toggleStyle(.checkbox)
            }
            .listStyle(.plain)
            .overlay { if rows.isEmpty { Text("Không còn cuộc trò chuyện nào").foregroundStyle(.secondary) } }
            Divider()
            SheetFooter(message: nil, hint: selected.isEmpty ? "Chọn cuộc trò chuyện" : "Đã chọn \(selected.count)", action: "Thêm",
                        busy: false, disabled: selected.isEmpty, cancel: { dismiss() }) {
                add(selected)
                dismiss()
            }
        }
        .frame(width: 420, height: 520)
    }
}
