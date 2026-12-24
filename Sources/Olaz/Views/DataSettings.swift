import SwiftUI
import AppKit
import UniformTypeIdentifiers

/// "Quản lý dữ liệu" and "Xuất dữ liệu/ Nhập dữ liệu" (official Cài đặt ▸ Quản lý dữ liệu, menu Xuất dữ liệu/ Nhập dữ liệu).
/// Wording from the official `STR_RESMGMT_*`, `STR_EXPORT_*` and `STR_IMPORT_*` strings.
struct DataSettings: View {
    @Environment(ZaloEngine.self) private var engine
    @State private var usage: DataUsage?
    @State private var progress: Double?
    @State private var showChatData = false
    @State private var confirmCache = false
    @State private var confirmOthers = false
    @State private var transfer: String?
    @State private var notice: String?
    @AppStorage("olaz.exportIncludeMedia") private var includeMedia = true

    var body: some View {
        Section("Quản lý dữ liệu") {
            LabeledContent("Dung lượng Zalo sử dụng") {
                if let progress {
                    Text("Đang tính toán... \(Int(progress * 100))%").foregroundStyle(.secondary)
                } else if let usage {
                    Text(Self.bytes(usage.totalBytes)).fontWeight(.semibold)
                }
            }
            row("Dữ liệu hệ thống", "Tin nhắn văn bản và dữ liệu liệu cần thiết để vận hành ứng dụng", usage?.systemBytes)
            row("Dữ liệu trò chuyện", "Dữ liệu ảnh, video, file, và tệp ghi âm của bạn được lưu trên máy này", usage?.chatBytes) {
                Button("Xem và dọn dẹp") { showChatData = true }
                    .disabled(usage?.conversations.isEmpty ?? true)
            }
            row("Bộ nhớ đệm", "Dữ liệu tạm sinh ra để tăng tốc ứng dụng, có thể dọn dẹp để giải phóng dung lượng", usage?.cacheBytes) {
                Button("Dọn dẹp") { confirmCache = true }
                    .disabled((usage?.cacheBytes ?? 0) == 0)
            }
            if let usage, !usage.otherAccountIds.isEmpty {
                row("Tài khoản khác", "Dữ liệu của các tài khoản khác từng đăng nhập trên máy này", usage.otherAccountsBytes) {
                    Button("Xoá dữ liệu") { confirmOthers = true }
                }
            }
            HStack {
                if let usage {
                    Text("Cập nhật lần cuối lúc \(usage.computedAt.formatted(.dateTime.hour().minute())) - \(usage.computedAt.formatted(.dateTime.day().month(.twoDigits).year())).")
                        .font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                Button("Làm mới") { Task { await refresh() } }
                    .disabled(progress != nil)
            }
            if let notice {
                Text(notice).font(.caption).foregroundStyle(.secondary)
            }
        }
        PCBackupSection()
        Section("Xuất dữ liệu/ Nhập dữ liệu") {
            Toggle("Xuất kèm ảnh, video và file đã tải về máy", isOn: $includeMedia)
            LabeledContent("Xuất dữ liệu tin nhắn và media") {
                Button("Xuất dữ liệu") { export() }
            }
            LabeledContent("Nhập dữ liệu tin nhắn và media") {
                Button("Nhập dữ liệu") { importArchive() }
            }
            if let transfer {
                HStack(spacing: 6) {
                    if transfer.hasSuffix("...") { ProgressView().controlSize(.small) }
                    Text(transfer).font(.caption).foregroundStyle(.secondary)
                }
            }
            Text("Dữ liệu xuất ra chỉ nhập được vào Olaz, với cùng tài khoản Zalo. Nhập dữ liệu chỉ thêm tin nhắn còn thiếu, không ghi đè lịch sử trên máy.")
                .font(.caption).foregroundStyle(.secondary)
        }
        .disabled(engine.profile == nil || (transfer?.hasSuffix("...") ?? false))
        .task { if usage == nil { await refresh() } }
        .sheet(isPresented: $showChatData) {
            ChatDataSheet(items: usage?.conversations ?? []) { chosen in
                await engine.deleteConversationData(chosen)
                notice = "Xoá dữ liệu thành công"
                await refresh()
            }
        }
        .alert("Dọn dẹp Bộ nhớ đệm", isPresented: $confirmCache) {
            Button("Huỷ", role: .cancel) {}
            Button("Dọn dẹp") {
                Task {
                    await engine.clearDataCache()
                    notice = "Dọn dẹp thành công"
                    await refresh()
                }
            }
        } message: {
            Text("\(Self.bytes(usage?.cacheBytes ?? 0)) dữ liệu bộ nhớ đệm sẽ được xoá. Lịch sử trò chuyện của bạn sẽ không bị ảnh hưởng.\nBạn có muốn dọn dẹp bộ nhớ đệm?")
        }
        .alert("Xoá dữ liệu Tài khoản khác", isPresented: $confirmOthers) {
            Button("Huỷ", role: .cancel) {}
            Button("Xoá dữ liệu", role: .destructive) {
                Task {
                    await engine.deleteOtherAccountsData(usage?.otherAccountIds ?? [])
                    notice = "Xoá dữ liệu thành công"
                    await refresh()
                }
            }
        } message: {
            let count = usage?.otherAccountIds.count ?? 0
            Text("Dữ liệu trò chuyện của \(count) tài khoản khác từng đăng nhập sẽ được xoá khỏi máy này.\nLưu ý: dữ liệu này sẽ không thể khôi phục sau khi bị xóa.")
        }
    }

    private func row(_ title: String, _ detail: String, _ bytes: Int64?) -> some View {
        row(title, detail, bytes) { EmptyView() }
    }

    private func row(_ title: String, _ detail: String, _ bytes: Int64?,
                     @ViewBuilder action: () -> some View) -> some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(detail).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
            if let bytes { Text(Self.bytes(bytes)).monospacedDigit().foregroundStyle(.secondary) }
            action()
        }
    }

    private func refresh() async {
        progress = 0
        usage = await engine.scanDataUsage { progress = $0 }
        progress = nil
    }

    private func export() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.zip]
        panel.nameFieldStringValue = "Olaz_\(Date().formatted(.iso8601.year().month().day())).zip"
        panel.message = "Lưu vào:"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task {
            transfer = "Đang xuất dữ liệu..."
            do {
                try await engine.exportData(to: url, includeMedia: includeMedia)
                transfer = "Xuất dữ liệu thành công, bạn có thể nhập dữ liệu tại: \(url.path)"
            } catch {
                transfer = (error as? DataTransferError)?.errorDescription ?? "Đã xảy ra lỗi khi xuất dữ liệu"
            }
        }
    }

    private func importArchive() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.zip]
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task {
            transfer = "Đang nhập dữ liệu..."
            do {
                let added = try await engine.importData(from: url)
                transfer = "Nhập dữ liệu thành công (\(added) tin nhắn mới)"
                await refresh()
            } catch {
                transfer = (error as? DataTransferError)?.errorDescription ?? "Đã xảy ra lỗi khi nhập dữ liệu"
            }
        }
    }

    static func bytes(_ value: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: value, countStyle: .file)
    }
}

