import Foundation

/// The backup kept on Zalo's server for the phone to restore (official `getBackupPcMetadata`, CMD 632).
struct PCBackupInfo: Equatable, Sendable {
    var sizeBytes: Int64
    var createdAt: Date?
    var expiresAt: Date?
    var deviceName: String
}

struct PCBackupSummary: Equatable, Sendable {
    var conversations: Int
    var messages: Int
    var sizeBytes: Int64
    /// Conversations left out because Zalo gave them no global id (the official client drops those too).
    var skippedConversations: Int
}

enum PCBackupError: LocalizedError, Equatable {
    case notConnected
    case wasmMissing
    case server(step: String, code: Int64)
    case empty
    case upload(code: Int64)

    var errorDescription: String? {
        switch self {
        case .notConnected: "Không có kết nối tới máy chủ Zalo. Vui lòng thử lại sau."
        case .wasmMissing: "Không tìm thấy thành phần mã hóa của Zalo PC. Hãy cài Zalo PC chính thức rồi thử lại."
        case .server(let step, let code): "Máy chủ từ chối yêu cầu (\(step), mã \(code))."
        case .empty: "Không có tin nhắn nào để sao lưu."
        case .upload(let code): "Tải bản sao lưu lên thất bại (mã \(code))."
        }
    }
}

extension ZaloEngine {
    /// Official `BACKUP_MSG` WebSocket commands.
    private enum BackupCmd {
        static let initSession: UInt16 = 630
        static let createSession: UInt16 = 631
        static let getMetadata: UInt16 = 632
        static let signalRestore: UInt16 = 633
    }

    /// `{error_code, data}` of a `requestAsyncV2` reply; `data` may arrive as a JSON string.
    private func backupRequest(_ cmd: UInt16, _ inner: [String: Any] = [:]) async -> (code: Int64, data: [String: Any])? {
        guard await webSocket.isAuthed,
              let reply = await webSocket.sendRequestFrame(cmd: cmd, innerData: ZaloJSONBox(inner), timeoutSeconds: 10)
        else { return nil }
        let code = JSONLossless.int64(reply.dict["error_code"]) ?? -1
        var data = reply.dict["data"] as? [String: Any] ?? [:]
        if let text = reply.dict["data"] as? String, let parsed = JSONLossless.parseObject(string: text) { data = parsed }
        return (code, data)
    }

    /// The server's backup for this account, nil when there is none (`error_code` 1001) or it can't be read.
    func pcBackupStatus() async throws -> PCBackupInfo? {
        guard let reply = await backupRequest(BackupCmd.getMetadata) else { throw PCBackupError.notConnected }
        let (code, data) = reply
        guard code == 0, let meta = data["metadata"] as? [String: Any] else {
            if code == 1001 { return nil }
            throw PCBackupError.server(step: "632", code: code)
        }
        func date(_ key: String) -> Date? {
            (JSONLossless.int64(meta[key])).flatMap { $0 > 0 ? Date(timeIntervalSince1970: Double($0) / 1000) : nil }
        }
        return PCBackupInfo(
            sizeBytes: JSONLossless.int64(meta["size"]) ?? 0,
            createdAt: date("created_time"),
            expiresAt: date("expired_time"),
            deviceName: JSONLossless.string(meta["pc_device_name"]))
    }

