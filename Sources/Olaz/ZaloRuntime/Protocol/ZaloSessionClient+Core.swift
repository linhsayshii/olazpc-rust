import CryptoKit
import Foundation
import ImageIO
import OlazCore
import UniformTypeIdentifiers

/// Host-side types and the thin `CoreApi` wrappers the Swift-kept hosts use (phone sync, calls, the E2EE host,
/// uploads). Requests and parsing are `olaz-api` / `olaz-wire`; see ADR-033.
struct SendMessageResult: Sendable {
    var msgId: String
    var cliMsgId: String
    var tsMs: Int64
}

struct UploadedMediaResult: Sendable {
    var url: String
    var msgId: String
    var cliMsgId: String
    var width: Int
    var height: Int
}

struct ZaloSessionSnapshot: Sendable {
    var account: ZaloLoginAccount?
    var wsEndpoints: [String]
    var zpwSek: String?
    var computerName: String = ""
}

struct ZaloPollQueueCursor: Codable, Equatable, Sendable {
    var lastId: String = "1"
    var ids: [String] = []
}

struct ZaloPollState: Codable, Equatable, Sendable {
    var lastActionId: String = "1"
    var lastActionIdOther: String = "1"
    var queues: [String: ZaloPollQueueCursor] = [
        "1": ZaloPollQueueCursor(),
        "2": ZaloPollQueueCursor(),
        "3": ZaloPollQueueCursor(),
    ]
}

extension ZaloSessionClient {
    func currentSnapshot() -> ZaloSessionSnapshot {
        ZaloSessionSnapshot(account: account, wsEndpoints: domains.ws, zpwSek: zpwSek, computerName: computerName)
    }

    // MARK: - Contacts & Profiles

    /// Resolves global noised IDs (`Sync2` `convId` / `senderId`) into PC user IDs via `/api/gid/decrypt`.
    func decryptGlobalIds(_ rawGlobalIds: [String]) async -> [String: String] {
        let unique = Array(Set(rawGlobalIds.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }))
        guard !unique.isEmpty else { return [:] }

        var resolved: [String: String] = [:]
        var missing: [String] = []
        for gid in unique {
            if let hit = globalIdToUidCache[gid] {
                resolved[gid] = hit
            } else {
                missing.append(gid)
            }
        }
        guard !missing.isEmpty else { return resolved }

