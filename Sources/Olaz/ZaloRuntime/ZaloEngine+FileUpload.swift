import Foundation
import OlazCore
import os

/// ADR-035 D4: progress and cancel of file uploads, as the official file bubble (bar and
/// "{sent} / {total}" while uploading, an X that cancels, then "Đã hủy" and "Gửi lại").
/// The core owns the cancelled rows (`cancelledUploadIds`); Swift only holds the live fraction.
extension ZaloEngine {
    /// Cancels the upload of the sending file row `messageId` (its client id).
    func cancelFileUpload(messageId: String) {
        if mediaHostIO.cancelUpload(clientId: messageId) {
            EngineLog.shared.write("upload: cancel requested")
        }
    }

    /// "Gửi lại" on a cancelled file row: the core drops the row and sends the file again.
    func resendCancelledUpload(conversationId: String, messageId: String) async {
        guard let core = await ensureCoreEngine() else { return }
        _ = await core.resendCancelledUploadCore(convId: conversationId, cliId: messageId, nowMs: nowMs())
    }

    /// Official `generateSizeProgress` (@20694574): units by 1024 on the total, total rounded up to
    /// 2 decimals, sent with 2 decimals; e.g. "12.34 / 290 MB".
    nonisolated static func uploadProgressText(sent: Int64, total: Int64) -> String {
        let units = ["B", "KB", "MB", "GB"]
        var t = Double(max(total, 0))
        var e = Double(max(sent, 0))
        var i = 0
        while t > 1024 {
            t /= 1024
            e /= 1024
            i += 1
        }
        t = (t * 100).rounded(.up) / 100
        let unit = i < units.count ? units[i] : ""
        let sentText = String(format: "%.2f", e >= t ? t : e)
        return "\(sentText) / \(jsNumber(t)) \(unit)"
    }

    /// JavaScript `Number#toString` for a value with at most 2 decimals ("290", "289.5").
    nonisolated private static func jsNumber(_ v: Double) -> String {
        var text = String(format: "%.2f", v)
        while text.contains("."), text.hasSuffix("0") { text.removeLast() }
        if text.hasSuffix(".") { text.removeLast() }
        return text
    }
}

/// Receives upload progress from Rust (`MediaProgress`) and publishes it on the MainActor,
/// at most once per whole percent.
final class UploadProgressReporter: MediaProgress, @unchecked Sendable {
    private weak var engine: ZaloEngine?
    private let clientId: String
    private let lastPercent = OSAllocatedUnfairLock<Int>(initialState: -1)

    init(engine: ZaloEngine, clientId: String) {
        self.engine = engine
        self.clientId = clientId
    }

    func onProgress(fraction: Double) {
        let percent = Int((min(max(fraction, 0), 1) * 100).rounded(.down))
        let changed = lastPercent.withLock { last -> Bool in
            guard percent != last else { return false }
            last = percent
            return true
        }
        guard changed else { return }
        let clientId = clientId
        Task { @MainActor [weak engine] in
            engine?.fileUploadProgress[clientId] = Double(percent) / 100
        }
    }
}
