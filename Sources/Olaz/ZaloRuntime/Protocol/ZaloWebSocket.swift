import Foundation
import OlazCore

struct ZaloWSQueueCursorSnapshot: Codable, Equatable, Sendable {
    var lastId: String
    var preIds: [String]
}

/// A plain chat-message envelope the Rust core already parsed (ADR-011): typed events, the contact uids the parse looked
/// names up for, and the core-side payload used to re-parse when Swift's names or uid differ (`WirePayload.resolve`).
struct ZaloWSTypedChat: @unchecked Sendable {
    let events: [ParsedWireEvent]
    let uids: [String]
    let payload: WirePayload
}

struct ZaloWSEvent: @unchecked Sendable {
    let cmd: UInt16
    let subCmd: UInt8
    let version: UInt8
    let payload: [String: Any]
    /// Set (and `payload` empty) when the Rust core delivered the envelope pre-parsed.
    var typed: ZaloWSTypedChat? = nil
    /// Set when a frame updated queue cursors, serialized on the WS stream after the frame itself.
    var cursorsChanged: [String: ZaloWSQueueCursorSnapshot]? = nil
}

/// Thread-safe cursor mirror + persistence observer shared by the actor and the Rust listener (which runs on a Rust pool thread).
final class RustWSCursorBox: @unchecked Sendable {
    private let lock = NSLock()
    private var cursors: [String: ZaloWSQueueCursorSnapshot] = [:]
    private var observer: (@Sendable ([String: ZaloWSQueueCursorSnapshot]) -> Void)?

    static func snapshots(_ entries: [CursorEntry]) -> [String: ZaloWSQueueCursorSnapshot] {
        var out: [String: ZaloWSQueueCursorSnapshot] = [:]
        for e in entries {
            let last = e.lastId.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !last.isEmpty, last != "0", last != "1" else { continue }
            out[e.queueKey] = ZaloWSQueueCursorSnapshot(lastId: last, preIds: e.preIds.filter { !$0.isEmpty })
        }
        return out
    }

    static func entries(_ snapshots: [String: ZaloWSQueueCursorSnapshot]) -> [CursorEntry] {
        snapshots.map { CursorEntry(queueKey: $0.key, lastId: $0.value.lastId, preIds: $0.value.preIds) }
    }

    func setObserver(_ o: (@Sendable ([String: ZaloWSQueueCursorSnapshot]) -> Void)?) {
        lock.lock(); observer = o; lock.unlock()
    }

    func seed(_ snaps: [String: ZaloWSQueueCursorSnapshot]) {
        lock.lock(); defer { lock.unlock() }
        for (k, v) in snaps {
            let last = v.lastId.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !last.isEmpty, last != "0", last != "1" else { continue }
            cursors[k] = ZaloWSQueueCursorSnapshot(lastId: last, preIds: v.preIds)
        }
    }

    func current() -> [String: ZaloWSQueueCursorSnapshot] {
        lock.lock(); defer { lock.unlock() }
        return cursors
    }

    func clear() {
        lock.lock(); cursors.removeAll(); lock.unlock()
    }

    /// Replaces the mirror with the core's latest snapshot, notifies any observer, and returns the snapshot if changed.
    @discardableResult
    func update(_ entries: [CursorEntry]) -> [String: ZaloWSQueueCursorSnapshot]? {
        let next = Self.snapshots(entries)
        lock.lock()
        let changed = next != cursors
        cursors = next
        let obs = observer
        lock.unlock()
        if changed {
            obs?(next)
            return next
        }
        return nil
    }
}

/// Bridges the Rust `zpw_ws` session into the `AsyncStream<ZaloWSEvent>` the engine consumes. Callbacks arrive on a Rust
/// blocking-pool thread: parse there, yield, return (the engine hops to the MainActor itself).
private final class RustWSListener: WsListener, @unchecked Sendable {
    let continuation: AsyncStream<ZaloWSEvent>.Continuation
    let cursors: RustWSCursorBox

