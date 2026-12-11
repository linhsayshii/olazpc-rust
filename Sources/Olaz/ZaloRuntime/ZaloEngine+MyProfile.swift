import Foundation
import OlazCore

/// My own profile, as the official "Cập nhật thông tin" modal edits it (name, gender, birthday, avatar) and "Mã QR của
/// tôi". Requests, checks and texts live in `olaz-api` / `olaz-core` (`features`); after a change the core refreshes my
/// account and this waits until `profile` shows it.
struct MyProfileForm: Equatable {
    var name: String
    /// 0 Nam, 1 Nữ.
    var gender: Int
    /// nil when the server has no birthday.
    var birthday: Date?

    /// `YYYY-MM-DD` on the Gregorian calendar, as the official form sends it.
    static func ymd(_ date: Date) -> String {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = .current
        let c = cal.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", c.year ?? 0, c.month ?? 0, c.day ?? 0)
    }

    static func date(ymd: String) -> Date? {
        let p = ymd.split(separator: "-").compactMap { Int($0) }
        guard p.count == 3 else { return nil }
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = .current
        return cal.date(from: DateComponents(year: p[0], month: p[1], day: p[2]))
    }
}

extension ZaloEngine {
    func loadMyProfileForm() async -> MyProfileForm? {
        guard let core = await ensureCoreEngine(), let d = try? await core.loadMyProfile() else { return nil }
        return MyProfileForm(name: d.name, gender: Int(d.gender), birthday: MyProfileForm.date(ymd: d.dob))
    }

    /// Sends the form; returns (ok, text to show).
    func updateMyProfile(_ form: MyProfileForm) async -> (ok: Bool, text: String) {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.updateMyProfile(name: form.name, gender: Int64(form.gender),
                                                        dob: form.birthday.map(MyProfileForm.ymd) ?? "")
        else { return (false, "Có lỗi xảy ra, vui lòng thử lại sau") }
        return await finishProfileChange(res)
    }

    /// Uploads a new avatar (the same square JPEG the group avatar picker makes).
    func uploadMyAvatar(_ image: GroupAvatarImage) async -> (ok: Bool, text: String) {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.uploadMyAvatar(jpeg: image.jpeg, side: UInt32(image.side))
        else { return (false, GroupAvatarImage.tooHeavyText) }
        return await finishProfileChange(res)
    }

    /// The QR image URL of my account, or the text to show.
    func myQRCode() async -> Result<URL, QRCodeError> {
        guard let uid = profile?.userId, !uid.isEmpty, let core = await ensureCoreEngine(),
              let res = try? await core.myQrCode(uid: uid) else { return .failure(QRCodeError(text: "Không lấy được mã QR")) }
        if let url = res.url.flatMap(URL.init(string:)) { return .success(url) }
        return .failure(QRCodeError(text: res.error ?? "Không lấy được mã QR"))
    }

    private func finishProfileChange(_ res: ProfileChangeRecord) async -> (ok: Bool, text: String) {
        if let log = res.log { EngineLog.shared.write(log) }
        if res.mirrorVersion > 0 { await waitForMirrorVersion(res.mirrorVersion) }
        return (res.ok, res.text)
    }
}

struct QRCodeError: Error, Equatable {
    let text: String
}