/// "Sao lưu tin nhắn" (official backup-msg, `STR_BACKUP_MSG_*`): back up this Mac's messages for the phone to restore.
private struct PCBackupSection: View {
    @Environment(ZaloEngine.self) private var engine
    @State private var existing: PCBackupInfo?
    @State private var checking = false
    @State private var running: (Double, String)?
    @State private var result: String?
    @State private var confirmReplace = false

    var body: some View {
        Section("Sao lưu tin nhắn") {
            Text("Sao lưu tin nhắn văn bản Zalo PC để khôi phục trên điện thoại")
            Text("Bản sao lưu tồn tại trong 3 ngày kể từ ngày tạo. Khôi phục trên điện thoại trước khi hết hạn.")
                .font(.caption).foregroundStyle(.secondary)
            if checking {
                HStack(spacing: 6) { ProgressView().controlSize(.small); Text("Đang kiểm tra...").foregroundStyle(.secondary) }
            } else if let existing {
                LabeledContent("Bản sao lưu", value: DataSettings.bytes(existing.sizeBytes))
                if !existing.deviceName.isEmpty { LabeledContent("Thiết bị", value: existing.deviceName) }
                if let created = existing.createdAt {
                    LabeledContent("Thời gian", value: created.formatted(date: .numeric, time: .shortened))
                }
                if let expires = existing.expiresAt {
                    Text("Bản sao lưu này chỉ tồn tại đến \(expires.formatted(date: .numeric, time: .shortened)).")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            if let running {
                VStack(alignment: .leading, spacing: 4) {
                    ProgressView(value: running.0)
                    Text(running.1).font(.caption).foregroundStyle(.secondary)
                }
            } else {
                HStack {
                    if let result { Text(result).font(.caption).foregroundStyle(.secondary) }
                    Spacer()
                    Button(existing == nil ? "Sao lưu" : "Tạo mới bản sao lưu") {
                        if existing != nil { confirmReplace = true } else { start() }
                    }
                    .disabled(checking || engine.profile == nil)
                }
            }
        }
        .task { await check() }
        .alert("Bạn đang có bản sao lưu tin nhắn", isPresented: $confirmReplace) {
            Button("Để sau", role: .cancel) {}
            Button("Tạo mới bản sao lưu", role: .destructive) { start() }
        } message: {
            Text("Tạo bản sao lưu mới sẽ thay thế bản sao lưu hiện tại.")
        }
    }

    private func check() async {
        checking = true
        existing = try? await engine.pcBackupStatus()
        checking = false
    }

    private func start() {
        result = nil
        running = (0, "Đang sao lưu tin nhắn...")
        Task {
            do {
                let summary = try await engine.createPCBackup { value, text in running = (value, text) }
                result = "Đã sao lưu \(summary.messages) tin nhắn của \(summary.conversations) trò chuyện. Mở Zalo trên điện thoại để khôi phục."
                await check()
            } catch {
                result = "Đã xảy ra lỗi trong quá trình sao lưu. " + ((error as? PCBackupError)?.errorDescription ?? "Vui lòng thử lại sau.")
            }
            running = nil
        }
    }
}

/// "Xem và dọn dẹp": conversations with downloaded media, filtered and picked, then "Xoá dữ liệu".
private struct ChatDataSheet: View {
    enum Filter: String, CaseIterable, Identifiable {
        case all = "Tất cả trò chuyện", single = "Cá nhân", group = "Nhóm"
        var id: String { rawValue }
    }

    let items: [ConversationDataUsage]
    let delete: ([ConversationDataUsage]) async -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var filter = Filter.all
    @State private var query = ""
    @State private var selected: Set<String> = []
    @State private var confirm = false
    @State private var deleting = false

    private var shown: [ConversationDataUsage] {
        items.filter { item in
            switch filter {
            case .all: true
            case .single: !item.isGroup
            case .group: item.isGroup
            }
        }.filter { query.isEmpty || ZaloEngine.contactFold($0.name).contains(ZaloEngine.contactFold(query)) }
    }

    private var chosen: [ConversationDataUsage] { items.filter { selected.contains($0.id) } }
    private var chosenBytes: Int64 { chosen.reduce(0) { $0 + $1.bytes } }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Dữ liệu trò chuyện").font(.title3.weight(.semibold))
            Text("Dọn dẹp tin nhắn ảnh, video, file hoặc tệp ghi âm của trò chuyện để giải phóng dung lượng trên máy. Tin nhắn văn bản của các trò chuyện này sẽ không bị xoá")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            HStack {
                Picker("", selection: $filter) {
                    ForEach(Filter.allCases) { Text($0.rawValue).tag($0) }
                }
                .labelsHidden().fixedSize()
                TextField("Nhập tên trò chuyện", text: $query).textFieldStyle(.roundedBorder)
            }
            List(shown) { item in
                Toggle(isOn: Binding(get: { selected.contains(item.id) },
                                     set: { if $0 { selected.insert(item.id) } else { selected.remove(item.id) } })) {
                    HStack(spacing: 10) {
                        RemoteAvatar(url: item.avatar, name: item.name, size: 28)
                        Text(item.name).lineLimit(1)
                        Spacer()
                        Text(DataSettings.bytes(item.bytes)).monospacedDigit().foregroundStyle(.secondary)
                    }
                }
                .toggleStyle(.checkbox)
            }
            .frame(minHeight: 280)
            HStack {
                Text("\(items.count) hội thoại").font(.caption).foregroundStyle(.secondary)
                Spacer()
                Button("Huỷ") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Xoá dữ liệu") { confirm = true }
                    .disabled(selected.isEmpty || deleting)
            }
        }
        .padding(20)
        .frame(width: 520, height: 520)
        .alert("Xoá dữ liệu \(DataSettings.bytes(chosenBytes))", isPresented: $confirm) {
            Button("Huỷ", role: .cancel) {}
            Button("Xoá dữ liệu", role: .destructive) {
                Task {
                    deleting = true
                    await delete(chosen)
                    dismiss()
                }
            }
        } message: {
            Text("Ghi chú: Nội dung tin nhắn sẽ không bị xoá")
        }
    }
}