    init(continuation: AsyncStream<ZaloWSEvent>.Continuation, cursors: RustWSCursorBox) {
        self.continuation = continuation
        self.cursors = cursors
    }

    func onEvent(event: WsEventRecord) {
        let payload = JSONLossless.parseObject(string: event.payloadJson) ?? [:]
        if event.cmd == ZaloWebSocket.cmdAuthen {
            // Shape only (ADR-008): the auth result code, never keys.
            let code = JSONLossless.int64(payload["error_code"]) ?? -1
            Task { @MainActor in EngineLog.shared.write("ws: rust auth event error_code=\(code)") }
        }
        continuation.yield(ZaloWSEvent(cmd: event.cmd, subCmd: event.subCmd, version: event.version, payload: payload))
    }

    func onWireEvents(cmd: UInt16, subCmd: UInt8, version: UInt8, events: [WireEvent], uids: [String], payload: WirePayload) {
        let parsed = ZaloWireParser.parsedEvents(from: events)
        continuation.yield(ZaloWSEvent(
            cmd: cmd, subCmd: subCmd, version: version, payload: [:],
            typed: ZaloWSTypedChat(events: parsed, uids: uids, payload: payload)))
    }

    func onCursorsChanged(cursors entries: [CursorEntry]) {
        if let updated = cursors.update(entries) {
            continuation.yield(ZaloWSEvent(cmd: 0, subCmd: 0, version: 0, payload: [:], cursorsChanged: updated))
        }
    }

    func onStopped() {
        Task { @MainActor in EngineLog.shared.write("ws: rust session stopped") }
        continuation.finish()
    }
}

