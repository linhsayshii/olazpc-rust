import Foundation
import OlazCore

/// "Tin nhắn nhanh" (official `fetchQuickReplyList` / `createQuickReplyItem` …): a keyword typed after "/" inserts a saved
/// text. The requests and rules live in `olaz-api` / `olaz-core` (`features`, ADR-033); `engine.quickMessages` is a view
/// cache assigned only from their results.
struct QuickMessage: Identifiable, Equatable, Sendable {
    let id: String
    var keyword: String
    var text: String

    init(id: String, keyword: String, text: String) {
        self.id = id
        self.keyword = keyword
        self.text = text
    }

    init(record: QuickMessageRecord) {
        self.init(id: record.id, keyword: record.keyword, text: record.text)
    }

    var record: QuickMessageRecord { QuickMessageRecord(id: id, keyword: keyword, text: text) }

    /// Quick messages whose keyword starts with what follows "/" in the draft (the composer's suggestion filter).
    static func matches(_ draft: String, in all: [QuickMessage]) -> [QuickMessage] {
        guard draft.hasPrefix("/"), !draft.contains("\n") else { return [] }
        let needle = draft.dropFirst().lowercased()
        return all.filter { needle.isEmpty || $0.keyword.lowercased().hasPrefix(needle) }
    }
}

extension ZaloEngine {
    func loadQuickMessages() async {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.loadQuickMessages(current: quickMessages?.map(\.record)) else { return }
        if let log = res.log { EngineLog.shared.write(log) }
        quickMessages = res.items.map(QuickMessage.init(record:))
    }

    /// Creates (no `id`) or edits a quick message, then reads the list again.
    @discardableResult
    func saveQuickMessage(id: String?, keyword: String, text: String) async -> Bool {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.saveQuickMessage(
                current: quickMessages?.map(\.record), id: id, keyword: keyword, text: text) else { return false }
        if let log = res.log { EngineLog.shared.write(log) }
        quickMessages = res.items.map { $0.map(QuickMessage.init(record:)) }
        return res.ok
    }

    func deleteQuickMessage(_ id: String) async {
        guard let core = await ensureCoreEngine() else { return }
        do {
            let items = try await core.deleteQuickMessage(current: quickMessages?.map(\.record), id: id)
            quickMessages = items.map { $0.map(QuickMessage.init(record:)) }
        } catch {
            return
        }
    }
}
