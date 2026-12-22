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

    /// Searches every conversation (official global search, "Tin nhắn"), newest first. Hidden chats are left out: they only
    /// show up by their PIN. nil when the search failed.
    func searchAllMessages(query: String, limit: Int) async -> GlobalMessageSearch? {
        guard let store = sqliteStore else { return nil }
        let excluded = conversationActions.hiddenIds
            .union(conversations.lazy.map(\.id).filter { self.conversationActions.isHidden($0) })
        guard let hits = try? await store.searchAllMessages(query: query, excluded: Array(excluded), limit: limit) else { return nil }
        let chats = Dictionary(conversations.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        return GlobalMessageSearch(query: query, hits: hits.map { hit in
            let message = ChatMessage(record: hit.message)
            let chat = chats[message.conversationId]
            return MessageSearchRowModel(
                message: message,
                conversationName: message.conversationId == selfConversationId ? "Cloud của tôi" : chat?.displayName ?? message.senderName,
                conversationAvatar: chat?.avatar,
                isGroup: chat?.isGroup ?? false,
                snippet: hit.snippet)
        }, hasMore: hits.count == limit)
    }

    /// Builds the index of `searchAllMessages` ahead of the first search, once the launch work is over.
    func prepareMessageSearch(in store: ZaloSQLiteStore) {
        Task.detached(priority: .utility) {
            try? await Task.sleep(for: .seconds(5))
            let start = ContinuousClock.now
            do {
                try await store.prepareMessageSearch()
                await EngineLog.shared.write("search index ready in \(ContinuousClock.now - start)")
            } catch {
                await EngineLog.shared.write("search index error: \(error.localizedDescription)")
            }
        }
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

/// The messages found in every conversation for one search text.
struct GlobalMessageSearch: Equatable {
    var query: String
    var hits: [MessageSearchRowModel]
    /// Older matches were left out.
    var hasMore: Bool
}

/// One found message, as its line in the conversation list shows it.
struct MessageSearchRowModel: Equatable {
    var message: ChatMessage
    var conversationName: String
    var conversationAvatar: URL?
    var isGroup: Bool
    /// The text around the match; empty when only the preview label can be shown.
    var snippet: [SearchSnippetPart]
}
