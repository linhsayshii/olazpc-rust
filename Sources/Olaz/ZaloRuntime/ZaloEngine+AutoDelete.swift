import Foundation

/// "Tin nhắn tự xóa": the per-conversation lifetime of new messages, and the removal of messages past theirs.
extension ZaloEngine {
    /// The conversation's lifetime for new messages (ms, 0 = off).
    func autoDeleteTTL(_ convId: String) -> Int64 {
        autoDelete?[convId] ?? 0
    }

    func loadAutoDelete() async {
        guard let core = coreLifecycle.core else { return }
        if let v = try? await core.loadAutoDelete() {
            await waitForMirrorVersion(v)
        }
    }

    /// "Cài đặt tin nhắn tự xóa": sets it on the server, then the official info line ("Bạn đã đặt thời gian tự xóa…").
    func setAutoDelete(_ convId: String, ttl: Int64) async {
        guard !convId.isEmpty, autoDeleteTTL(convId) != ttl else { return }
        guard let core = coreLifecycle.core else { return }
        if let v = try? await core.setAutoDelete(convId: convId, ttl: ttl, nowMs: nowMs()) {
            await waitForMirrorVersion(v)
        }
    }

    /// Removes the conversation's messages whose lifetime is over (memory and store); returns the next expiry, if any.
    @discardableResult
    func pruneExpiredMessages(in convId: String, now: Date? = nil) -> Date? {
        guard let list = messages[convId], list.contains(where: { $0.ttlMs > 0 }) else { return nil }
        let effectiveNowMs = now.map { Int64(($0.timeIntervalSince1970 * 1000).rounded()) } ?? nowMs()
        let effectiveNow = Date(timeIntervalSince1970: Double(effectiveNowMs) / 1000.0)
        guard let core = coreLifecycle.core else { return nil }
        let expired = list.filter { ($0.expiresAt ?? .distantFuture) <= effectiveNow }
        if !expired.isEmpty {
            let ids = Set(expired.map(\.id))
            isSuppressingDirectMessageSync = true
            messages[convId] = list.filter { !ids.contains($0.id) }
            isSuppressingDirectMessageSync = false
        }
        core.pruneExpiredMessages(convId: convId, nowMs: effectiveNowMs)
        return (messages[convId] ?? []).compactMap(\.expiresAt).min()
    }
}