        if let core = coreApi(), let result = try? await core.decryptGlobalIds(ids: missing) {
            for (gid, uid) in result {
                globalIdToUidCache[gid] = uid
                uidToGlobalIdCache[uid] = gid
                resolved[gid] = uid
            }
        }
        return resolved
    }

    /// Resolves PC user IDs into global noised IDs via `/api/gid/encrypt`.
    func encryptGlobalIds(_ rawUids: [String]) async -> [String: String] {
        let unique = Array(Set(rawUids.map(ZaloWireParser.stripUserPrefix).filter { !$0.isEmpty }))
        guard !unique.isEmpty else { return [:] }

        var resolved: [String: String] = [:]
        var missing: [String] = []
        for uid in unique {
            if let hit = uidToGlobalIdCache[uid] {
                resolved[uid] = hit
            } else {
                missing.append(uid)
            }
        }
        guard !missing.isEmpty else { return resolved }

        if let core = coreApi(), let result = try? await core.encryptGlobalIds(ids: missing) {
            for (uid, gid) in result {
                uidToGlobalIdCache[uid] = gid
                globalIdToUidCache[gid] = uid
                resolved[uid] = gid
            }
        }
        return resolved
    }

    func fetchGroupsList() async throws -> ZaloJSONBox {
        guard let core = coreApi() else { throw ZaloTransportError.notAuthenticated }
        do {
            return ZaloJSONBox(RustCore.object(try await core.fetchGroupsList()))
        } catch { throw RustCore.mapError(error) }
    }

    /// Profiles by uid (`olaz-api` `fetch_profiles`: sanitized ids, chunked, `getprofiles/v2` fallback) flattened to
    /// `{uid: row}` (`olaz_wire::extract_profiles_map`).
    func fetchProfileRows(uids: [String]) async throws -> ZaloJSONBox {
        guard let core = coreApi() else { throw ZaloTransportError.notAuthenticated }
        do {
            return ZaloJSONBox(RustCore.object(try await core.fetchProfileRows(uids: uids)))
        } catch { throw RustCore.mapError(error) }
    }

    func fetchAliases() async throws -> [String: String] {
        guard let core = coreApi() else { throw ZaloTransportError.notAuthenticated }
        do {
            return try await core.fetchAliases()
        } catch { throw RustCore.mapError(error) }
    }

    // MARK: - Conversations, Pins, Archive, Mute, Polling, History

    func fetchPreloadConversations(threadIds: [String] = []) async throws -> ZaloJSONBox {
        guard let core = coreApi() else { throw ZaloTransportError.notAuthenticated }
        do {
            return ZaloJSONBox(RustCore.object(try await core.fetchPreloadConversations(threadIds: threadIds)))
        } catch { throw RustCore.mapError(error) }
    }

    /// History as a typed page: the core keeps the parsed body (`HistoryBatch`) and Swift reads the paging head and the
    /// typed events from it, never a JSON dictionary (`box` re-materialises one only for callers that need raw fields).
    func fetchHistoryPage(convId: String, lastMsgId: String?, count: Int = 50, isOld: Bool? = nil) async throws -> ZaloHistoryPage {
        guard let core = coreApi() else { throw ZaloTransportError.notAuthenticated }
        do {
            let h = try await core.fetchHistory(convId: convId, lastMsgId: lastMsgId, count: Int64(count), isOld: isOld)
            return ZaloHistoryPage(record: h)
        } catch { throw RustCore.mapError(error) }
    }

    /// History as a raw dictionary, for callers that read raw fields or feed `applyBatchResponse`.
    func fetchHistory(convId: String, lastMsgId: String?, count: Int = 50, isOld: Bool? = nil) async throws -> ZaloJSONBox {
        try await fetchHistoryPage(convId: convId, lastMsgId: lastMsgId, count: count, isOld: isOld).box
    }

    // MARK: - Messaging, Quote, Typing, Seen, Reaction, Delete, Recall

    /// One `listParams` entry of an E2EE send, built by `olaz-api` (`build_e2ee_list_param_entry`): `toId`, `platform`,
    /// `clientId`, `imei`, `ttl`, the `e2eeExt` JSON (official `VERSION_MSG` 0/0 unless given, `iid` / `sender_iid` only
    /// when known, `retry` on a resend), then `extraFields` (ciphers, quote fields, `msgInfo`) merged last. `nil` when
    /// `extraFields` is not JSON or the core refuses the entry; callers drop that device.
    static func buildE2EEListParamEntry(
        toId: String,
        platform: Int,
        clientId: Int64,
        imei: String,
        registrationId: Int,
        senderIid: Int,
        ttl: Int = 0,
        useLegacyE2EEKey: Bool = false,
        version: Int = 0,
        compatVersion: Int = 0,
        retry: Int = 0,
        extraFields: [String: Any] = [:]
    ) -> E2EEListParamEntry? {
        guard JSONSerialization.isValidJSONObject(extraFields),
              let extraData = try? JSONSerialization.data(withJSONObject: extraFields, options: [.sortedKeys]) else { return nil }
        let record = E2eeListParamRecord(
            toId: toId, platform: Int64(platform), clientId: clientId, imei: imei,
            registrationId: Int64(registrationId), senderIid: Int64(senderIid), ttl: Int64(ttl),
            useLegacyE2eeKey: useLegacyE2EEKey, version: Int64(version), compatVersion: Int64(compatVersion),
            retry: Int64(retry), extraFieldsJson: String(decoding: extraData, as: UTF8.self))
        guard let json = try? e2eeListParamEntry(params: record) else { return nil }
        return E2EEListParamEntry(json: json)
    }

    /// Posts an E2EE envelope through `olaz-api` (`send_e2ee_message`): 1-1 to `chat_e2e /api/e2ee/pc/message/<endpoint>`
    /// with `listParams` as a JSON string, a group to `group_e2e /api/e2ee/pc/group/<endpoint>` with the first entry. The
    /// result's `msgId` falls back to the client id until the WebSocket echo brings the server id.
    func sendE2EEMessageAPI(
        endpoint: String,
        threadId: String,
        isGroup: Bool,
        clientId: Int64,
        listParams: [E2EEListParamEntry],
        destType: Int = 3,
        msgType: Int? = nil
    ) async throws -> SendMessageResult {
        guard let core = coreApi() else { throw ZaloTransportError.notAuthenticated }
        let entries = listParams.map(\.json)
        let path = isGroup ? "/api/e2ee/pc/group/\(endpoint)" : "/api/e2ee/pc/message/\(endpoint)"
        let res: SendResultRecord
        do {
            res = try await core.sendE2eeMessage(
                endpoint: endpoint, threadId: threadId, isGroup: isGroup, clientId: clientId,
                listParamsJson: entries, destType: Int64(destType), msgType: msgType.map(Int64.init))
        } catch { throw RustCore.mapError(error, path: path) }
        // Shapes only, never values: entry count, the ext versions, whether the server returned an id.
        let ext = listParams.first?.ext
        let versions = ext.map { "\(JSONLossless.int64($0["version"]) ?? -1)/\(JSONLossless.int64($0["compat_version"]) ?? -1)" } ?? "-"
        let hasServerId = res.msgId != "\(clientId)"
        let count = entries.count
        Task { @MainActor in
            EngineLog.shared.write("e2ee send: post path=\(path) entries=\(count) version=\(versions) error_code=0 msgId=\(hasServerId)")
            if !hasServerId { EngineLog.shared.write("e2ee send: no server msgId path=\(path)") }
        }
        return SendMessageResult(msgId: res.msgId, cliMsgId: res.cliMsgId, tsMs: res.tsMs)
    }

}

