import SwiftUI

/// The Settings window (⌘,): one tab per topic, each a grouped `Form`. The notification, hidden-chat and sticker tabs embed the
/// sections of their own files, which read and write the official client's settings.
struct SettingsView: View {
    @Environment(ZaloEngine.self) private var engine

    var body: some View {
        if engine.appLock.isLocked {
            ContentUnavailableView("\(AppBrand.name) đang khóa", systemImage: "lock.fill", description: Text("Mở khóa ở cửa sổ chính để xem cài đặt."))
                .frame(width: 580, height: 300)
        } else {
            tabs
        }
    }

    private var tabs: some View {
        TabView {
            Tab("Chung", systemImage: "gearshape") {
                SettingsPane(height: 300) { GeneralSettings() }
            }
            Tab("Giao diện", systemImage: "paintpalette") {
                SettingsPane(height: 700) { AppearanceSettings() }
            }
            Tab("Thông báo", systemImage: "bell.badge") {
                SettingsPane(height: 440) { NotificationSettingsView() }
            }
            Tab("Quyền riêng tư", systemImage: "lock") {
                SettingsPane(height: 720) { PrivacySettings() }
            }
            Tab("Dữ liệu", systemImage: "internaldrive") {
                SettingsPane(height: 600) { DataSettings() }
            }
            Tab("Sticker", systemImage: "face.smiling") {
                SettingsPane(height: 160) { StickerSettingsSection() }
            }
            Tab("Agent", systemImage: "sparkles") {
                SettingsPane(height: engine.agents.isOn ? 640 : 160) { AgentSettings() }
            }
            Tab("Tài khoản", systemImage: "person.crop.circle") {
                SettingsPane(height: 480) { AccountSettings() }
            }
        }
    }
}

/// One tab's grouped form at the window's fixed width, wide enough for all the tabs (one that does not fit hides
/// behind »); a tall section list scrolls instead of resizing the window.
private struct SettingsPane<Content: View>: View {
    let height: CGFloat
    @ViewBuilder var content: Content

    var body: some View {
        Form { content }
            .formStyle(.grouped)
            .frame(width: 580, height: height)
    }
}

// MARK: - Chung

private struct GeneralSettings: View {
    @AppStorage("olaz.appearance") private var appearance = Appearance.system
    @AppStorage(OlazPrefs.rustCalls) private var rustCalls = true

    var body: some View {
        Section("Chế độ giao diện") {
            Picker("Chế độ", selection: $appearance) {
                ForEach(Appearance.allCases) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented)
        }
        Section("Cuộc gọi") {
            Toggle(isOn: $rustCalls) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Gọi điện bằng \(AppBrand.name)")
                    Text("Tắt để gọi bằng trình gọi của Zalo nếu cuộc gọi gặp lỗi.").font(.caption).foregroundStyle(.secondary)
                }
            }
        }
        // Only a bundled app has a version; a bare `swift run` binary has none to show.
        if let version = Self.version {
            Section("Về \(AppBrand.name)") {
                LabeledContent("Phiên bản", value: version)
            }
        }
    }

    private static var version: String? {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String
        let build = info?["CFBundleVersion"] as? String
        switch (short, build) {
        case (let short?, let build?) where short != build: return "\(short) (\(build))"
        default: return short
        }
    }
}

// MARK: - Quyền riêng tư

/// Hidden-chat setup. The official section only exists once the adapter published and the feature is on, so the tab says why
/// it is empty otherwise.
private struct PrivacySettings: View {
    @Environment(ZaloEngine.self) private var engine

    var body: some View {
        let state = engine.conversationActions
        AppLockSettingsSection()
        if state.loaded, state.hiddenEnabled {
            HiddenChatSettingsSection()
        } else {
            Section("Thiết lập ẩn trò chuyện") {
                Text(state.loaded ? "Tính năng ẩn trò chuyện chưa được bật cho tài khoản này." : "Đang tải thiết lập từ Zalo…")
                    .foregroundStyle(.secondary)
            }
        }
        AccountPrivacySection()
        QuickMessagesSection()
        BlockedUsersSection()
    }
}

