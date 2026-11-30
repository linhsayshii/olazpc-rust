import OlazCore
import Foundation

extension ZaloEngine {
    /// Returns `true` when `message` matches `query` case-insensitively across its text/caption/card content.
    nonisolated static func messageMatchesSearchQuery(_ message: ChatMessage, query: String) -> Bool {
        coreMessageMatchesSearchQuery(message: ChatMessageRecord(message: message), query: query)
    }

    /// Searches in-memory messages and SQLite history for `convId`, deduplicated by message/client ID and ordered newest-first.
    func searchMessages(in convId: String, query: String, limit: Int = 50) async -> [ChatMessage] {
        guard let core = coreLifecycle.core else { return [] }
        guard let res = try? await core.searchMessages(
            convId: convId,
            query: query,
            limit: Int64(limit)
        ) else {
            return []
        }
        await waitForMirrorVersion(res.settledVersion)
        return res.messages.map(ChatMessage.init(record:))
    }

    /// Ensures an older search match is loaded into `messages[convId]` so `MessageList` can scroll to it.
    @discardableResult
    func ensureMessageLoaded(_ message: ChatMessage, in convId: String) async -> Bool {
        guard let core = coreLifecycle.core else { return false }
        guard let res = try? await core.ensureMessageLoaded(
            convId: convId,
            message: ChatMessageRecord(message: message)
        ) else {
            return false
        }
        await waitForMirrorVersion(res.settledVersion)
        return res.loaded
    }

    /// The id of the message `message` quotes, loaded into memory so the list can scroll to it (nil when not found).
    /// Quotes carry the original's ids; quotes stored by older builds have none and match the newest earlier message
    /// with the same text (and sender, when it is "Bạn").
    func loadQuotedMessage(of message: ChatMessage, in convId: String) async -> String? {
        guard let core = coreLifecycle.core else { return nil }
        guard let res = try? await core.loadQuotedMessage(
            convId: convId,
            message: ChatMessageRecord(message: message)
        ) else {
            return nil
        }
        await waitForMirrorVersion(res.settledVersion)
        return res.messageId
    }
}