/// One E2EE `listParams` entry exactly as `olaz-api` built it. The JSON text goes to `send_e2ee_message` unchanged:
/// a round trip through a Swift dictionary would quote the 64-bit ids in it (`qmsgId`, `photoId`, `fileId`), because
/// `JSONLossless` keeps those as strings.
struct E2EEListParamEntry: Sendable, Equatable {
    let json: String

    /// A parsed copy for logs and tests. Read it, never send it.
    var fields: [String: Any] { RustCore.object(json) }

    /// The `e2eeExt` object (`version`, `compat_version`, `iid`, `retry`…), parsed from the entry text.
    var ext: [String: Any]? { (fields["e2eeExt"] as? String).flatMap { JSONLossless.parseObject(Data($0.utf8)) } }
}

/// One history answer: the core keeps the parsed body (`HistoryBatch`) and Swift reads the paging head and the
/// typed events from it, never a JSON dictionary (`box` re-materialises one only for callers that need raw fields).
struct ZaloHistoryPage: @unchecked Sendable {
    let hasMore: Bool
    let isOld: Bool
    let lastMsgId: String
    /// Sender / quote-owner uids a parse looks contact names up for.
    let uids: [String]
    let rustBatch: HistoryBatch

    init(record: HistoryRecord) {
        hasMore = record.hasMore
        isOld = record.isOld
        lastMsgId = record.lastMsgId
        uids = record.uids
        rustBatch = record.batch
    }

    /// The raw answer (`{error_code, data}`); this crosses the bridge as JSON, so use it sparingly.
    var box: ZaloJSONBox {
        ZaloJSONBox(RustCore.object(rustBatch.rawJson()))
    }
}

extension ZaloSessionClient {
    /// Official `getFullAvatar(fid)` (`/api/social/profile/avatar`): the full-size avatar the official client shows
    /// when a profile avatar is clicked. Nil when the server has none or the request fails (the caller keeps the
    /// thumbnail URL it already has).
    func fullAvatar(uid: String) async -> (url: URL, backup: URL?)? {
        guard let core = coreApi(), let full = try? await core.fetchFullAvatar(uid: uid),
              let url = URL(string: full.url) else { return nil }
        return (url, full.backup.flatMap(URL.init(string:)))
    }
}
