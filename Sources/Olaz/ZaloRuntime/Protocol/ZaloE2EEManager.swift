import Foundation
import OlazCore
import os

/// Native Zalo PC Signal E2EE coordinator (`deviceId = 2`).
///
/// Signal runs in Rust (`olaz-signal` / `CoreSignal`, ADR-015 and ADR-034; the JavaScriptCore
/// runtime is gone). Identity/prekeys/sessions persist in `ZaloSQLiteStore` (`zaloE2EEPCStoreV1`,
/// still the JS-format JSON, so stores written by older builds load unchanged),
/// syncs the PC prekey bundle via WebSocket (`cmd 564` / `cmd 540` with `delSS: 0`),
/// answers `INIT_SESSION` (`543`), `SESSION_OFFLINE` (`516`), and `REQUEST_PREKEYS` (`549`),
/// and decrypts incoming 1-1 E2EE wire messages (text, stickers, photos, files, voice, video, quotes).
actor ZaloE2EEManager {
    static let storePrefKey = "zaloE2EEPCStoreV1"
    static let e2eeThreadsPrefKey = "e2eeThreadsV1"

    static let cmdSessionOffline: UInt16 = 516
    static let cmdPushMissE2EE: UInt16 = 535
    static let cmdSubmitBundle: UInt16 = 540
    static let cmdGetBundle: UInt16 = 541
    static let cmdSubmitPreKeys: UInt16 = 542
    static let cmdInitSession: UInt16 = 543
    static let cmdAckInitSession: UInt16 = 544
    static let cmdDoneProcessSession: UInt16 = 545
    static let cmdRequestPreKeys: UInt16 = 549
    static let cmdReceiveOneOne: UInt16 = 551
    static let cmdReceiveGroup: UInt16 = 552
    static let cmdDeliverSeenOneOne: UInt16 = 553
    static let cmdDeleteQueueAckOneOne: UInt16 = 557
    static let cmdGetListUserE2EE: UInt16 = 563
    static let cmdGetKeyId: UInt16 = 564

    /// The Signal store for `loadedUid` (ADR-015).
    private var rust: CoreSignal?
    /// The saved store could not be read or loaded this launch: E2EE stays off (fail closed, ADR-034)
    /// until `reset()`; the saved JSON is never overwritten and no new identity is made.
    private var initFailed = false
    /// The store load in progress; concurrent `prepare` calls wait for it instead of loading again.
    private var initInFlight: Task<Void, Never>?
    /// Bumped by `reset()` so a load that finishes after logout is dropped.
    private var resetEpoch = 0
    private let logSink: @Sendable (String) -> Void
    private struct ThreadCache: Sendable {
        var loadedUid: String = ""
        var e2eeThreads: Set<String> = []
    }
    private let threadCache = OSAllocatedUnfairLock(initialState: ThreadCache())
    private var loadedUid: String = "" {
        didSet {
            let uid = loadedUid
            threadCache.withLock { $0.loadedUid = uid }
        }
    }
    private var registrationId: Int = 0
    private var bundlePayload: [String: Any] = [:]
    private var didCheckServerBundleForSession = false
    private var storeDirty = false
    private var e2eeThreads: Set<String> = [] {
        didSet {
            let threads = e2eeThreads
            threadCache.withLock { $0.e2eeThreads = threads }
        }
    }
    private var peerDeviceMeta: [String: [(deviceId: Int, sessionKey: Int64)]] = [:]
    private var fetchedBundlePeers: Set<String> = []
    /// `cliMsgId.deviceId` already resent after a failed delivery report (official `MAX_RETRY_COUNT` is 1).
    private var resentDeliveries: Set<String> = []
    private var didLoadThreadsFromStore = false
    /// Global id -> uid (`/api/gid/decrypt`), for the owner of an E2EE quote.
    /// `(globalId, candidate uids)` -> (uid, how it was found).
    typealias GlobalIdResolver = @Sendable (String, [String]) async -> (uid: String, via: String)?
    private var globalIdResolver: GlobalIdResolver?

    func setGlobalIdResolver(_ resolver: @escaping GlobalIdResolver) {
        globalIdResolver = resolver
    }

    /// `logSink == nil` writes to the engine log. `mode` is ignored (transitional, see `E2EERustMode`).
    init(mode: E2EERustMode? = nil, logSink: (@Sendable (String) -> Void)? = nil) {
        self.logSink = logSink ?? { line in Task { @MainActor in EngineLog.shared.write(line) } }
    }

    var debugHasRustStore: Bool { rust != nil }

    func reset() async {
        resetEpoch += 1
        initInFlight = nil
        rust = nil
        initFailed = false
        loadedUid = ""
        registrationId = 0
        bundlePayload = [:]
        didCheckServerBundleForSession = false
        storeDirty = false
        e2eeThreads.removeAll()
        peerDeviceMeta.removeAll()
        fetchedBundlePeers.removeAll()
        didLoadThreadsFromStore = false
        resentDeliveries.removeAll()
    }

    func markDisconnected() {
        didCheckServerBundleForSession = false
        fetchedBundlePeers.removeAll()
    }

    func localRegistrationId() -> Int {
        registrationId
    }

    /// The cmd 540 `SUBMIT_BUNDLE` inner data for the loaded identity; empty before the store loads.
    func submitBundleInnerData() -> ZaloJSONBox {
        ZaloJSONBox(bundlePayload.isEmpty ? [:] : Self.buildSubmitBundleInnerData(bundlePayload: bundlePayload))
    }

    // MARK: - Wire Inner-Data Builders (for `ZaloWebSocket.sendRequestFrame`)

    static func buildGetKeyIdInnerData() -> [String: Any] {
        ["platformType": 2]
    }

    static func buildSubmitBundleInnerData(bundlePayload: [String: Any]) -> [String: Any] {
        bundlePayload
    }

    static func buildSubmitPreKeysInnerData(registrationId: Int, opKeys: [[String: Any]]) -> [String: Any] {
        [
            "deviceId": 2,
            "id": registrationId,
            "opKeys": opKeys,
        ]
    }

    /// Official `ACK_TYPE`.
    static let ackTypeFailed = 0
    static let ackTypeSuccess = 1

    /// Official `sendAckSession`: on success the entry carries `data`, the encrypted `{"subDevice":[...]}` the initiator
    /// decrypts to finish the session (until then it keeps sending PreKey messages); on failure `iid`, our registration id.
    static func buildAckInitSessionInnerData(uidTo: String, deviceId: Int, ts: Int64, cipher: String?, registrationId: Int) -> [String: Any] {
        var entry: [String: Any] = ["deviceId": deviceId, "ts": ts]
        if let cipher { entry["data"] = cipher } else { entry["iid"] = registrationId }
        return [
            "type": cipher == nil ? ackTypeFailed : ackTypeSuccess,
            "uidTo": uidTo,
            "data": [entry],
        ]
    }

    static func buildDoneProcessSessionInnerData(info: [[String: Any]]) -> [String: Any] {
        [
            "queueName": "",
            "info": info,
        ]
    }

    // MARK: - Delivery Reports (official `handleAckMessage` / `resendService.processAck`)

    /// A recipient device reports each E2EE message it got: `err` 0 when it decrypted, negative when it could not
    /// (`errC` says why, e.g. -5 changed device, -7 bad MAC). Failed reports are acked with 557 so the server drops them.
    static func deliverReports(_ payload: [String: Any]) -> [[String: Any]] {
        let data = payload["data"] as? [String: Any] ?? payload
        return data["delivereds"] as? [[String: Any]] ?? []
    }

    /// Shape only: device, error codes and retry count, never ids or uids.
    static func deliverReportSummary(_ entry: [String: Any]) -> String {
        func num(_ key: String) -> String { JSONLossless.int64(entry[key]).map(String.init) ?? "-" }
        return "dev=\(num("deviceId")) err=\(num("err")) errC=\(num("errC")) retry=\(num("retry")) fromDI=\(num("fromDI"))"
    }

    struct ResendRequest: Equatable, Sendable {
        var peerUid: String
        var deviceId: Int
        var cliMsgId: String
        var msgId: String
    }

    /// Official `processRequestResend` gates: a failed decrypt (-1), duplicate (-4) or over-2000-keys (-6) report about a
    /// message this device (2) sent, not resent yet (`retry` 0).
    static func resendRequest(from entry: [String: Any]) -> ResendRequest? {
        let err = JSONLossless.int64(entry["err"]) ?? 0
        guard [-1, -4, -6].contains(err), (JSONLossless.int64(entry["retry"]) ?? 0) == 0 else { return nil }
        if let from = JSONLossless.int64(entry["fromDI"]), from != Int64(localDeviceId) { return nil }
        let delivered = (entry["deliveredUids"] as? [Any])?.first.map { JSONLossless.string($0) } ?? ""
        let peer = ZaloWireParser.stripUserPrefix(delivered.isEmpty ? JSONLossless.string(entry["threadId"]) : delivered)
        let cli = JSONLossless.string(entry["cliMsgId"])
        guard let dev = JSONLossless.int64(entry["deviceId"]), !peer.isEmpty, !cli.isEmpty else { return nil }
        return ResendRequest(peerUid: peer, deviceId: Int(dev), cliMsgId: cli, msgId: JSONLossless.string(entry["msgId"]))
    }

    /// Logs and acks the reports; returns the messages to send again (each message and device once per launch).
    @discardableResult
    func handleDeliverReports(cmd: UInt16, payload: ZaloJSONBox, webSocket: ZaloWebSocket) async -> [ResendRequest] {
        let reports = Self.deliverReports(payload.dict)
        guard !reports.isEmpty else {
            logSink("e2ee deliver: cmd=\(cmd) reports=0 keys=\(payload.dict.keys.sorted().joined(separator: ","))")
            return []
        }
        let failed = reports.filter { (JSONLossless.int64($0["err"]) ?? 0) != 0 }
        let keys = Set(reports.flatMap(\.keys)).sorted().joined(separator: ",")
        logSink("e2ee deliver: cmd=\(cmd) reports=\(reports.count) failed=\(failed.count) keys=\(keys) [\(reports.prefix(8).map(Self.deliverReportSummary).joined(separator: "; "))]")
        guard cmd == Self.cmdDeliverSeenOneOne, !failed.isEmpty else { return [] }
        for start in stride(from: 0, to: failed.count, by: 50) {
            let chunk = Array(failed[start..<min(start + 50, failed.count)])
            let resp = await webSocket.sendRequestFrame(
                cmd: Self.cmdDeleteQueueAckOneOne,
                subCmd: 0,
                version: 1,
                innerData: ZaloJSONBox(["delivereds": chunk]),
                timeoutSeconds: 6
            )
            logSink("e2ee deliver: ack 557 count=\(chunk.count) error_code=\(resp.flatMap { JSONLossless.int64($0.dict["error_code"]) }.map(String.init) ?? "-")")
        }
        var requests: [ResendRequest] = []
        for entry in failed {
            guard let req = Self.resendRequest(from: entry) else { continue }
            let key = "\(req.cliMsgId).\(req.peerUid).\(req.deviceId)"
            guard !resentDeliveries.contains(key) else { continue }
            resentDeliveries.insert(key)
            requests.append(req)
        }
        return requests
    }

    /// INIT_SESSION (543) entry, official `initSessionWith`: the PreKey message carrying `{"subDevice":[...]}`.
    static func buildInitSessionInnerData(uidTo: String, deviceId: Int, cipher: String) -> [String: Any] {
        ["type": 1, "uidTo": uidTo, "data": [["deviceId": deviceId, "data": cipher]]]
    }

    /// Official `checkSessionReinit` -> `initSessionWith(uid, [device], {isReinit})`: a fresh session from the device's
    /// current bundle, announced with INIT_SESSION so the device replaces the one it could not decrypt with.
    func reinitSession(peerUid: String, deviceId: Int, myUid: String, webSocket: ZaloWebSocket, store: ZaloSQLiteStore?) async -> Bool {
        let cleanPeer = ZaloWireParser.stripUserPrefix(peerUid)
        let cleanMe = ZaloWireParser.stripUserPrefix(myUid)
        await prepare(uid: cleanMe, store: store)
        guard rust != nil, registrationId > 0, !cleanPeer.isEmpty, await webSocket.isAuthed else { return false }
        let resp = await webSocket.sendRequestFrame(
            cmd: Self.cmdGetBundle, subCmd: 0, version: 1,
            innerData: ZaloJSONBox(Self.buildGetBundleInnerData(peerUid: cleanPeer, myUid: nil, isReInit: 1)),
            timeoutSeconds: 8
        )
        let entries = resp.map { Self.parseGetBundleResponse($0.dict) } ?? []
        guard let bundle = entries.first(where: { $0.uid == cleanPeer })?.devices
            .first(where: { Int(JSONLossless.int64($0["deviceId"]) ?? -1) == deviceId }) else {
            logSink("e2ee resend: reinit dev=\(deviceId) no bundle")
            return false
        }
        guard await processPreKeyBundle(myUid: cleanMe, remoteUid: cleanPeer, deviceId: deviceId, bundle: bundle) else {
            logSink("e2ee resend: reinit dev=\(deviceId) bundle failed")
            return false
        }
        storeDirty = true
        let subDevices = Set(await listSessions(remoteUid: cleanMe).map(\.deviceId).filter { $0 != Self.localDeviceId }).sorted()
        let body = "{\"subDevice\":[\(subDevices.map(String.init).joined(separator: ","))]}"
        guard let cipher = await encryptOne(remoteUid: cleanPeer, device: deviceId, text: body) else {
            await persistStoreIfNeeded(store: store)
            return false
        }
        await persistStoreIfNeeded(store: store)
        let ack = await webSocket.sendRequestFrame(
            cmd: Self.cmdInitSession, subCmd: 0, version: 1,
            innerData: ZaloJSONBox(Self.buildInitSessionInnerData(uidTo: cleanPeer, deviceId: deviceId, cipher: cipher)),
            timeoutSeconds: 8
        )
        let code = ack.flatMap { JSONLossless.int64($0.dict["error_code"]) }
        logSink("e2ee resend: reinit dev=\(deviceId) cipher=\(Self.cipherType(cipher)) init error_code=\(code.map(String.init) ?? "-")")
        return code == 0
    }

    static func buildGetListUserE2EEInnerData(reqIid: Int = 1) -> [String: Any] {
        ["reqIid": reqIid]
    }

    static func buildGetBundleInnerData(
        peerUid: String,
        myUid: String?,
        isReInit: Int = 0,
        msgInfoNoti: Int = 0,
        isAutoUpgrade: Int = 0
    ) -> [String: Any] {
        let cleanPeer = ZaloWireParser.stripUserPrefix(peerUid)
        let cleanMe = myUid.map(ZaloWireParser.stripUserPrefix) ?? ""
        var uids: [[String: Any]] = [["uid": cleanPeer, "deviceId": -1]]
        if !cleanMe.isEmpty && cleanMe != cleanPeer {
            uids.append(["uid": cleanMe, "deviceId": -1])
        }
        return [
            "uids": uids,
            "isReInit": isReInit,
            "msgInfoNoti": msgInfoNoti,
            "isAutoUpgrade": isAutoUpgrade,
        ]
    }

    static func parseE2EEPeerListResponse(
        _ dict: [String: Any],
        myUid: String = ""
    ) -> (threads: Set<String>, devices: [String: [(deviceId: Int, sessionKey: Int64)]], nextReqIid: Int?) {
        let cleanMe = ZaloWireParser.stripUserPrefix(myUid)
        let d1 = dict["data"] as? [String: Any]
        let d2 = d1?["data"] as? [String: Any] ?? d1 ?? dict
        let rawThreads = d2["threads"] ?? d1?["threads"] ?? dict["threads"]

        var parsedThreads = Set<String>()
        var parsedDevices: [String: [(deviceId: Int, sessionKey: Int64)]] = [:]

        if let arr = rawThreads as? [[String: Any]] {
            for row in arr {
                let rawUid = JSONLossless.string(row["uid"] ?? row["userId"] ?? row["id"])
                let uid = ZaloWireParser.stripUserPrefix(rawUid)
                guard !uid.isEmpty, uid != "0", uid != cleanMe, !ZaloWireParser.isGroupId(uid) else { continue }
                parsedThreads.insert(uid)
                if let devs = row["devices"] as? [[String: Any]] {
                    var devList: [(deviceId: Int, sessionKey: Int64)] = []
                    for d in devs {
                        let di = Int(JSONLossless.int64(d["di"] ?? d["deviceId"]) ?? -1)
                        guard di >= 0 else { continue }
                        let iid = JSONLossless.int64(d["iid"] ?? d["sessionKey"] ?? d["keyId"]) ?? 0
                        if let existingIdx = devList.firstIndex(where: { $0.deviceId == di }) {
                            devList[existingIdx] = (deviceId: di, sessionKey: iid)
                        } else {
                            devList.append((deviceId: di, sessionKey: iid))
                        }
                    }
                    if !devList.isEmpty {
                        parsedDevices[uid] = devList
                    }
                }
            }
        } else if let strArr = rawThreads as? [String] {
            for rawUid in strArr {
                let uid = ZaloWireParser.stripUserPrefix(rawUid)
                guard !uid.isEmpty, uid != "0", uid != cleanMe, !ZaloWireParser.isGroupId(uid) else { continue }
                parsedThreads.insert(uid)
            }
        }

        let hasMore = (JSONLossless.int64(d2["hasMore"] ?? d2["more"]) == 1) || (d2["hasMore"] as? Bool == true)
        let nextCursor = hasMore
            ? JSONLossless.int64(d2["nextReqIid"] ?? d2["reqIid"] ?? d2["lastIid"]).map(Int.init)
            : nil
        return (parsedThreads, parsedDevices, nextCursor)
    }

    static func parseGetBundleResponse(_ dict: [String: Any]) -> [(uid: String, devices: [[String: Any]])] {
        let d1 = dict["data"] as? [String: Any]
        let d2 = d1?["data"] as? [String: Any] ?? d1 ?? dict
        guard let keysArr = (d2["keys"] as? [[String: Any]])
            ?? (d1?["keys"] as? [[String: Any]])
            ?? (dict["keys"] as? [[String: Any]]) else {
            return []
        }
        var out: [(uid: String, devices: [[String: Any]])] = []
        for entry in keysArr {
            let uid = ZaloWireParser.stripUserPrefix(JSONLossless.string(entry["uid"] ?? entry["userId"]))
            guard !uid.isEmpty else { continue }
            let devices: [[String: Any]]
            if let devKeys = entry["keys"] as? [[String: Any]] {
                devices = devKeys
            } else if entry["preKey"] != nil {
                devices = [entry]
            } else {
                devices = []
            }
            out.append((uid: uid, devices: devices))
        }
        return out
    }

    func hasLoadedPersistedThreads() -> Bool {
        didLoadThreadsFromStore
    }

    func loadPersistedThreads(store: ZaloSQLiteStore?) async {
        guard !didLoadThreadsFromStore, let store else { return }
        if let saved = try? await store.getPreferenceStrings(key: Self.e2eeThreadsPrefKey) {
            for raw in saved {
                let clean = ZaloWireParser.stripUserPrefix(raw)
                if !clean.isEmpty, clean != "0", !ZaloWireParser.isGroupId(clean), clean != loadedUid {
                    e2eeThreads.insert(clean)
                }
            }
            didLoadThreadsFromStore = true
        }
    }

    func prepare(uid: String, store: ZaloSQLiteStore?) async {
        guard !uid.isEmpty, !Task.isCancelled else { return }
        await loadPersistedThreads(store: store)
        guard !Task.isCancelled else { return }
        if loadedUid == uid, registrationId > 0, rust != nil { return }
        // No account store yet: wait for it instead of making an identity that would never be saved.
        guard !initFailed, let store else { return }
        // Callers race here (an envelope and a send at launch): one load, the rest wait for it, so
        // the identity in memory is the one saved.
        if let pending = initInFlight {
            await pending.value
            return
        }
        let epoch = resetEpoch
        let task = Task { await self.loadStore(uid: uid, store: store, epoch: epoch) }
        initInFlight = task
        await task.value
        if resetEpoch == epoch { initInFlight = nil }
    }

    private func loadStore(uid: String, store: ZaloSQLiteStore, epoch: Int) async {
        let saved: String
        do {
            saved = try await store.getPreferenceString(key: Self.storePrefKey) ?? ""
        } catch {
            if resetEpoch == epoch { failInit(kind: "store_read") }
            return
        }
        do {
            // `""` generates a new identity (first E2EE use on this account); anything else must load.
            let sig = try await signalInitOrRestore(savedJson: saved)
            let exported = try await sig.exportStoreJson()
            let bundleJSON = try await sig.bundlePayloadJson()
            // Logged out (or switched account) meanwhile: drop it, nothing is written.
            guard resetEpoch == epoch else { return }
            rust = sig
            loadedUid = uid
            e2eeThreads.remove(uid)
            registrationId = Int(sig.registrationId())
            if let data = bundleJSON.data(using: .utf8),
               let dict = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
                bundlePayload = dict
            }
            if !exported.isEmpty {
                try? await store.setPreferenceString(key: Self.storePrefKey, value: exported)
            }
            logSink("e2ee: rust authoritative restored=\(sig.restored())")
        } catch {
            if resetEpoch == epoch { failInit(kind: Self.errorKind(error)) }
        }
    }

    /// Fail closed: no store, no new identity, the saved JSON untouched. Incoming E2EE messages show
    /// the encrypted placeholder and E2EE sends fail like any other missing-session failure.
    private func failInit(kind: String) {
        initFailed = true
        logSink("e2ee: rust init failed kind=\(kind), E2EE off for this launch")
    }

    /// Short, value-free class of a Rust failure: the `CoreError` case name.
    static func errorKind(_ error: Error) -> String {
        guard let core = error as? CoreError else { return "other" }
        switch core {
        case .Parse: return "parse"
        case .Crypto(let message): return "crypto_\(message)"
        case .Internal: return "internal"
        default: return "other"
        }
    }

    /// `prekey` / `whisper` from the first framing byte of the base64 cipher (3 = PreKeyWhisperMessage).
    static func cipherType(_ cipherB64: String) -> String {
        guard cipherB64.count >= 4,
              let head = Data(base64Encoded: String(cipherB64.prefix(4))), let first = head.first else {
            return "unknown"
        }
        return first == 3 ? "prekey" : "whisper"
    }

    private func exportStoreJSON() async -> String? {
        try? await rust?.exportStoreJson()
    }

    private func persistStoreIfNeeded(store: ZaloSQLiteStore?) async {
        guard storeDirty, !loadedUid.isEmpty, rust != nil, let store else { return }
        storeDirty = false
        if let json = await exportStoreJSON(), !json.isEmpty {
            try? await store.setPreferenceString(key: Self.storePrefKey, value: json)
        }
    }

    nonisolated func e2eeThreadIdsSync() -> [String] {
        threadCache.withLock { cache in
            cache.e2eeThreads.filter { $0 != cache.loadedUid }
        }
    }

    nonisolated func isE2EEConversationSync(_ convId: String) -> Bool {
        let clean = ZaloWireParser.stripUserPrefix(convId)
        guard !clean.isEmpty, !ZaloWireParser.isGroupId(clean) else { return false }
        return threadCache.withLock { cache in
            clean != cache.loadedUid && cache.e2eeThreads.contains(clean)
        }
    }

    func isE2EEConversation(_ convId: String) -> Bool {
        let clean = ZaloWireParser.stripUserPrefix(convId)
        guard !clean.isEmpty, !ZaloWireParser.isGroupId(clean), clean != loadedUid else { return false }
        return e2eeThreads.contains(clean)
    }

    func markE2EEConversation(_ convId: String, enabled: Bool, store: ZaloSQLiteStore?) async {
        let clean = ZaloWireParser.stripUserPrefix(convId)
        guard !clean.isEmpty, !ZaloWireParser.isGroupId(clean), clean != "0", clean != loadedUid else { return }
        let changed: Bool
        if enabled {
            changed = e2eeThreads.insert(clean).inserted
        } else {
            changed = (e2eeThreads.remove(clean) != nil)
        }
        if changed, let store {
            try? await store.setPreferenceStrings(key: Self.e2eeThreadsPrefKey, value: Array(e2eeThreads).sorted())
        }
    }

    func fetchE2EEPeerList(webSocket: ZaloWebSocket, store: ZaloSQLiteStore?, myUid: String? = nil) async {
        guard await webSocket.isAuthed else { return }
        let effectiveUid = myUid.map(ZaloWireParser.stripUserPrefix) ?? loadedUid
        await loadPersistedThreads(store: store)

        var reqIid = 1
        var addedThreads = 0
        for _ in 0..<20 {
            guard let resp = await webSocket.sendRequestFrame(
                cmd: Self.cmdGetListUserE2EE,
                subCmd: 0,
                version: 1,
                innerData: ZaloJSONBox(Self.buildGetListUserE2EEInnerData(reqIid: reqIid)),
                timeoutSeconds: 8
            ) else {
                break
            }
            let d1 = resp.dict["data"] as? [String: Any]
            let d2 = d1?["data"] as? [String: Any] ?? d1
            if let errCode = JSONLossless.int64(d2?["err"] ?? d1?["error_code"] ?? resp.dict["error_code"]), errCode != 0 {
                break
            }
            let parsed = Self.parseE2EEPeerListResponse(resp.dict, myUid: effectiveUid)
            for uid in parsed.threads {
                if e2eeThreads.insert(uid).inserted {
                    addedThreads += 1
                }
            }
            for (uid, devs) in parsed.devices {
                peerDeviceMeta[uid] = devs
            }
            guard let next = parsed.nextReqIid, next > reqIid else { break }
            reqIid = next
        }

        if let store, !e2eeThreads.isEmpty {
            try? await store.setPreferenceStrings(key: Self.e2eeThreadsPrefKey, value: Array(e2eeThreads).sorted())
        }
        let total = e2eeThreads.count
        if total > 0 || addedThreads > 0 {
            Task { @MainActor in
                EngineLog.shared.write("e2ee: peer list total=\(total) added=\(addedThreads)")
            }
        }
    }

    func syncBundleWithServerIfNeeded(
        uid: String,
        webSocket: ZaloWebSocket,
        store: ZaloSQLiteStore?
    ) async {
        guard !uid.isEmpty, !didCheckServerBundleForSession else { return }
        await prepare(uid: uid, store: store)
        guard registrationId > 0, !bundlePayload.isEmpty, await webSocket.isAuthed else { return }

        let keyCheck = await webSocket.sendRequestFrame(
            cmd: Self.cmdGetKeyId,
            subCmd: 0,
            version: 1,
            innerData: ZaloJSONBox(Self.buildGetKeyIdInnerData()),
            timeoutSeconds: 8
        )
        let d1 = keyCheck?.dict["data"] as? [String: Any]
        let d2 = d1?["data"] as? [String: Any] ?? d1
        let serverKeyId = Int(JSONLossless.int64(d2?["keyId"]) ?? -1)
        let serverErr = Int(JSONLossless.int64(d2?["err"] ?? d1?["error_code"] ?? keyCheck?.dict["error_code"]) ?? 0)

        if keyCheck != nil && serverKeyId == registrationId && serverErr == 0 {
            didCheckServerBundleForSession = true
            let regId = registrationId
            Task { @MainActor in
                EngineLog.shared.write("e2ee: server bundle matched keyId=\(regId)")
            }
            return
        }

        let submitResp = await webSocket.sendRequestFrame(
            cmd: Self.cmdSubmitBundle,
            subCmd: 0,
            version: 1,
            innerData: submitBundleInnerData(),
            timeoutSeconds: 10
        )
        let subD1 = submitResp?.dict["data"] as? [String: Any]
        let subD2 = subD1?["data"] as? [String: Any] ?? subD1
        let subCode = JSONLossless.int64(
            subD2?["err"] ?? subD1?["err"] ?? subD1?["error_code"] ?? submitResp?.dict["error_code"]
        ) ?? (submitResp != nil ? 0 : -1)
        if submitResp != nil && subCode == 0 {
            didCheckServerBundleForSession = true
        }
        let regId = registrationId
        Task { @MainActor in
            EngineLog.shared.write("e2ee: submitted PC bundle keyId=\(regId) serverPrev=\(serverKeyId) code=\(subCode)")
        }
    }

    func handleSignalSocketEvent(
        cmd: UInt16,
        payload: ZaloJSONBox,
        uid: String,
        webSocket: ZaloWebSocket,
        store: ZaloSQLiteStore?
    ) async {
        guard !uid.isEmpty else { return }
        await prepare(uid: uid, store: store)

        switch cmd {
        case Self.cmdRequestPreKeys:
            guard let (opKeys, exported) = await refillPreKeys(uid: uid, count: 40), !opKeys.isEmpty else { return }
            do {
                if !exported.isEmpty {
                    try? await store?.setPreferenceString(key: Self.storePrefKey, value: exported)
                }
                _ = await webSocket.sendRequestFrame(
                    cmd: Self.cmdSubmitPreKeys,
                    subCmd: 0,
                    version: 1,
                    innerData: ZaloJSONBox(Self.buildSubmitPreKeysInnerData(registrationId: registrationId, opKeys: opKeys)),
                    timeoutSeconds: 8
                )
            }

        case Self.cmdInitSession, Self.cmdSessionOffline:
            let dataNode = payload.dict["data"] as? [String: Any] ?? payload.dict
            var sessions: [[String: Any]] = []
            if let arr = dataNode["eesession"] as? [[String: Any]] {
                sessions.append(contentsOf: arr)
            } else if dataNode["sessionData"] != nil {
                sessions.append(dataNode)
            }
            var doneAckInfos: [[String: Any]] = []
            for item in sessions {
                let sData: [String: Any] = {
                    if let d = item["sessionData"] as? [String: Any] { return d }
                    if let s = item["sessionData"] as? String,
                       let d = s.data(using: .utf8),
                       let parsed = JSONLossless.parseObject(d) {
                        return parsed
                    }
                    return item
                }()
                let fromUid = ZaloWireParser.stripUserPrefix(JSONLossless.string(sData["uidFrom"]))
                let devId = Int(JSONLossless.int64(sData["deviceId"]) ?? 0)
                let cipher = JSONLossless.string(sData["data"])
                let gid = JSONLossless.string(item["msgId"] ?? sData["msgId"])
                let ts = JSONLossless.int64(sData["reqServerTs"] ?? sData["ts"]) ?? Int64(Date().timeIntervalSince1970 * 1000)

                if !fromUid.isEmpty && ZaloWireParser.isSignalCiphertext(cipher) {
                    var ackCipher: String?
                    if let _ = await decryptString(uid: uid, senderUid: fromUid, preferredDeviceId: devId, cipher: cipher) {
                        storeDirty = true
                        if fromUid != uid {
                            await markE2EEConversation(fromUid, enabled: true, store: store)
                        }
                        let subDevices = await listSessions(remoteUid: uid).map(\.deviceId).filter { $0 != Self.localDeviceId }
                        let body = "{\"subDevice\":[\(Set(subDevices).sorted().map(String.init).joined(separator: ","))]}"
                        ackCipher = await encryptOne(remoteUid: fromUid, device: devId, text: body)
                    }
                    if fromUid != uid {
                        logSink("e2ee: init session dev=\(devId) cipher=\(Self.cipherType(cipher)) ack=\(ackCipher == nil ? "failed" : "success")")
                        _ = await webSocket.sendRequestFrame(
                            cmd: Self.cmdAckInitSession,
                            subCmd: 0,
                            version: 1,
                            innerData: ZaloJSONBox(Self.buildAckInitSessionInnerData(
                                uidTo: fromUid, deviceId: devId, ts: ts, cipher: ackCipher, registrationId: registrationId)),
                            timeoutSeconds: 6
                        )
                    }
                }
                if !gid.isEmpty && !fromUid.isEmpty {
                    doneAckInfos.append([
                        "gid": gid,
                        "cmd": Int(Self.cmdInitSession),
                        "subCmd": 0,
                        "sid": fromUid,
                        "deviceId": devId,
                    ])
                }
            }
            if !doneAckInfos.isEmpty {
                _ = await webSocket.sendRequestFrame(
                    cmd: Self.cmdDoneProcessSession,
                    subCmd: 0,
                    version: 1,
                    innerData: ZaloJSONBox(Self.buildDoneProcessSessionInnerData(info: doneAckInfos)),
                    timeoutSeconds: 6
                )
            }
            await persistStoreIfNeeded(store: store)

        default:
            break
        }
    }

    /// The `opKeys` for upload plus the store JSON to persist.
    private func refillPreKeys(uid: String, count: Int) async -> ([[String: Any]], String)? {
        guard let rust,
              let keys = try? await rust.refillPreKeys(count: UInt32(count)),
              let exported = try? await rust.exportStoreJson() else { return nil }
        return (keys.map { ["id": Int($0.id), "key": $0.key] }, exported)
    }

    // MARK: - Outgoing Sessions & Encryption

    private func listSessions(remoteUid: String) async -> [(deviceId: Int, registrationId: Int)] {
        guard let rust, !loadedUid.isEmpty, !remoteUid.isEmpty else { return [] }
        let rows = (try? await rust.listSessions(remoteUid: remoteUid)) ?? []
        return rows.map { (deviceId: Int($0.deviceId), registrationId: Int($0.registrationId)) }
    }

    private func processPreKeyBundle(myUid: String, remoteUid: String, deviceId: Int, bundle: [String: Any]) async -> Bool {
        guard let rust, JSONSerialization.isValidJSONObject(bundle),
              let data = try? JSONSerialization.data(withJSONObject: bundle),
              let text = String(data: data, encoding: .utf8) else { return false }
        return (try? await rust.processPrekeyBundle(remoteUid: remoteUid, device: UInt32(deviceId), bundleJson: text)) != nil
    }

    func ensureSessions(
        forPeer peerUid: String,
        myUid: String,
        webSocket: ZaloWebSocket,
        store: ZaloSQLiteStore?
    ) async -> Bool {
        let cleanPeer = ZaloWireParser.stripUserPrefix(peerUid)
        let cleanMe = ZaloWireParser.stripUserPrefix(myUid)
        guard !cleanPeer.isEmpty, !cleanMe.isEmpty else { return false }

        await prepare(uid: cleanMe, store: store)
        guard rust != nil, registrationId > 0 else { return false }

        var peerSessions = await listSessions(remoteUid: cleanPeer)
        let mySessions = (cleanPeer == cleanMe) ? [] : await listSessions(remoteUid: cleanMe)

        var needsFetch = peerSessions.isEmpty
        if !needsFetch, let knownDevs = peerDeviceMeta[cleanPeer], !knownDevs.isEmpty {
            for meta in knownDevs {
                guard let open = peerSessions.first(where: { $0.deviceId == meta.deviceId }) else {
                    needsFetch = true
                    break
                }
                if meta.sessionKey > 0 && open.registrationId > 0 && Int64(open.registrationId) != meta.sessionKey {
                    needsFetch = true
                    break
                }
            }
        }
        // Once per launch per peer, check the server's device list and keys: a device that reinstalled or signed in
        // again has a new registration id, and a message on the old session never opens there (official client:
        // devices from the server, stale ones re-initialised). Unchanged devices keep their session.
        if !needsFetch && !fetchedBundlePeers.contains(cleanPeer) && cleanPeer != cleanMe {
            needsFetch = true
        }
        let before = peerSessions.map { "\($0.deviceId)" }.joined(separator: ",")
        guard needsFetch else {
            logSink("e2ee send: sessions devices=[\(before)] own=\(mySessions.count) fetch=no")
            return !peerSessions.isEmpty
        }
        guard await webSocket.isAuthed else { return !peerSessions.isEmpty }
        var rebuilt: [String] = []

        let resp = await webSocket.sendRequestFrame(
            cmd: Self.cmdGetBundle,
            subCmd: 0,
            version: 1,
            innerData: ZaloJSONBox(Self.buildGetBundleInnerData(peerUid: cleanPeer, myUid: cleanMe)),
            timeoutSeconds: 8
        )
        var bundleEntries = resp.map { Self.parseGetBundleResponse($0.dict) } ?? []
        if !bundleEntries.contains(where: { $0.uid == cleanPeer && !$0.devices.isEmpty }) {
            let retryResp = await webSocket.sendRequestFrame(
                cmd: Self.cmdGetBundle,
                subCmd: 0,
                version: 1,
                innerData: ZaloJSONBox(Self.buildGetBundleInnerData(peerUid: cleanPeer, myUid: nil)),
                timeoutSeconds: 8
            )
            if let retryEntries = retryResp.map({ Self.parseGetBundleResponse($0.dict) }), !retryEntries.isEmpty {
                bundleEntries = retryEntries
            }
        }

        for entry in bundleEntries {
            let existingSessions = (entry.uid == cleanPeer) ? peerSessions : await listSessions(remoteUid: entry.uid)
            for bundleObj in entry.devices {
                let devId = Int(JSONLossless.int64(bundleObj["deviceId"]) ?? -1)
                guard devId >= 0 else { continue }
                if entry.uid == cleanMe && devId == 2 { continue }

                let preKeyDict = bundleObj["preKey"] as? [String: Any]
                let iKeyDict = preKeyDict?["iKey"] as? [String: Any]
                let bundleRegId = Int(JSONLossless.int64(iKeyDict?["id"]) ?? 0)
                if bundleRegId > 0,
                   existingSessions.contains(where: { $0.deviceId == devId && $0.registrationId == bundleRegId }) {
                    rebuilt.append("\(entry.uid == cleanPeer ? "peer" : "own"):\(devId):same")
                    continue
                }

                let hadSession = existingSessions.contains { $0.deviceId == devId }
                let processed = await processPreKeyBundle(myUid: cleanMe, remoteUid: entry.uid, deviceId: devId, bundle: bundleObj)
                rebuilt.append("\(entry.uid == cleanPeer ? "peer" : "own"):\(devId):\(hadSession ? "replaced" : "new"):\(processed ? "ok" : "fail")")
                if processed {
                    storeDirty = true
                    if entry.uid == cleanPeer && bundleRegId > 0 {
                        var list = peerDeviceMeta[cleanPeer] ?? []
                        if let idx = list.firstIndex(where: { $0.deviceId == devId }) {
                            list[idx] = (deviceId: devId, sessionKey: Int64(bundleRegId))
                        } else {
                            list.append((deviceId: devId, sessionKey: Int64(bundleRegId)))
                        }
                        peerDeviceMeta[cleanPeer] = list
                    }
                }
            }
        }

        await persistStoreIfNeeded(store: store)
        peerSessions = await listSessions(remoteUid: cleanPeer)
        logSink("e2ee send: sessions before=[\(before)] own=\(mySessions.count) fetch=yes bundles=\(bundleEntries.map { $0.devices.count }) "
                + "processed=[\(rebuilt.joined(separator: ","))] after=[\(peerSessions.map { "\($0.deviceId)" }.joined(separator: ","))]")
        if !peerSessions.isEmpty {
            fetchedBundlePeers.insert(cleanPeer)
        }
        return !peerSessions.isEmpty
    }

    func encryptTextMessage(
        peerUid: String,
        myUid: String,
        text: String,
        quoteText: String? = nil,
        quoteExtras: [String] = [],
        onlyDevice: Int? = nil,
        store: ZaloSQLiteStore?
    ) async -> [(toId: String, platform: Int, registrationId: Int, ciphers: [String])] {
        var values = [Data(text.utf8)]
        if let quoteText {
            // Official `sendMsgQuote`: text, quote text, then the attach JSON, text styles, owner name, owner global id.
            values += ([quoteText] + quoteExtras).map { Data($0.utf8) }
        }
        return await encryptBatch(peerUid: peerUid, myUid: myUid, values: values, onlyDevice: onlyDevice, store: store)
    }

    func encryptStickerMessage(
        peerUid: String,
        myUid: String,
        stickerId: Int,
        cateId: Int,
        stickerType: Int = 7,
        store: ZaloSQLiteStore?
    ) async -> [(toId: String, platform: Int, registrationId: Int, ciphers: [String])] {
        await encryptBatch(
            peerUid: peerUid,
            myUid: myUid,
            values: [Self.uint32LE(stickerId), Self.uint32LE(cateId), Self.uint32LE(stickerType)],
            store: store
        )
    }

    // Official VNG desktop bundle wire format (function names & offsets only):
    // - `_extractForwardContent` (@ 12102699): encrypts [title, avatar, descJSON, "https://zaloapp.com"]
    //   as four strings, with descJSON = { gUid, phone?, qrCodeUrl? }.
    // - `_rebuildEncryptedForwardContent` (@ 12105222): per-device `msgInfo` JSON with
    //   { title, thumb, desc, href, action: "recommened.user" } (`Ko` @ 1685411).
    // - `transformForwardMessage` (@ 14483318) & `sendMsgE2ee` (@ 14475355):
    //   service `chat_e2e`, path `/api/e2ee/pc/message/forward`, `destType: 3`, `msgType: 6` (`In` @ 1689196),
    //   `VERSION_MSG.FWD_CONTACT_MSG = { version: 1, compat_version: 0 }` (@ 3681775).
    func encryptContactCardMessage(
        peerUid: String,
        myUid: String,
        title: String,
        avatar: String,
        descJSON: String,
        href: String = "https://zaloapp.com",
        store: ZaloSQLiteStore?
    ) async -> [(toId: String, platform: Int, registrationId: Int, ciphers: [String])] {
        await encryptBatch(
            peerUid: peerUid,
            myUid: myUid,
            values: [
                Data(title.utf8),
                Data(avatar.utf8),
                Data(descJSON.utf8),
                Data(href.utf8),
            ],
            store: store
        )
    }

    func encryptFileMessage(
        peerUid: String,
        myUid: String,
        e2eSessionB64: String,
        fileMsgParamsJSON: String,
        fileName: String,
        store: ZaloSQLiteStore?
    ) async -> [(toId: String, platform: Int, registrationId: Int, ciphers: [String])] {
        await encryptBatch(
            peerUid: peerUid,
            myUid: myUid,
            values: [
                Data(e2eSessionB64.utf8),
                Data(),
                Data(fileMsgParamsJSON.utf8),
                Data(fileName.utf8),
                Data(),
            ],
            store: store
        )
    }

    /// Official `sendFileAsync(..., isPhoto: true)` (cmd 16004): 7-element Signal cipher array
    /// `[desc, prmE2EE, thumbKey, normalKey, hdKey, rawKey, oriKey]`.
    func encryptPhotoMessage(
        peerUid: String,
        myUid: String,
        desc: String = "",
        photoParamsJSON: String,
        thumbSessionB64: String,
        normalSessionB64: String,
        hdSessionB64: String,
        rawSessionB64: String,
        oriSessionB64: String,
        store: ZaloSQLiteStore?
    ) async -> [(toId: String, platform: Int, registrationId: Int, ciphers: [String])] {
        await encryptBatch(
            peerUid: peerUid,
            myUid: myUid,
            values: [
                Data(desc.utf8),
                Data(photoParamsJSON.utf8),
                Data(thumbSessionB64.utf8),
                Data(normalSessionB64.utf8),
                Data(hdSessionB64.utf8),
                Data(rawSessionB64.utf8),
                Data(oriSessionB64.utf8),
            ],
            store: store
        )
    }

    /// Official `forwardMessage(..., MSGTYPE_FORWARD_VIDEO)` (cmd 16012, msgType 5): 4-element
    /// Signal cipher array `[title, videoKey, thumbKey, videoParamsJSON]`.
    func encryptVideoForwardMessage(
        peerUid: String,
        myUid: String,
        title: String = "",
        videoSessionB64: String,
        thumbSessionB64: String,
        videoParamsJSON: String,
        store: ZaloSQLiteStore?
    ) async -> [(toId: String, platform: Int, registrationId: Int, ciphers: [String])] {
        await encryptBatch(
            peerUid: peerUid,
            myUid: myUid,
            values: [
                Data(title.utf8),
                Data(videoSessionB64.utf8),
                Data(thumbSessionB64.utf8),
                Data(videoParamsJSON.utf8),
            ],
            store: store
        )
    }

    /// One Signal cipher per value for every target device (the peer's, then this account's other
    /// devices); a target that fails any value is dropped, as in the official `encryptBatch`.
    private func encryptBatch(
        peerUid: String,
        myUid: String,
        values: [Data],
        onlyDevice: Int? = nil,
        store: ZaloSQLiteStore?
    ) async -> [(toId: String, platform: Int, registrationId: Int, ciphers: [String])] {
        let cleanPeer = ZaloWireParser.stripUserPrefix(peerUid)
        let cleanMe = ZaloWireParser.stripUserPrefix(myUid)
        guard !cleanPeer.isEmpty, !cleanMe.isEmpty, !values.isEmpty else { return [] }
        await prepare(uid: cleanMe, store: store)
        guard let rust, registrationId > 0 else { return [] }

        let peerSessions = await listSessions(remoteUid: cleanPeer)
        guard !peerSessions.isEmpty else { return [] }

        var targets: [(uid: String, device: Int)] = peerSessions.map { (uid: cleanPeer, device: $0.deviceId) }
        if let onlyDevice {
            // Resend (official `encryptForAddresses`): just the device that reported the failure.
            targets = targets.filter { $0.device == onlyDevice }
            guard !targets.isEmpty else { return [] }
        } else if cleanMe != cleanPeer {
            let mySessions = await listSessions(remoteUid: cleanMe).filter { $0.deviceId != Self.localDeviceId }
            targets += mySessions.map { (uid: cleanMe, device: $0.deviceId) }
        }

        var output: [(toId: String, platform: Int, registrationId: Int, ciphers: [String])] = []
        for target in targets {
            var ciphers: [String] = []
            var regId = 0
            do {
                for value in values {
                    let enc = try await rust.encryptCipher(remoteUid: target.uid, device: UInt32(target.device), plaintext: value)
                    ciphers.append(enc.cipher)
                    regId = enc.registrationId == 0 ? regId : Int(enc.registrationId)
                }
            } catch { continue }
            output.append((toId: target.uid, platform: target.device, registrationId: regId, ciphers: ciphers))
        }

        if let exported = try? await rust.exportStoreJson(), !exported.isEmpty {
            storeDirty = false
            try? await store?.setPreferenceString(key: Self.storePrefKey, value: exported)
        } else {
            storeDirty = true
            await persistStoreIfNeeded(store: store)
        }

        logSink("e2ee send: encrypt values=\(values.count) targets=\(targets.count) out=["
                + output.map { "\($0.toId == cleanPeer ? "peer" : "own"):\($0.platform):"
                    + $0.ciphers.map(Self.cipherType).joined(separator: "+") }.joined(separator: ",") + "]")
        guard output.contains(where: { $0.toId == cleanPeer }) else {
            return []
        }
        return output
    }

    /// This client's Signal device id (official `DeviceIds.PC`).
    static let localDeviceId = 2

    /// One UTF-8 value encrypted for one device; nil on failure.
    private func encryptOne(remoteUid: String, device: Int, text: String) async -> String? {
        guard let rust,
              let enc = try? await rust.encryptCipher(remoteUid: remoteUid, device: UInt32(device), plaintext: Data(text.utf8))
        else { return nil }
        storeDirty = true
        return enc.cipher
    }

    /// A uint32 batch value as the official client frames it: 4 bytes little endian.
    static func uint32LE(_ value: Int) -> Data {
        let n = UInt32(truncatingIfNeeded: Int64(value))
        return Data([UInt8(n & 0xff), UInt8((n >> 8) & 0xff), UInt8((n >> 16) & 0xff), UInt8((n >> 24) & 0xff)])
    }

    // MARK: - Envelope Decryption

    func decryptEnvelopeIfNeeded(
        _ rootBox: ZaloJSONBox,
        myUid: String,
        store: ZaloSQLiteStore?
    ) async -> ZaloJSONBox {
        guard !myUid.isEmpty, Self.envelopeContainsSignalCipher(rootBox.dict) else {
            return rootBox
        }
        await prepare(uid: myUid, store: store)
        let transformed = await transformNode(rootBox.dict, myUid: myUid)
        await persistStoreIfNeeded(store: store)
        if let dict = transformed as? [String: Any] {
            return ZaloJSONBox(dict)
        }
        return rootBox
    }

    private func transformNode(_ node: Any, myUid: String) async -> Any {
        if let dict = node as? [String: Any] {
            if Self.looksLikeWireMessage(dict) {
                return await decryptSingleWireMessage(dict, myUid: myUid)
            }
            var out = dict
            for (k, v) in dict {
                if k == "msgs" || k == "groupMsgs" || k == "pageMsgs" || k == "data" || k == "items" {
                    out[k] = await transformNode(v, myUid: myUid)
                } else if let str = v as? String,
                          (k == "data" || k == "msgs"),
                          str.first == "{" || str.first == "[",
                          let raw = str.data(using: .utf8),
                          let parsed = JSONLossless.parseAny(raw) {
                    let dec = await transformNode(parsed, myUid: myUid)
                    if let reserialized = try? JSONSerialization.data(withJSONObject: dec),
                       let reStr = String(data: reserialized, encoding: .utf8) {
                        out[k] = reStr
                    }
                }
            }
            return out
        }
        if let arr = node as? [Any] {
            var out: [Any] = []
            out.reserveCapacity(arr.count)
            for item in arr {
                out.append(await transformNode(item, myUid: myUid))
            }
            return out
        }
        return node
    }

    private func decryptSingleWireMessage(_ raw: [String: Any], myUid: String) async -> [String: Any] {
        let rawUidFrom = ZaloWireParser.stripUserPrefix(JSONLossless.string(raw["uidFrom"] ?? raw["fromUid"]))
        let senderUid = (rawUidFrom.isEmpty || rawUidFrom == "0") ? myUid : rawUidFrom
        let paramsExt = raw["paramsExt"] as? [String: Any]
        let preferredDev: Int? = paramsExt.flatMap { JSONLossless.int64($0["platformType"]).map(Int.init) }

        let msgType = ZaloWireParser.normalizedMsgType(JSONLossless.string(raw["msgType"]))
        var updated = raw

        // Decrypt quote fields if E2EE-encrypted: the text, the owner's name (`fromD`) and the owner, sent as an
        // encrypted global id (official `sendMsgQuote`) that maps back to a uid.
        if var quote = (raw["quote"] as? [String: Any]) {
            var changed = false
            for key in ["msg", "fromD", "attach"] {
                let value = JSONLossless.string(quote[key])
                if ZaloWireParser.isSignalCiphertext(value),
                   let plain = await decryptString(uid: myUid, senderUid: senderUid, preferredDeviceId: preferredDev, cipher: value) {
                    quote[key] = plain
                    changed = true
                }
            }
            // Official `decryptMsgFromServer`: the owner arrives as `gOwnerId`, an encrypted global id; once mapped it
            // becomes `ownerId` and the name shown is the local one for that uid, not the sender's `fromD`.
            let owner = JSONLossless.string(quote["gOwnerId"])
            if ZaloWireParser.isSignalCiphertext(owner),
               let gid = await decryptString(uid: myUid, senderUid: senderUid, preferredDeviceId: preferredDev, cipher: owner) {
                let found = gid.isEmpty ? nil : await globalIdResolver?(gid, [myUid, senderUid])
                // Unresolved: drop the cipher so the name in `fromD` is shown.
                quote["ownerId"] = found?.uid ?? ""
                quote["gOwnerId"] = nil
                changed = true
                logSink("e2ee: quote owner via=\(found?.via ?? "none") keys=\(quote.keys.sorted().joined(separator: ","))")
            }
            if changed {
                updated["quote"] = quote
                updated["isE2EE"] = true
            }
        }

        if let strContent = raw["content"] as? String {
            let decoded = strContent.removingPercentEncoding ?? strContent
            if ZaloWireParser.isSignalCiphertext(strContent) || ZaloWireParser.isSignalCiphertext(decoded) {
                let target = ZaloWireParser.isSignalCiphertext(strContent) ? strContent : decoded
                if let plain = await decryptString(uid: myUid, senderUid: senderUid, preferredDeviceId: preferredDev, cipher: target) {
                    updated["content"] = plain
                    updated["isE2EE"] = true
                }
            }
            return updated
        }

        guard var cDict = raw["content"] as? [String: Any] else {
            return updated
        }

        switch msgType {
        case "chat.sticker":
            let idCipher = JSONLossless.string(cDict["id"])
            if ZaloWireParser.isSignalCiphertext(idCipher),
               let stickerId = await decryptUInt32(uid: myUid, senderUid: senderUid, preferredDeviceId: preferredDev, cipher: idCipher) {
                cDict["id"] = Int(stickerId)
                cDict["stickerId"] = Int(stickerId)
                let catCipher = JSONLossless.string(cDict["catId"])
                if ZaloWireParser.isSignalCiphertext(catCipher),
                   let catId = await decryptUInt32(uid: myUid, senderUid: senderUid, preferredDeviceId: preferredDev, cipher: catCipher) {
                    cDict["catId"] = Int(catId)
                    cDict["cateId"] = Int(catId)
                }
                let typeCipher = JSONLossless.string(cDict["type"])
                if ZaloWireParser.isSignalCiphertext(typeCipher),
                   let stType = await decryptUInt32(uid: myUid, senderUid: senderUid, preferredDeviceId: preferredDev, cipher: typeCipher) {
                    cDict["type"] = Int(stType)
                }
                updated["content"] = cDict
                updated["isE2EE"] = true
            }

        default:
            var changed = false
            for urlKey in ["href", "thumb", "normalUrl", "hdUrl", "oriUrl", "fileUrl"] {
                let rawVal = JSONLossless.string(cDict[urlKey])
                guard !rawVal.isEmpty else { continue }
                if let replaced = await decryptURLOrCipherField(
                    rawVal,
                    uid: myUid,
                    senderUid: senderUid,
                    preferredDeviceId: preferredDev
                ) {
                    cDict[urlKey] = replaced
                    changed = true
                }
            }
            for textKey in ["params", "title", "description", "type"] {
                let rawVal = JSONLossless.string(cDict[textKey])
                guard !rawVal.isEmpty else { continue }
                let unescaped = rawVal.removingPercentEncoding ?? rawVal
                let candidate = ZaloWireParser.isSignalCiphertext(rawVal) ? rawVal : (ZaloWireParser.isSignalCiphertext(unescaped) ? unescaped : "")
                guard !candidate.isEmpty else { continue }
                if let plain = await decryptString(uid: myUid, senderUid: senderUid, preferredDeviceId: preferredDev, cipher: candidate) {
                    cDict[textKey] = (plain == "null") ? "" : plain
                    changed = true
                }
            }
            if changed {
                updated["content"] = cDict
                updated["isE2EE"] = true
            }
        }
        return updated
    }

    private func decryptURLOrCipherField(
        _ rawVal: String,
        uid: String,
        senderUid: String,
        preferredDeviceId: Int?
    ) async -> String? {
        let unescaped = rawVal.removingPercentEncoding ?? rawVal
        if ZaloWireParser.isSignalCiphertext(rawVal) {
            return await decryptString(uid: uid, senderUid: senderUid, preferredDeviceId: preferredDeviceId, cipher: rawVal)
        }
        if ZaloWireParser.isSignalCiphertext(unescaped) {
            return await decryptString(uid: uid, senderUid: senderUid, preferredDeviceId: preferredDeviceId, cipher: unescaped)
        }
        guard var comps = URLComponents(string: rawVal),
              let items = comps.queryItems,
              let idx = items.firstIndex(where: { $0.name == "e2esession" }),
              let sessionCipher = items[idx].value,
              ZaloWireParser.isSignalCiphertext(sessionCipher) else {
            return nil
        }
        guard let plainSession = await decryptString(
            uid: uid,
            senderUid: senderUid,
            preferredDeviceId: preferredDeviceId,
            cipher: sessionCipher
        ) else {
            return nil
        }
        var nextItems = items
        nextItems[idx].value = plainSession
        comps.queryItems = nextItems
        return comps.url?.absoluteString
    }

    private func candidateDevices(preferred: Int?) -> [Int] {
        var list: [Int] = []
        if let p = preferred, (0...3).contains(p) { list.append(p) }
        for d in [0, 2, 1] where !list.contains(d) {
            list.append(d)
        }
        return list
    }

    private func decryptString(uid: String, senderUid: String, preferredDeviceId: Int?, cipher: String) async -> String? {
        guard rust != nil else { return nil }
        for dev in candidateDevices(preferred: preferredDeviceId) {
            if let bytes = await decryptOnce(senderUid: senderUid, device: dev, cipher: cipher) {
                return String(decoding: bytes, as: UTF8.self)
            }
        }
        return nil
    }

    /// One decrypt attempt against one candidate device; a success advances the store (persisted later).
    private func decryptOnce(senderUid: String, device dev: Int, cipher: String) async -> Data? {
        guard let rust,
              let bytes = try? await rust.decryptCipher(senderUid: senderUid, device: UInt32(dev), cipherB64: cipher)
        else { return nil }
        storeDirty = true
        return bytes
    }

    /// Sticker fields: the first 4 plaintext bytes, little endian.
    private func decryptUInt32(uid: String, senderUid: String, preferredDeviceId: Int?, cipher: String) async -> UInt32? {
        guard rust != nil else { return nil }
        for dev in candidateDevices(preferred: preferredDeviceId) {
            if let bytes = await decryptOnce(senderUid: senderUid, device: dev, cipher: cipher) {
                guard bytes.count >= 4 else { return nil }
                return bytes.prefix(4).enumerated().reduce(UInt32(0)) { $0 | (UInt32($1.element) << (8 * UInt32($1.offset))) }
            }
        }
        return nil
    }

    // MARK: - Fast Pre-Check Helpers

    private static func looksLikeWireMessage(_ dict: [String: Any]) -> Bool {
        dict["content"] != nil && (dict["msgId"] != nil || dict["cliMsgId"] != nil || dict["msgType"] != nil)
    }

    private static let signalCipherPrefixes = [
        "AzM", "AjM",
        "ATMI", "ATMK", "ATMQ", "ATMS", "ATMY", "ATMi", "ATMo", "ATMw",
    ]

    static func envelopeContainsSignalCipher(_ node: Any) -> Bool {
        if let str = node as? String {
            for prefix in signalCipherPrefixes where str.hasPrefix(prefix) || str.contains(prefix) {
                return true
            }
            return false
        }
        if let dict = node as? [String: Any] {
            for (_, v) in dict where envelopeContainsSignalCipher(v) {
                return true
            }
            return false
        }
        if let arr = node as? [Any] {
            for item in arr where envelopeContainsSignalCipher(item) {
                return true
            }
            return false
        }
        return false
    }
}

// MARK: - Transitional (U0b)

/// Still named by `ZaloEngine.swift` (manager init) until the beta.9 rebase; the last U0b commit
/// removes it. There is only one mode now: Rust.
enum E2EERustMode: Sendable, Equatable {
    case authoritative

    static func resolve(
        env: [String: String] = ProcessInfo.processInfo.environment,
        defaults: UserDefaults = .standard
    ) -> E2EERustMode { .authoritative }
}

/// Still named by `ZaloEngine+Chat.swift` (resend log) until the beta.9 rebase; use
/// `ZaloE2EEManager.cipherType`.
enum E2EEShadow {
    static func cipherType(_ cipherB64: String) -> String { ZaloE2EEManager.cipherType(cipherB64) }
}
