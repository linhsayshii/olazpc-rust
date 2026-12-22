import SwiftUI

/// Types the code, or counts down while too many wrong ones block it (official `app-lock__main`).
private struct AppLockCodeEntry: View {
    @Environment(ZaloEngine.self) private var engine
    let wrongText: String
    let submit: (String) -> AppLock.Verdict

    @State private var verdict = AppLock.Verdict.ok
    @State private var entries = 0

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            VStack(spacing: 12) {
                if let left = engine.appLock.blockedFor(now: context.date) {
                    Text("Nhập sai quá số lần quy định. Vui lòng nhập lại sau")
                    Text(Self.clock(left)).font(.system(size: 20, weight: .semibold)).monospacedDigit()
                } else {
                    PINEntryField { code in
                        verdict = submit(code)
                        // Not after the right code: a new field would take the focus from the chat being opened.
                        if verdict != .ok { entries += 1 }
                    }
                    .id(entries)
                    .accessibilityLabel("Nhập mã khóa")
                    if let message { Text(message).foregroundStyle(.red) }
                }
            }
            .font(.system(size: 12.5))
            .multilineTextAlignment(.center)
        }
    }

    private var message: String? {
        switch verdict {
        case .ok, .lockedOut: nil
        case .wrong: wrongText
        case .unreadable: "Không đọc được mã khóa trong Keychain. Hãy mở lại \(AppBrand.name), hoặc đăng xuất để đặt mã mới."
        }
    }

    static func clock(_ seconds: TimeInterval) -> String {
        let total = Int(seconds.rounded(.up))
        return String(format: "%02d : %02d : %02d", total / 3600, total / 60 % 60, total % 60)
    }
}

/// Fades the lock screen in and out. Locked, the shell is taken down once the lock screen is opaque, so nothing behind it can
/// be read, focused or clicked; unlocked, the lock screen waits until the new shell is laid out.
struct AppLockCover: View {
    @Environment(ZaloEngine.self) private var engine

    private static let fade = 0.2

    var body: some View {
        let lock = engine.appLock
        let shows = (engine.phase == .ready || engine.phase == .signingIn) && (lock.isLocked || lock.coversShell)
        ZStack {
            if shows {
                AppLockScreen()
                    .allowsHitTesting(lock.isLocked)
                    .transition(.opacity)
            }
        }
        // At launch there is nothing to fade from.
        .animation(lock.isLocked && !lock.coversShell ? nil : .smooth(duration: Self.fade), value: shows)
        .task(id: [lock.isLocked, lock.coversShell]) {
            guard lock.coversShell else { return }
            try? await Task.sleep(for: .seconds(lock.isLocked ? Self.fade + 0.05 : 0.1))
            if !Task.isCancelled { lock.uncoverShell() }
        }
    }
}

/// The locked window.
private struct AppLockScreen: View {
    @Environment(ZaloEngine.self) private var engine
    @State private var confirmsSignOut = false

    var body: some View {
        VStack(spacing: 16) {
            RemoteAvatar(url: engine.profile?.avatar, name: engine.profile?.displayName ?? AppBrand.name, size: 84)
                .accessibilityHidden(true)
            Text(engine.profile?.displayName ?? AppBrand.name).font(.system(size: 18, weight: .semibold))
            Text("Nhập mã khóa").font(.system(size: 13)).foregroundStyle(.secondary)
            AppLockCodeEntry(wrongText: "Sai mã khóa. Vui lòng nhập lại") { engine.unlockApp($0) }
            Button("Đăng xuất") { confirmsSignOut = true }
                .buttonStyle(.link)
                .padding(.top, 8)
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(BrandBackground())
        .alert("Bạn có muốn đăng xuất khỏi \(AppBrand.name)?", isPresented: $confirmsSignOut) {
            Button("Đăng xuất", role: .destructive) { engine.logOut() }
            Button("Không", role: .cancel) {}
        } message: {
            Text("Mã khóa sẽ được xóa. Bạn cần quét mã QR bằng điện thoại để đăng nhập lại.")
        }
    }
}

/// Creates the code, or removes it when one is set (official popup of ⌘L and Settings).
struct AppLockSheet: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    /// The code was created or removed.
    var onDone: () -> Void

    @State private var removes: Bool?
    @State private var first: String?
    @State private var error: String?

    var body: some View {
        VStack(spacing: 16) {
            Text(isRemoving ? "Xóa mã khóa màn hình" : "Tạo mã khóa màn hình \(AppBrand.name)")
                .font(.system(size: 15, weight: .semibold))
            Text(prompt).font(.system(size: 13.5)).multilineTextAlignment(.center)
            if isRemoving {
                AppLockCodeEntry(wrongText: "Sai mã khóa") { code in
                    let verdict = engine.appLock.removeCode(code)
                    if verdict == .ok { finish() }
                    return verdict
                }
            } else {
                PINEntryField(onDone: create).id(first == nil)
                if let error {
                    Text(error).font(.system(size: 12.5)).foregroundStyle(.red).multilineTextAlignment(.center)
                }
            }
            Button("Hủy") { dismiss() }.buttonStyle(.glass).keyboardShortcut(.cancelAction)
        }
        .padding(22)
        .frame(width: 380)
        .onAppear { removes = engine.appLock.hasCode }
    }

    /// Fixed when the sheet opens: the title must not flip while it closes.
    private var isRemoving: Bool { removes ?? engine.appLock.hasCode }

    private var prompt: String {
        if isRemoving { return "Để xóa mã khóa, vui lòng nhập mã khóa hiện tại" }
        return first == nil ? "Tạo mã khóa gồm 4 chữ số giúp bảo mật tài khoản Zalo của bạn" : "Nhập lại mã khóa"
    }

    private func create(_ code: String) {
        guard let first else { self.first = code; self.error = nil; return }
        self.first = nil
        guard code == first else { self.error = "Mã khóa xác nhận không đúng"; return }
        guard let uid = engine.profile?.userId else { return }
        do {
            try engine.appLock.setCode(code, uid: uid)
            finish()
        } catch {
            self.error = "Không lưu được mã khóa. \(error.localizedDescription)"
        }
    }

    private func finish() {
        onDone()
        dismiss()
    }
}

/// Settings ▸ Quyền riêng tư ▸ "Khóa màn hình".
struct AppLockSettingsSection: View {
    @Environment(ZaloEngine.self) private var engine
    @State private var showsSheet = false
    @State private var result: String?

    var body: some View {
        let hasCode = engine.appLock.hasCode
        Section {
            LabeledContent {
                Button(hasCode ? "Xóa mã khóa" : "Tạo mã khóa") { showsSheet = true }
                    .disabled(engine.profile == nil)
            } label: {
                Text(hasCode ? "Đang bật" : "Đã tắt")
                Text("Khóa màn hình \(AppBrand.name) của bạn bằng ⌘ + L, khi bạn không sử dụng máy tính.")
            }
            if let result { Text(result).font(.caption).foregroundStyle(.secondary) }
        } header: {
            Text("Khóa màn hình \(AppBrand.name)")
        }
        .sheet(isPresented: $showsSheet) {
            AppLockSheet {
                result = engine.appLock.hasCode
                    ? "Đặt mã khóa thành công. Bạn có thể dùng phím tắt ⌘ + L để khóa \(AppBrand.name)."
                    : "Xóa mã khóa thành công"
            }
        }
    }
}
