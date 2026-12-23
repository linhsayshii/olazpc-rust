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

    /// The fields of a protobuf message: varints as numbers, the rest as bytes.
    private struct Fields {
        private(set) var numbers: [Int: UInt64] = [:]
        private(set) var parts: [Int: [Data]] = [:]

        init(_ data: Data) throws {
            var bytes = [UInt8](data)[...]
            func varint() throws -> UInt64 {
                var value: UInt64 = 0
                for shift in stride(from: UInt64(0), to: 64, by: 7) {
                    let next = bytes.popFirst()
                    let byte = try #require(next)
                    value |= UInt64(byte & 0x7F) << shift
                    if byte < 0x80 { break }
                }
                return value
            }
            while !bytes.isEmpty {
                let tag = try varint()
                if tag & 7 == 0 {
                    numbers[Int(tag >> 3)] = try varint()
                } else {
                    try #require(tag & 7 == 2)
                    let length = Int(try varint())
                    try #require(length <= bytes.count)
                    parts[Int(tag >> 3), default: []].append(Data(bytes.prefix(length)))
                    bytes.removeFirst(length)
                }
            }
        }

        func text(_ field: Int) -> String? { parts[field]?.first.map { String(decoding: $0, as: UTF8.self) } }
        func messages(_ field: Int) throws -> [Fields] { try (parts[field] ?? []).map(Fields.init) }
    }

    /// `proto.Sync2.Message.SyncChunk`, as the phone reads it.
    @Test func messagesAreWrittenAsSync2() throws {
        var text = message("7001")
        text.mentions = [Mention(uid: "300", pos: 0, len: 3), Mention(uid: "", pos: 4, len: 4, isAll: true)]
        text.quote = .init(senderName: "Bạn", text: "trước đó", msgId: "6999", cliMsgId: "44")
        let photo = message("7002", mine: true, kind: .photo(url: URL(string: "https://photo.zdn.vn/a.jpg"), width: 1200, height: 900),
                            text: "")
        let senders = ["6999": "100"]
        let items = [text, photo].compactMap { ZaloPCBackup.crossMessage($0, ids: ids, quotedSender: { senders[$0.msgId] }) }
        #expect(items.count == 2)

        let chunk = try Fields(ZaloPCBackup.syncChunk(partitionId: "group/G_GROUP", messages: items))
        let part = try #require(try chunk.messages(2).first)
        #expect(part.text(1) == "group/G_GROUP")
        let written = try part.messages(2)
        #expect(written.count == 2)

        let first = written[0]
        #expect(first.text(1) == "G_PEER")
        #expect(first.numbers[6] == 7001)
        #expect(first.numbers[2] == 55)
        #expect(first.numbers[4] == nil)   // text is type 0
        #expect(first.numbers[5] == 1_760_000_000_000)
        #expect(first.text(7) == "Xin chào")
        let meta = try #require(try first.messages(8).first)
        let mentions = try meta.messages(2)
        #expect(mentions.map { $0.text(1) } == ["G_OTHER", "-1"])
        #expect(mentions.last?.numbers[4] == 1)
        let quote = try #require(try meta.messages(4).first)
        #expect(quote.text(2) == "G_ME")
        #expect(quote.numbers[6] == 6999)

        let second = written[1]
        #expect(second.text(1) == "G_ME")
        #expect(second.numbers[4] == 3)
        let attach = try #require(try second.messages(8).first?.messages(1).first)
        #expect(attach.text(6) == "https://photo.zdn.vn/a.jpg")
        #expect(attach.text(4)?.contains("\"width\":1200") == true)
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
