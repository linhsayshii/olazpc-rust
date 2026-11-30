import Foundation

/// Whether a conversation's recent history can skip re-downloading (decided by `olaz-core`, U4; mirrored here).
///
/// The launch preload returns each active thread's newest message. If that message was already stored before the
/// preload ran, nothing newer arrived while Olaz was closed (the long-poll drain runs first and fills the queue in
/// order), so the recent-history fetch for that thread would only re-download rows we have. Edits, recalls and
/// reactions on older messages still arrive through the long-poll queue and the WebSocket. Once a day the bootstrap
/// ignores this and refreshes everything, in case one of those was missed.
enum HistoryFreshness: Equatable, Sendable {
    /// The server's newest message for the thread was already stored locally.
    case upToDate
    /// The server has a message the store did not have: fetch recent history to fill the gap.
    case stale
}

extension ZaloEngine {
    /// Preference key of the last daily full history refresh (the core reads and writes it; recorder seeds use it).
    static let fullHistoryRefreshKey = "historyFullRefreshAt"
}
