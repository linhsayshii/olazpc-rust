import Foundation
import OlazCore

/// "Gửi tin đồng thời" (official `BroadcastMsg`): one text to up to 10 friends, sent one after the other. The official
/// client limits it on the device (3 a day, 15 a week, 50 a month); the counters live in the account store, the rules
/// and texts in `olaz-core` (`broadcast`).
extension ZaloEngine {
    private static let broadcastQuotaKey = "broadcastQuota"

    /// Sends `text` to each friend in `ids`, in order. Returns the official refusal text, or nil once sending started;
    /// `opened` then gets the last recipient that is not a hidden chat (the official client opens it).
    func broadcast(_ text: String, to ids: [String], opened: @escaping @MainActor (String) -> Void) async -> String? {
        let now = Self.broadcastPeriod(Date())
        let quota = await loadBroadcastQuota()
        if let refusal = broadcastRefusal(quota: quota, day: now.day, week: now.week, month: now.month,
                                          recipients: UInt32(ids.count), text: text) {
            return refusal
        }
        await saveBroadcastQuota(broadcastRecorded(quota: quota, day: now.day, week: now.week, month: now.month))
        let delay = Duration.milliseconds(Int64(broadcastSendDelayMs()))
        // Like the official modal: it closes at once and the sends go on behind it.
        Task { @MainActor in
            var last: String?
            for id in ids where id != selfConversationId {
                _ = await sendText(text, to: id)
                if !conversationActions.isHidden(id) { last = id }
                try? await Task.sleep(for: delay)
            }
            if let last { opened(last) }
        }
        return nil
    }

    /// Calendar keys of `date` in the user's calendar: equal within the same day, week and month.
    nonisolated static func broadcastPeriod(_ date: Date, calendar: Calendar = .current) -> (day: Int64, week: Int64, month: Int64) {
        let c = calendar.dateComponents([.year, .month, .yearForWeekOfYear, .weekOfYear], from: date)
        let day = calendar.ordinality(of: .day, in: .era, for: date) ?? 0
        return (Int64(day), Int64((c.yearForWeekOfYear ?? 0) * 100 + (c.weekOfYear ?? 0)),
                Int64((c.year ?? 0) * 12 + (c.month ?? 0)))
    }

    private func loadBroadcastQuota() async -> BroadcastQuotaRecord {
        guard let raw = try? await sqliteStore?.getPreferenceString(key: Self.broadcastQuotaKey) else {
            return BroadcastQuotaRecord(day: 0, week: 0, month: 0, dayCount: 0, weekCount: 0, monthCount: 0)
        }
        let n = raw.split(separator: ",").compactMap { Int64($0) }
        guard n.count == 6 else {
            return BroadcastQuotaRecord(day: 0, week: 0, month: 0, dayCount: 0, weekCount: 0, monthCount: 0)
        }
        return BroadcastQuotaRecord(day: n[0], week: n[1], month: n[2], dayCount: n[3], weekCount: n[4], monthCount: n[5])
    }

    private func saveBroadcastQuota(_ q: BroadcastQuotaRecord) async {
        let raw = [q.day, q.week, q.month, q.dayCount, q.weekCount, q.monthCount].map(String.init).joined(separator: ",")
        try? await sqliteStore?.setPreferenceString(key: Self.broadcastQuotaKey, value: raw)
    }
}