actor ZaloWebSocket {
    static let cmdAuthen: UInt16 = 1

    private var continuation: AsyncStream<ZaloWSEvent>.Continuation?
    private var completedFileURLs: [String: String] = [:]

    /// Core-owned WebSocket pass-through (U2): when attached, `CoreEngine` owns the socket
    /// lifecycle and this actor forwards feature-domain sends, file-done waits, and cursor queries.
    private var coreEngine: CoreEngine?
    /// Standalone Rust path (ADR-011) kept for tests / probes that start `ZaloWebSocket` directly.
    private var rustSession: WsSession?
    private let rustCursors = RustWSCursorBox()

    init() {}

    func attachCore(_ core: CoreEngine) {
        coreEngine = core
    }

    func detachCore() {
        coreEngine = nil
    }

    static func cursorSnapshots(from entries: [CursorEntry]) -> [String: ZaloWSQueueCursorSnapshot] {
        RustWSCursorBox.snapshots(entries)
    }

    static func cursorEntries(from snapshots: [String: ZaloWSQueueCursorSnapshot]) -> [CursorEntry] {
        RustWSCursorBox.entries(snapshots)
    }

    func syncPersistedCursors(_ entries: [CursorEntry]) {
        rustCursors.update(entries)
    }

    var isAuthed: Bool {
        get async {
            if let core = coreEngine {
                return (try? await core.wsIsAuthed()) ?? false
            }
            guard let session = rustSession else { return false }
            return (try? await session.isAuthed()) ?? false
        }
    }

    func seedQueueCursors(_ snapshots: [String: ZaloWSQueueCursorSnapshot]) {
        rustCursors.seed(snapshots)
        let entries = RustWSCursorBox.entries(snapshots)
        if let core = coreEngine {
            Task { try? await core.wsSeedCursors(cursors: entries) }
            return
        }
        if let session = rustSession {
            Task { try? await session.seedCursors(cursors: entries) }
        }
    }

    func currentQueueCursors() -> [String: ZaloWSQueueCursorSnapshot] {
        rustCursors.current()
    }

    func start(endpoints: [String], zpwSek: String, myUid: String? = nil, selfConvId: String? = nil) -> AsyncStream<ZaloWSEvent> {
        stopSync(resetCursors: false)
        let (stream, continuation) = AsyncStream.makeStream(of: ZaloWSEvent.self)
        self.continuation = continuation

        let listener = RustWSListener(continuation: continuation, cursors: rustCursors)
        let config = WsConfigRecord(
            preferredLanguages: Locale.preferredLanguages,
            endpoints: endpoints.isEmpty ? ZaloDomains().ws : endpoints,
            zpwSek: zpwSek,
            seedCursors: RustWSCursorBox.entries(rustCursors.current()),
            eventCapacity: nil,
            myUid: myUid,
            selfConvId: selfConvId
        )
        do {
            rustSession = try wsStart(config: config, listener: listener)
            let count = config.endpoints.count
            Task { @MainActor in EngineLog.shared.write("ws: rust core started endpoints=\(count)") }
        } catch {
            Task { @MainActor in EngineLog.shared.write("ws: rust core start failed") }
            continuation.finish()
            self.continuation = nil
        }
        return stream
    }

    private func stopSync(resetCursors: Bool) {
        if let session = rustSession {
            rustSession = nil
            Task.detached { _ = try? await session.stop(resetCursors: resetCursors) }
        }
        completedFileURLs.removeAll()
        if resetCursors { rustCursors.clear() }
        continuation?.finish()
        continuation = nil
    }

    func stop(resetCursors: Bool = true) async {
        let session = rustSession
        rustSession = nil
        completedFileURLs.removeAll()
        if resetCursors { rustCursors.clear() }
        continuation?.finish()
        continuation = nil
        if let session {
            _ = try? await session.stop(resetCursors: resetCursors)
        }
    }

    func waitForFileDone(fileId: String, timeoutSeconds: Double = 12) async -> String? {
        guard !fileId.isEmpty else { return nil }
        if let existing = completedFileURLs[fileId], !existing.isEmpty {
            return existing
        }
        if let core = coreEngine {
            return (try? await core.wsWaitForFileDone(fileId: fileId, timeoutSecs: timeoutSeconds)) ?? nil
        }
        guard let session = rustSession else { return nil }
        return (try? await session.waitForFileDone(fileId: fileId, timeoutSecs: timeoutSeconds)) ?? nil
    }

    func recordFileDone(fileId: String, url: String) {
        guard !fileId.isEmpty, !url.isEmpty else { return }
        completedFileURLs[fileId] = url
        if completedFileURLs.count > 200 {
            completedFileURLs.removeValue(forKey: completedFileURLs.keys.first ?? fileId)
        }
        coreEngine?.wsRecordFileDone(fileId: fileId, url: url)
    }

    /// Sends a `requestAsyncV2`-compatible request frame (`{"data": ..., "reqId": "req_..."}`) and awaits its response.
    func sendRequestFrame(
        cmd: UInt16,
        subCmd: UInt8 = 0,
        version: UInt8 = 1,
        reqId explicitReqId: String? = nil,
        innerData: ZaloJSONBox,
        timeoutSeconds: Double = 10
    ) async -> ZaloJSONBox? {
        guard JSONSerialization.isValidJSONObject(innerData.dict),
              let inner = try? JSONSerialization.data(withJSONObject: innerData.dict),
              let innerText = String(data: inner, encoding: .utf8) else { return nil }
        let text: String?
        if let core = coreEngine {
            text = (try? await core.wsSendRequest(
                cmd: cmd, subCmd: subCmd, version: version, reqId: explicitReqId,
                innerDataJson: innerText, timeoutSecs: timeoutSeconds
            )) ?? nil
        } else if let session = rustSession {
            text = (try? await session.sendRequestWithTimeout(
                cmd: cmd, subCmd: subCmd, reqId: explicitReqId, innerDataJson: innerText, timeoutSecs: timeoutSeconds
            )) ?? nil
        } else {
            return nil
        }
        guard let text else { return nil }
        return ZaloJSONBox(JSONLossless.parseObject(string: text) ?? [:])
    }
}