    /// Official backup-msg flow: CMD 631 (session) → build the encrypted file → CMD 630 (metadata) → chunked upload →
    /// CMD 633 (tell the phone). Replaces the backup already on the server. `progress` gets 0...1 and a status line.
    func createPCBackup(progress: @escaping @MainActor (Double, String) -> Void) async throws -> PCBackupSummary {
        guard let store = sqliteStore, let myUid = profile?.userId, !myUid.isEmpty else { throw PCBackupError.notConnected }
        guard let wasm = AsarWasmReader.loadBackupWasm() else { throw PCBackupError.wasmMissing }

        progress(0, "Đang chuẩn bị…")
        guard let created = await backupRequest(BackupCmd.createSession) else { throw PCBackupError.notConnected }
        let (code, session) = created
        let bkid = JSONLossless.string(session["bkid"])
        let serverNonce = JSONLossless.string(session["server_nonce"])
        guard code == 0, (JSONLossless.int64(session["err"]) ?? 0) == 0, !bkid.isEmpty, !serverNonce.isEmpty else {
            throw PCBackupError.server(step: "631", code: code != 0 ? code : (JSONLossless.int64(session["err"]) ?? -1))
        }
        let clientSalt = ZaloPCBackup.makeClientSalt()

        let crypto = try JSRuntime(name: "zproto-backup")
        try await crypto.loadModule("zalo-zproto-backup.js")
        _ = try await crypto.callAsync("ZaloZprotoBackup.init", [.bytes(wasm)])
        _ = try await crypto.callAsync("ZaloZprotoBackup.start", [
            .bytes(Data(base64Encoded: serverNonce) ?? Data()),
            .bytes(Data(base64Encoded: clientSalt) ?? Data()),
            .bytes(Data(ZaloPCBackup.sessionKey)),
        ])

        let fileURL = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-pc-backup-\(UUID().uuidString).bin")
        defer { try? FileManager.default.removeItem(at: fileURL) }
        FileManager.default.createFile(atPath: fileURL.path, contents: nil)
        let handle = try FileHandle(forWritingTo: fileURL)

        // Partitions: every conversation Zalo has a global id for (official `dropUnnoisableScopes`).
        let myGlobal = await sessionClient.encryptGlobalIds([myUid])[myUid] ?? cachedFriendGlobalIds[myUid] ?? ""
        let convs = conversations.filter { $0.id != selfConversationId }
        let missingUsers = convs.filter { !$0.isGroup && cachedFriendGlobalIds[$0.id] == nil }.map(\.id)
        var userGlobals = cachedFriendGlobalIds
        if !missingUsers.isEmpty { userGlobals.merge(await sessionClient.encryptGlobalIds(missingUsers)) { _, new in new } }

        var summary = PCBackupSummary(conversations: 0, messages: 0, sizeBytes: 0, skippedConversations: 0)
        var originalSize = 0
        for (index, conv) in convs.enumerated() {
            progress(0.9 * Double(index) / Double(max(1, convs.count)), "Đang tạo bản sao lưu…")
            let partitionGlobal = conv.isGroup
                ? JSONLossless.string(cachedGroupDetails[ZaloWireParser.cleanGroupId(conv.id)]?["globalId"])
                : (userGlobals[conv.id] ?? "")
            guard !partitionGlobal.isEmpty else { summary.skippedConversations += 1; continue }
            let partition = ZaloPhoneSync.partitionName(globalId: partitionGlobal, isGroup: conv.isGroup)

            let history = try await Self.loadFullHistory(store: store, convId: conv.id)
            guard !history.isEmpty else { continue }
            var senders: [String: String] = [:]
            for m in history {
                let uid = m.isMine ? myUid : m.senderId
                if !m.id.isEmpty { senders[m.id] = uid }
                if !m.clientId.isEmpty { senders[m.clientId] = uid }
            }
            let quotedSender: (ChatMessage.Quote) -> String? = { q in senders[q.msgId] ?? senders[q.cliMsgId] }
            let wanted = Set(history.flatMap { ZaloPCBackup.referencedUids($0, quotedSender: quotedSender) })
                .subtracting([myUid, "", "0", "-1"]).filter { userGlobals[$0] == nil }
            if !wanted.isEmpty { userGlobals.merge(await sessionClient.encryptGlobalIds(Array(wanted))) { _, new in new } }
            let ids = ZaloPCBackup.IdMap(myUid: myUid, myGlobalId: myGlobal, users: userGlobals)

            let items = history.compactMap { ZaloPCBackup.crossMessage($0, ids: ids, quotedSender: quotedSender) }
            guard !items.isEmpty else { continue }
            for start in stride(from: 0, to: items.count, by: ZaloPCBackup.messagesPerBlock) {
                let block = Array(items[start..<min(start + ZaloPCBackup.messagesPerBlock, items.count)])
                let chunk = ZaloPCBackup.syncChunk(partitionId: partition, messages: block)
                originalSize += chunk.count
                let sealed = try await crypto.callAsync("ZaloZprotoBackup.encrypt", [.bytes(ZaloPCBackup.zstdFrame(chunk))])
                guard let bytes = sealed.dataValue else { throw PCBackupError.server(step: "encrypt", code: -1) }
                try handle.write(contentsOf: ZaloPCBackup.record(bytes))
            }
            summary.conversations += 1
            summary.messages += items.count
        }
        try handle.close()
        _ = try? await crypto.callAsync("ZaloZprotoBackup.end")
        guard summary.messages > 0 else { throw PCBackupError.empty }

        let fileSize = Int((try FileManager.default.attributesOfItem(atPath: fileURL.path)[.size] as? NSNumber)?.intValue ?? 0)
        summary.sizeBytes = Int64(fileSize)
        let metadata: [String: Any] = [
            "pc_device_name": ProcessInfo.processInfo.hostName,
            "min_msg_ts": 0,
            "size": fileSize,
            "original_size": originalSize,
            "msg_count": summary.messages,
            "thread_count": summary.conversations,
            "crypto_version": ZaloPCBackup.cryptoVersion,
            "db_format_version": ZaloPCBackup.dbFormatVersion,
            "checksum": try ZaloPCBackup.sha256Hex(fileAt: fileURL),
            "bkid": bkid,
            "client_salt": clientSalt,
        ]
        guard let initReply = await backupRequest(BackupCmd.initSession, metadata) else { throw PCBackupError.notConnected }
        let (initCode, initData) = initReply
        guard initCode == 0, (JSONLossless.int64(initData["err"]) ?? 0) == 0 else {
            throw PCBackupError.server(step: "630", code: initCode != 0 ? initCode : (JSONLossless.int64(initData["err"]) ?? -1))
        }

        try await uploadPCBackup(fileURL: fileURL, fileSize: fileSize, bkid: bkid) { done in
            progress(0.9 + 0.1 * done, "Đang tải bản sao lưu lên…")
        }
        guard let signalReply = await backupRequest(BackupCmd.signalRestore) else { throw PCBackupError.notConnected }
        let (signalCode, signalData) = signalReply
        guard signalCode == 0, (JSONLossless.int64(signalData["err"]) ?? 0) == 0 else {
            throw PCBackupError.server(step: "633", code: signalCode != 0 ? signalCode : (JSONLossless.int64(signalData["err"]) ?? -1))
        }
        EngineLog.shared.write("pc-backup: done threads=\(summary.conversations) msgs=\(summary.messages) bytes=\(fileSize) skipped=\(summary.skippedConversations)")
        progress(1, "Đã tạo bản sao lưu")
        return summary
    }