/// "Quản lý tin nhắn nhanh": add, edit and delete; in a chat, "/" + keyword inserts one.
private struct QuickMessagesSection: View {
    @Environment(ZaloEngine.self) private var engine
    @State private var keyword = ""
    @State private var text = ""
    @State private var editing: String?
    @State private var busy = false

    var body: some View {
        Section("Tin nhắn nhanh") {
            if let items = engine.quickMessages {
                if items.isEmpty { Text("Chưa có tin nhắn nhanh nào.").foregroundStyle(.secondary) }
                ForEach(items) { item in
                    HStack {
                        Text("/\(item.keyword)").fontWeight(.semibold)
                        Text(item.text).lineLimit(1).foregroundStyle(.secondary)
                        Spacer()
                        Button("Sửa") { editing = item.id; keyword = item.keyword; text = item.text }
                        Button("Xóa", role: .destructive) {
                            if editing == item.id { editing = nil }
                            Task { await engine.deleteQuickMessage(item.id) }
                        }
                    }
                }
            } else {
                ProgressView().controlSize(.small)
            }
            HStack {
                TextField("Phím tắt", text: $keyword).frame(width: 110)
                TextField("Nội dung tin nhắn", text: $text)
                Button(editing == nil ? "Tạo mới" : "Lưu") {
                    Task {
                        busy = true
                        if await engine.saveQuickMessage(id: editing, keyword: keyword, text: text) {
                            keyword = ""; text = ""; editing = nil
                        }
                        busy = false
                    }
                }
                .disabled(busy || keyword.trimmingCharacters(in: .whitespaces).isEmpty || text.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .task { if engine.quickMessages == nil { await engine.loadQuickMessages() } }
    }
}

/// Official Cài đặt ▸ Quyền riêng tư sections, in the official order: birthday and online status; messages and calls;
/// "Nguồn tìm kiếm"; "Cho phép người lạ kết bạn". All live on the server except the typing indicator. A setting the
/// server did not send stays disabled.
private struct AccountPrivacySection: View {
    @Environment(ZaloEngine.self) private var engine
    @AppStorage(OlazPrefs.sendTyping) private var sendTyping = true

    var body: some View {
        Group {
            Section("Quyền riêng tư") {
                picker(.viewBirthday)
                toggle(.showOnlineStatus)
            }
            Section("Tin nhắn và cuộc gọi") {
                toggle(.displaySeenStatus)
                picker(.receiveMessage, subtitle: "Ai được nhắn tin cho bạn")
                picker(.acceptStrangerCall, subtitle: "Ai được gọi điện cho bạn")
                Toggle("Hiển thị trạng thái đang soạn tin", isOn: $sendTyping)
            }
            Section("Nguồn tìm kiếm") {
                toggle(.addFriendViaPhone, subtitle: engine.profile?.phone.flatMap { $0.isEmpty ? nil : $0 })
            }
            Section("Cho phép người lạ kết bạn") {
                toggle(.addFriendViaQR)
                toggle(.addFriendViaGroup)
                toggle(.addFriendViaContact)
                toggle(.displayOnRecommendFriend)
            }
        }
        .task { if engine.privacy == nil { await engine.loadPrivacy() } }
    }

    private func toggle(_ key: PrivacyKey, subtitle: String? = nil) -> some View {
        Toggle(isOn: Binding(
            get: { (engine.privacy?[key] ?? 0) != 0 },
            set: { on in Task { await engine.setPrivacy(key, value: on ? 1 : 0) } })) {
            Text(key.title)
            if let subtitle { Text(subtitle) }
        }
        .disabled(engine.privacy?[key] == nil)
    }

    private func picker(_ key: PrivacyKey, subtitle: String? = nil) -> some View {
        Picker(selection: Binding(
            get: { engine.privacy?[key] ?? key.options[0].value },
            set: { value in Task { await engine.setPrivacy(key, value: value) } })) {
            ForEach(key.options, id: \.value) { Text($0.label).tag($0.value) }
        } label: {
            Text(key.title)
            if let subtitle { Text(subtitle) }
        }
        .disabled(engine.privacy?[key] == nil)
    }
}

/// "Tài khoản đã chặn" (official Cài đặt ▸ Quyền riêng tư ▸ Danh sách chặn): who I blocked, with "Bỏ chặn".
private struct BlockedUsersSection: View {
    @Environment(ZaloEngine.self) private var engine
    @State private var busy: String?

    var body: some View {
        Section("Tài khoản đã chặn") {
            if let users = engine.blockedUsers {
                if users.isEmpty {
                    Text("Bạn chưa chặn tài khoản nào.").foregroundStyle(.secondary)
                }
                ForEach(users) { user in
                    HStack(spacing: 10) {
                        RemoteImage(url: user.avatar, contentMode: .fill, maxPixelSize: 64) {
                            Image(systemName: "person.crop.circle.fill").resizable().foregroundStyle(.tertiary)
                        }
                        .frame(width: 28, height: 28)
                        .clipShape(Circle())
                        Text(user.name.isEmpty ? "Người dùng Zalo" : user.name)
                        Spacer()
                        if busy == user.id {
                            ProgressView().controlSize(.small)
                        } else {
                            Button("Bỏ chặn") {
                                Task { busy = user.id; await engine.setBlocked(user.id, blocked: false); busy = nil }
                            }
                        }
                    }
                }
            } else {
                Text("Đang tải…").foregroundStyle(.secondary)
            }
        }
        .task { await engine.loadBlockedUsers() }
    }
}

// MARK: - Tài khoản

private struct AccountSettings: View {
    @Environment(ZaloEngine.self) private var engine
    @State private var editingProfile = false
    @State private var showingQR = false

    var body: some View {
        Section {
            HStack(spacing: 14) {
                if let profile = engine.profile {
                    RemoteAvatar(url: profile.avatar, name: profile.displayName, size: 52)
                } else {
                    Image(systemName: "person.crop.circle.fill")
                        .font(.system(size: 52))
                        .foregroundStyle(.tertiary)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(engine.profile?.displayName ?? "Chưa đăng nhập")
                        .font(.system(size: 15, weight: .semibold))
                    if let phone = engine.profile?.phone, !phone.isEmpty {
                        Text(phone).font(.callout).foregroundStyle(.secondary)
                    } else {
                        Text("Tài khoản Zalo").font(.callout).foregroundStyle(.secondary)
                    }
                }
            }
            .padding(.vertical, 4)
            .accessibilityElement(children: .combine)
        }
        Section {
            Button("Cập nhật thông tin") { editingProfile = true }
            Button("Mã QR của tôi") { showingQR = true }
        }
        .disabled(engine.profile == nil)
        .sheet(isPresented: $editingProfile) { MyProfileEditSheet() }
        .sheet(isPresented: $showingQR) { MyQRCodeSheet() }
        Section("Sao lưu & đồng bộ") {
            LabeledContent("Đồng bộ tin nhắn từ điện thoại") {
                Button("Đồng bộ ngay") { engine.startTransfer() }
                    .disabled(!engine.canStartTransfer)
            }
        }
        Section("Engine") {
            LabeledContent("Giao thức") { Text("Zalo PC \(engine.clientVersion ?? "—") (mã chính thức)") }
            LabeledContent("Hội thoại") { Text(engine.conversationActions.hiddenKnown ? "\(engine.visibleConversations.count)" : "—") }
            if engine.attestEnforced {
                Label(ZaloEngine.attestWarningText, systemImage: "exclamationmark.triangle.fill")
                    .font(.caption)
                    .foregroundStyle(.orange)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        Section {
            Button("Đăng xuất", role: .destructive) { engine.logOut() }
                .disabled(engine.profile == nil)
        }
    }
}
