import SwiftUI

/// "Cập nhật thông tin" (official `UPDATE_PROFILE` modal): avatar, display name, gender and birthday. The avatar is
/// uploaded as soon as it is picked, like the official camera badge; the other fields go with "Cập nhật".
struct MyProfileEditSheet: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var form: MyProfileForm?
    @State private var original: MyProfileForm?
    @State private var loadFailed = false
    @State private var busy = false
    @State private var message: (ok: Bool, text: String)?
    @State private var pickingAvatar = false

    var body: some View {
        VStack(spacing: 0) {
            Text("Cập nhật thông tin").font(.headline).padding(.vertical, 12)
            Divider()
            if let binding = Binding($form) {
                Form {
                    Section {
                        HStack {
                            Spacer()
                            Button { pickingAvatar = true } label: {
                                RemoteAvatar(url: engine.profile?.avatar, name: binding.wrappedValue.name, size: 80)
                                    .overlay(alignment: .bottomTrailing) {
                                        Image(systemName: "camera.circle.fill").font(.title2)
                                            .symbolRenderingMode(.multicolor)
                                    }
                            }
                            .buttonStyle(.plain)
                            .help("Cập nhật ảnh đại diện")
                            .disabled(busy)
                            Spacer()
                        }
                    }
                    Section {
                        TextField("Tên hiển thị", text: binding.name)
                    }
                    Section("Thông tin cá nhân") {
                        Picker("Giới tính", selection: binding.gender) {
                            Text("Nam").tag(0)
                            Text("Nữ").tag(1)
                        }
                        .pickerStyle(.radioGroup)
                        .horizontalRadioGroupLayout()
                        DatePicker("Ngày sinh",
                                   selection: Binding(get: { binding.wrappedValue.birthday ?? Self.defaultBirthday },
                                                      set: { binding.wrappedValue.birthday = $0 }),
                                   in: Self.earliest...Date.now, displayedComponents: .date)
                    }
                    if let message {
                        Text(message.text).foregroundStyle(message.ok ? Color.secondary : Color.red)
                    }
                }
                .formStyle(.grouped)
            } else if loadFailed {
                Text("Có lỗi xảy ra, vui lòng thử lại sau").foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            Divider()
            HStack {
                Spacer()
                Button("Hủy") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Cập nhật") { submit() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(busy || form == nil || form == original)
            }
            .padding(12)
        }
        .frame(width: 420, height: 520)
        .task {
            // No form without the real values: "Cập nhật" sends them all, so made-up ones would replace the gender and birthday.
            form = await engine.loadMyProfileForm()
            original = form
            loadFailed = form == nil
        }
        .fileImporter(isPresented: $pickingAvatar, allowedContentTypes: [.image]) { result in
            if case .success(let url) = result { uploadAvatar(url) }
        }
    }

    private static let earliest = MyProfileForm.date(ymd: "1900-01-01") ?? .distantPast
    private static let defaultBirthday = MyProfileForm.date(ymd: "2000-01-01") ?? .now

    private func submit() {
        guard let form else { return }
        busy = true
        Task {
            let res = await engine.updateMyProfile(form)
            busy = false
            if res.ok { dismiss() } else { message = res }
        }
    }

    private func uploadAvatar(_ url: URL) {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        switch GroupAvatarImage.make(from: url) {
        case .failure(let error): message = (false, error.text)
        case .success(let image):
            busy = true
            Task {
                message = await engine.uploadMyAvatar(image)
                busy = false
            }
        }
    }
}

/// "Mã QR của tôi": the account's QR image from `getQRProfileUser`, which others scan to add me.
struct MyQRCodeSheet: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var result: Result<URL, QRCodeError>?

    var body: some View {
        VStack(spacing: 14) {
            Text("Mã QR của tôi").font(.headline)
            if let profile = engine.profile {
                HStack(spacing: 10) {
                    RemoteAvatar(url: profile.avatar, name: profile.displayName, size: 36)
                    Text(profile.displayName).font(.system(size: 15, weight: .semibold))
                }
            }
            Group {
                switch result {
                case .success(let url)?:
                    RemoteImage(url: url, contentMode: .fit, maxPixelSize: 600) { ProgressView() }
                case .failure(let error)?:
                    Text(error.text).foregroundStyle(.secondary)
                case nil:
                    ProgressView()
                }
            }
            .frame(width: 260, height: 260)
            Button("Đóng") { dismiss() }.keyboardShortcut(.cancelAction)
        }
        .padding(20)
        .task { result = await engine.myQRCode() }
    }
}