    /// Every stored message of a conversation, oldest first. The store caps a page below any `limit` it is asked for, so only
    /// an empty page is the end.
    /// shortcut: more messages in one millisecond than a page holds are cut to that page; page by (time, id) if that ever happens.
    static func loadFullHistory(store: ZaloSQLiteStore, convId: String) async throws -> [ChatMessage] {
        var out: [ChatMessage] = []
        var seen = Set<String>()
        var before = Int64.max
        while true {
            let page = try await store.decodedMessages(convId: convId, beforeTsMs: before, limit: 500)
            guard let oldest = page.map({ Int64(($0.message.date.timeIntervalSince1970 * 1000).rounded()) }).min() else { break }
            let known = seen.count
            for row in page where seen.insert(row.rowId).inserted { out.append(row.message) }
            // Once more from the oldest millisecond, which the page may have cut; then past it.
            before = seen.count > known ? oldest + 1 : min(oldest, before - 1)
        }
        return out.sorted { $0.date < $1.date }
    }

    /// Official `uploadBackupChunked`: 3 MiB chunks, 1-based ids, retry on server errors 112 / 220 and network failures.
    private func uploadPCBackup(fileURL: URL, fileSize: Int, bkid: String, progress: @escaping @MainActor (Double) -> Void) async throws {
        guard let key = await sessionClient.secretKey else { throw PCBackupError.notConnected }
        let domain = await sessionClient.domains.candidates(for: ZaloPCBackup.serviceKey).first ?? ZaloPCBackup.defaultDomain
        guard let url = URL(string: "\(domain)/api/backuppc2mb/upload?zpw_ver=\(ZaloDomains.zpwVer)&zpw_type=\(ZaloDomains.zpwType)") else {
            throw PCBackupError.notConnected
        }
        let handle = try FileHandle(forReadingFrom: fileURL)
        defer { try? handle.close() }
        let total = max(1, (fileSize + ZaloPCBackup.chunkSize - 1) / ZaloPCBackup.chunkSize)
        for chunkId in 1...total {
            try handle.seek(toOffset: UInt64((chunkId - 1) * ZaloPCBackup.chunkSize))
            let chunk = try handle.read(upToCount: ZaloPCBackup.chunkSize) ?? Data()
            let param = try ZaloCrypto.encodeAES(
                key: key, plaintext: ZaloPCBackup.chunkParam(bkid: bkid, chunkId: chunkId, totalChunks: total, fileSize: fileSize))
            var lastCode: Int64 = -1
            for attempt in 0..<4 {
                if attempt > 0 { try await Task.sleep(for: .seconds(attempt == 1 ? 1 : 10)) }
                let boundary = "----WebKitFormBoundary" + UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(16)
                let body = ZaloPCBackup.multipartBody(boundary: boundary, param: param, chunk: chunk)
                guard let response = try? await sessionClient.rawRequest(
                    method: "POST", url: url, body: body, contentType: "multipart/form-data; boundary=\(boundary)", timeout: 60),
                      response.0 == 200, let json = JSONLossless.parseObject(response.1) else { lastCode = -1; continue }
                let answer = ZaloSessionClient.unwrapDecryptedResponse(json, key: key)
                lastCode = JSONLossless.int64(answer["error_code"]) ?? -1
                if lastCode == 0 { break }
                if lastCode != 112 && lastCode != 220 { throw PCBackupError.upload(code: lastCode) }
            }
            guard lastCode == 0 else { throw PCBackupError.upload(code: lastCode) }
            progress(Double(chunkId) / Double(total))
        }
    }
}
