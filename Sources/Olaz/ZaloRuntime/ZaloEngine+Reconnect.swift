import AppKit
import Network

/// TCP does not report a connection that died while the Mac slept or was offline, so the socket is replaced as soon as
/// the Mac wakes or the network returns (official `onUserActiveChanged` / `onNetworkChanged`). Any other silent death
/// is caught by the core's unanswered-ping check.
extension ZaloEngine {
    /// Call once, at app launch: the observers live as long as the app.
    func reconnectOnWakeAndNetworkReturn() {
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.reconnectWebSocket(reason: "wake") }
        }
        Task { [weak self] in
            var online = true
            for await path in NWPathMonitor() {
                let nowOnline = path.status == .satisfied
                if nowOnline, !online { self?.reconnectWebSocket(reason: "network back") }
                online = nowOnline
            }
        }
    }

    private func reconnectWebSocket(reason: String) {
        guard let core = coreLifecycle.core else { return }
        EngineLog.shared.write("ws: reconnect (\(reason))")
        core.wsReconnect()
    }
}
