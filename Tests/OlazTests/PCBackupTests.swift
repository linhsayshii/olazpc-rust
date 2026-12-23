import Foundation
import Testing
@testable import Olaz

/// "Sao lưu tin nhắn từ máy tính": the Sync2 backup file pieces (official shared-worker `BackupWorker`).
@Suite struct PCBackupTests {
    private let ids = ZaloPCBackup.IdMap(myUid: "100", myGlobalId: "G_ME", users: ["200": "G_PEER", "300": "G_OTHER"])

    private func message(_ id: String, sender: String = "200", mine: Bool = false, kind: ChatMessage.Kind = .text,
                         text: String = "Xin chào", status: ChatMessage.Status = .sent, e2ee: Bool = false) -> ChatMessage {
        ChatMessage(id: id, conversationId: "g900", senderId: sender, senderName: "An", senderAvatar: nil, isMine: mine,
                    kind: kind, text: text, date: Date(timeIntervalSince1970: 1_760_000_000), status: status, quote: nil,
                    reactions: [], isE2EE: e2ee, clientId: "55")
    }

    @Test func messagesRoundTripThroughTheSync2Parser() throws {
        var text = message("7001")
        text.mentions = [Mention(uid: "300", pos: 0, len: 3), Mention(uid: "", pos: 4, len: 4, isAll: true)]
        text.quote = .init(senderName: "Bạn", text: "trước đó", msgId: "6999", cliMsgId: "44")
        let photo = message("7002", mine: true, kind: .photo(url: URL(string: "https://photo.zdn.vn/a.jpg"), width: 1200, height: 900),
                            text: "")
        let senders = ["6999": "100"]
        let items = [text, photo].compactMap { ZaloPCBackup.crossMessage($0, ids: ids, quotedSender: { senders[$0.msgId] }) }
        #expect(items.count == 2)

        let chunk = ZaloPCBackup.syncChunk(partitionId: "group/G_GROUP", messages: items)
        let parts = ZaloSyncProtobufParser.parseSyncChunk(chunk)
        let part = try #require(parts.first)
        #expect(part.id == "group/G_GROUP")
        #expect(part.messages.count == 2)

        let first = part.messages[0]
        #expect(first.senderId == "G_PEER")
        #expect(first.globalId == "7001")
        #expect(first.clientId == 55)
        #expect(first.msgType == 0)
        #expect(first.timestamp == 1_760_000_000_000)
        #expect(first.content == "Xin chào")
        #expect(first.metaData?.mentions.map(\.uid) == ["G_OTHER", "-1"])
        #expect(first.metaData?.mentions.last?.type == 1)
        #expect(first.metaData?.quote?.ownerId == "G_ME")
        #expect(first.metaData?.quote?.globalMsgId == "6999")

        let second = part.messages[1]
        #expect(second.senderId == "G_ME")
        #expect(second.msgType == 3)
        let attach = try #require(second.metaData?.attaches.first)
        #expect(attach.href == "https://photo.zdn.vn/a.jpg")
        #expect(attach.params.contains("\"width\":1200"))
    }

    @Test func leavesOutWhatTheBackupCannotCarry() {
        let none: (ChatMessage.Quote) -> String? = { _ in nil }
        #expect(ZaloPCBackup.crossMessage(message("7001", status: .failed), ids: ids, quotedSender: none) == nil)
        #expect(ZaloPCBackup.crossMessage(message("7001", e2ee: true), ids: ids, quotedSender: none) == nil)
        #expect(ZaloPCBackup.crossMessage(message("c-pending"), ids: ids, quotedSender: none) == nil)
        // A sender with no global id is dropped, as the official transform does.
        #expect(ZaloPCBackup.crossMessage(message("7001", sender: "999"), ids: ids, quotedSender: none) == nil)
        #expect(ZaloPCBackup.crossMessage(message("7001", kind: .system), ids: ids, quotedSender: none) == nil)
        let sticker = ZaloPCBackup.crossMessage(
            message("7003", kind: .sticker(url: URL(string: "https://api.zaloapp.com/api/emoticon/sticker/webpc?eid=34840&size=130"))),
            ids: ids, quotedSender: none)
        #expect(sticker?.msgType == 10)
        #expect(sticker?.attaches.first?.id == 34840)
    }

