import Foundation
import OlazCore

/// "Báo xấu" (official `reportUser`): a person (type 2) or a group (type 14) with a reason. The request and its texts
/// live in `olaz-api` / `olaz-core` (`features`, ADR-033).
enum ReportReason: Int, CaseIterable, Identifiable, Sendable {
    case sensitive = 1, annoying = 2, fraud = 3, other = 0
    var id: Int { rawValue }
    var label: String {
        switch self {
        case .sensitive: "Nội dung nhạy cảm"
        case .annoying: "Làm phiền"
        case .fraud: "Lừa đảo"
        case .other: "Lý do khác"
        }
    }
}

extension ZaloEngine {
    @discardableResult
    func report(_ convId: String, reason: ReportReason, content: String) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.reportAbuse(convId: convId, reason: Int64(reason.rawValue), content: content) else {
            return false
        }
        if let text = res.text { CardActionCenter.shared.show(text, in: convId) }
        return res.ok
    }
}