    @Test func zstdFrameOfStoredBlocks() {
        let small = ZaloPCBackup.zstdFrame(Data("abc".utf8))
        #expect(Array(small.prefix(5)) == [0x28, 0xB5, 0x2F, 0xFD, 0xE0])
        #expect(Array(small[5..<13]) == [3, 0, 0, 0, 0, 0, 0, 0])
        // Block header: last = 1, raw, size 3 → (3 << 3) | 1 = 25.
        #expect(Array(small[13..<16]) == [25, 0, 0])
        #expect(small.suffix(3) == Data("abc".utf8))

        let big = Data(repeating: 7, count: 300_000)
        let frame = ZaloPCBackup.zstdFrame(big)
        #expect(frame.count == 13 + 3 * 3 + big.count)   // three blocks: 128 KiB, 128 KiB, the rest
        if ZstdDecompressor.availableBackend() != nil {
            #expect(ZstdDecompressor.decompressZstd(frame) == big)
        }
    }

    @Test func recordsKeysAndUploadParams() throws {
        #expect(Array(ZaloPCBackup.record(Data([9, 9]))) == [2, 0, 0, 0, 9, 9])
        #expect(ZaloPCBackup.sessionKey.count == 64)
        #expect(ZaloPCBackup.sessionKey.first == 122)   // 151 ^ 237
        #expect(Data(base64Encoded: ZaloPCBackup.makeClientSalt())?.count == 32)

        let param = ZaloPCBackup.chunkParam(bkid: "bk1", chunkId: 2, totalChunks: 2, fileSize: 10)
        let outer = try #require(JSONLossless.parseObject(string: param))
        #expect(outer["bkid"] as? String == "bk1")
        let batch = try #require(JSONLossless.parseObject(string: outer["batch_data"] as? String ?? ""))
        #expect(JSONLossless.int64(batch["last"]) == 1)
        #expect(JSONLossless.int64(batch["chunk_id"]) == 2)
        #expect(JSONLossless.int64(batch["total_chunk"]) == 2)
        #expect(JSONLossless.int64(batch["size"]) == 10)

        let body = String(decoding: ZaloPCBackup.multipartBody(boundary: "B", param: "P", chunk: Data("x".utf8)), as: UTF8.self)
        #expect(body.contains("name=\"param\"\r\n\r\nP\r\n"))
        #expect(body.contains("name=\"file_data\"; filename=\"backup_chunk\""))
        #expect(body.hasSuffix("x\r\n--B--\r\n"))
    }

    /// The store hands out at most 500 messages a page; the backup used to end after the first one.
    @Test func readsTheWholeHistory() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-pcbackup-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = try ZaloSQLiteStore(path: dir.appendingPathComponent("history.sqlite3").path)
        // Three messages a millisecond, so pages end in the middle of one.
        let ids = (0..<1201).map { String(700_000 + $0) }
        let rows = try ids.enumerated().map { index, id in
            var m = message(id)
            m.clientId = "9\(id)"
            m.date = Date(timeIntervalSince1970: (1_760_000_000_000 + Double(index / 3)) / 1000)
            return try #require(ZaloWireParser.encodeChatMessage(m, clientId: m.clientId))
        }
        try await store.saveMessages(rows, skipTwinChecks: true)
        let history = try await ZaloEngine.loadFullHistory(store: store, convId: "g900")
        #expect(history.count == ids.count)
        #expect(Set(history.map(\.id)) == Set(ids))
        let oldest = try #require(history.first)
        #expect(ids.prefix(3).contains(oldest.id))
    }

    @Test func sha256OfTheFile() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-pcbackup-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: url) }
        try Data("abc".utf8).write(to: url)
        #expect(try ZaloPCBackup.sha256Hex(fileAt: url) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    }

    /// Runs only where the official Zalo PC is installed (the WASM is read from its app.asar).
    @Test func backupWasmEncryptsAndDecryptsInJavaScriptCore() async throws {
        guard let wasm = AsarWasmReader.loadBackupWasm() else { return }
        let rt = try JSRuntime(name: "zproto-backup-test")
        try await rt.loadModule("zalo-zproto-backup.js")
        _ = try await rt.callAsync("ZaloZprotoBackup.init", [.bytes(wasm)])
        _ = try await rt.callAsync("ZaloZprotoBackup.start", [
            .bytes(Data(repeating: 1, count: 32)), .bytes(Data(repeating: 2, count: 32)), .bytes(Data(ZaloPCBackup.sessionKey)),
        ])
        let plain = ZaloPCBackup.zstdFrame(Data("Sao lưu".utf8))
        let sealed = try #require(try await rt.callAsync("ZaloZprotoBackup.encrypt", [.bytes(plain)]).dataValue)
        #expect(sealed != plain)
        let opened = try await rt.callAsync("ZaloZprotoBackup.decrypt", [.bytes(sealed)]).dataValue
        #expect(opened == plain)
        _ = try await rt.callAsync("ZaloZprotoBackup.end")
    }
}
