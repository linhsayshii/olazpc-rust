import Foundation
import os
import Testing
@testable import Olaz

@Suite struct SQLiteAndEngineSearchTests {
    private func storedText(
        id: String,
        convId: String,
        clientId: String = "",
        text: String,
        tsMs: Int64,
        status: String = "sent",
        kindTag: String = "text",
        rawDict: [String: Any]? = nil
    ) throws -> StoredMessage {
        let canonical: [String: Any] = rawDict ?? [
            "id": id,
            "clientId": clientId,
            "conversationId": convId,
            "senderId": "u1",
            "senderName": "An",
            "senderAvatar": "",
            "isMine": false,
            "kind": ["type": kindTag == "recalled" ? "recalled" : "text"],
            "text": text,
            "date": tsMs,
            "status": status,
            "reactions": [] as [[String: Any]],
            "isE2EE": status == "e2ee_locked",
            "mentions": [] as [[String: Any]],
            "buttons": [] as [[String: Any]],
            "stickers": false,
            "menu": [:] as [String: Any]
        ]
        let rawData = try JSONSerialization.data(withJSONObject: canonical, options: [])
        return StoredMessage(
            id: id,
            convId: convId,
            clientId: clientId,
            senderId: "u1",
            senderName: "An",
            senderAvatar: "",
            isMine: false,
            text: text,
            kindTag: kindTag,
            tsMs: tsMs,
            status: status,
            rawJSONData: rawData
        )
    }

    @Test func sqliteSearchEscapesWildcardsIsCaseInsensitiveScopedAndOrdered() async throws {
        let dbDir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-sqlite-search-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dbDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dbDir) }
        let store = try ZaloSQLiteStore(path: dbDir.appendingPathComponent("history.sqlite3").path)
        try await store.saveMessages([
            try storedText(id: "m1", convId: "c1", text: "Hello World", tsMs: 1000),
            try storedText(id: "m2", convId: "c1", text: "Đà Nẵng cuối tuần", tsMs: 2000),
            try storedText(id: "m3", convId: "c1", text: "Discount 50% today", tsMs: 3000),
            try storedText(id: "m4", convId: "c1", text: "Discount 500 today", tsMs: 3100),
            try storedText(id: "m5", convId: "c1", text: "file_name_v1 and path\\to\\doc", tsMs: 4000),
            try storedText(id: "m6", convId: "c1", text: "fileXnameXv1", tsMs: 4100),
            try storedText(id: "m7", convId: "c1", text: "", tsMs: 5000, kindTag: "link", rawDict: [
                "id": "m7", "conversationId": "c1", "senderId": "u1", "senderName": "An",
                "isMine": false, "text": "Example", "date": 5000, "status": "sent",
                "kind": ["type": "link", "title": "Example", "url": "https://example.com", "description": "Special Caption Body"]
            ]),
            try storedText(id: "m8", convId: "c1", text: "HELLO again", tsMs: 6000),
            try storedText(id: "m9", convId: "c1", text: "hello recalled", tsMs: 7000, kindTag: "recalled"),
            try storedText(id: "m10", convId: "c1", text: "hello locked", tsMs: 8000, status: "e2ee_locked", kindTag: "placeholder"),
            try storedText(id: "other", convId: "c2", text: "hello from other conv", tsMs: 9000)
        ])

        // 1. Case-insensitive ASCII, newest-first, conversation-scoped, excludes recalled/e2ee_locked
        let helloMatches = try await store.searchMessages(conversationId: "c1", query: "hello", limit: 50)
        #expect(helloMatches.map(\.id) == ["m8", "m1"])

        // 2. Limit enforcement (newest-first preserved)
        let limited = try await store.searchMessages(conversationId: "c1", query: "hello", limit: 1)
        #expect(limited.map(\.id) == ["m8"])

        // 3. Case-insensitive Vietnamese Đ/đ
        let vnMatches = try await store.searchMessages(conversationId: "c1", query: "đà nẵng", limit: 50)
        #expect(vnMatches.map(\.id) == ["m2"])

        // 4. Escapes `%`, `_`, `\`
        let pctMatches = try await store.searchMessages(conversationId: "c1", query: "50%", limit: 50)
        #expect(pctMatches.map(\.id) == ["m3"])

        let underscoreMatches = try await store.searchMessages(conversationId: "c1", query: "file_name", limit: 50)
        #expect(underscoreMatches.map(\.id) == ["m5"])

        let slashMatches = try await store.searchMessages(conversationId: "c1", query: #"path\to"#, limit: 50)
        #expect(slashMatches.map(\.id) == ["m5"])

        // 5. Searches caption/description inside raw_json
        let captionMatches = try await store.searchMessages(conversationId: "c1", query: "caption body", limit: 50)
        #expect(captionMatches.map(\.id) == ["m7"])

        // 6. Searches oaMessage parts & handles malformed raw_json safely
        try await store.saveMessages([
            try storedText(id: "m11", convId: "c1", text: "", tsMs: 6500, kindTag: "oaMessage", rawDict: [
                "id": "m11", "conversationId": "c1", "senderId": "u1", "senderName": "OA",
                "isMine": false, "text": "", "date": 6500, "status": "sent",
                "kind": [
                    "type": "oaMessage",
                    "parts": [["header": true, "title": "Weekly Digest", "description": "Summary inside OA"]]
                ]
            ]),
            StoredMessage(
                id: "m12",
                convId: "c1",
                clientId: "",
                senderId: "u1",
                senderName: "An",
                senderAvatar: "",
                isMine: false,
                text: "Fallback plain body",
                kindTag: "text",
                tsMs: 6600,
                status: "sent",
                rawJSONData: Data("not-valid-json".utf8)
            )
        ])
        let oaMatches = try await store.searchMessages(conversationId: "c1", query: "summary inside oa", limit: 50)
        #expect(oaMatches.map(\.id) == ["m11"])
        let malformedMatches = try await store.searchMessages(conversationId: "c1", query: "fallback plain", limit: 50)
        #expect(malformedMatches.map(\.id) == ["m12"])

        // 7. Blank query returns empty
        #expect((try await store.searchMessages(conversationId: "c1", query: "   ", limit: 50)).isEmpty)
        #expect((try await store.searchMessages(conversationId: "c1", query: "hello", limit: 0)).isEmpty)
    }

    @Test func messageMatchesSearchQueryHandlesAllSupportedKinds() {
        func msg(kind: ChatMessage.Kind, text: String = "", isE2EE: Bool = false) -> ChatMessage {
            ChatMessage(
                id: "1",
                conversationId: "c1",
                senderId: "u1",
                senderName: "An",
                senderAvatar: nil,
                isMine: false,
                kind: kind,
                text: text,
                date: Date(),
                status: .sent,
                quote: nil,
                reactions: [],
                isE2EE: isE2EE,
                mentions: [],
                cardButtons: [],
                suggestsStickers: false
            )
        }

        #expect(ZaloEngine.messageMatchesSearchQuery(msg(kind: .text, text: "Họp nhóm 15h"), query: "họp nhóm"))
        #expect(ZaloEngine.messageMatchesSearchQuery(msg(kind: .file(name: "BaoCao_Q4.pdf", size: 1024, url: nil)), query: "baocao_q4"))
        #expect(ZaloEngine.messageMatchesSearchQuery(msg(kind: .link(title: "Docs", url: nil, thumbnail: nil, description: "API Reference", source: "")), query: "reference"))
        #expect(ZaloEngine.messageMatchesSearchQuery(msg(kind: .location(.init(title: "Cafe", address: "Nguyễn Huệ", coordinate: nil, thumbnail: nil))), query: "nguyễn huệ"))
        #expect(ZaloEngine.messageMatchesSearchQuery(msg(kind: .poll(.init(question: "Ăn trưa đâu?", header: "", anonymous: false, pollId: "p1", conversationId: "c1"))), query: "ăn trưa"))
        #expect(!ZaloEngine.messageMatchesSearchQuery(msg(kind: .recalled, text: "Họp nhóm"), query: "họp"))
        #expect(!ZaloEngine.messageMatchesSearchQuery(msg(kind: .placeholder(symbol: "lock.fill", text: "locked"), text: "Tin nhắn mã hóa", isE2EE: true), query: "mã hóa"))
    }

    @MainActor
    @Test func engineSearchCombinesMemoryAndSQLiteDedupesAndLoadsOlderTargets() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-search-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let engine = ZaloEngine(dataDirectory: root, useKeychain: false)
        let store = try ZaloSQLiteStore(path: root.appendingPathComponent("history.sqlite3").path)
        engine.sqliteStore = store

        // Seed 60 messages in SQLite so older hits (ts 1000..3000) are not in the newest 10 loaded in memory.
        var batch: [StoredMessage] = []
        for i in 1...60 {
            let ts = Int64(i * 1000)
            let body = (i == 5 || i == 58) ? "Release target #\(i)" : "Chatter #\(i)"
            batch.append(try storedText(id: "srv_\(i)", convId: "u9", clientId: "cli_\(i)", text: body, tsMs: ts))
        }
        try await store.saveMessages(batch)

        // Load only the newest 5 messages into memory (56..60), plus one unsaved/optimistic match in memory.
        let recent = try await store.messages(convId: "u9", limit: 5).compactMap { ZaloWireParser.decodeStoredMessage($0) }
        var mem = recent
        // Also simulate a message in memory whose ID matches `cli_58` (clientId dedup check!) or `srv_58`
        mem.append(ChatMessage(
            id: "cli_99",
            conversationId: "u9",
            senderId: "me",
            senderName: "Bạn",
            senderAvatar: nil,
            isMine: true,
            kind: .text,
            text: "Release target optimistic",
            date: Date(timeIntervalSince1970: 70),
            status: .sending,
            quote: nil,
            reactions: [],
            isE2EE: false,
            mentions: [],
            cardButtons: [],
            suggestsStickers: false
        ))
        engine.messages["u9"] = mem

        let results = await engine.searchMessages(in: "u9", query: "release target", limit: 50)
        // Expected newest-first: cli_99 (ts 70s), srv_58 (ts 58s), srv_5 (ts 5s)
        #expect(results.map(\.id) == ["cli_99", "srv_58", "srv_5"])

        // Also test clientId dedup when memory has `cli_58` instead of `srv_58`
        var memWithCli = mem.filter { $0.id != "srv_58" }
        memWithCli.append(ChatMessage(
            id: "cli_58",
            conversationId: "u9",
            senderId: "me",
            senderName: "Bạn",
            senderAvatar: nil,
            isMine: true,
            kind: .text,
            text: "Release target #58",
            date: Date(timeIntervalSince1970: 58),
            status: .sent,
            quote: nil,
            reactions: [],
            isE2EE: false,
            mentions: [],
            cardButtons: [],
            suggestsStickers: false
        ))
        engine.messages["u9"] = memWithCli
        let deduped = await engine.searchMessages(in: "u9", query: "release target", limit: 50)
        #expect(deduped.map(\.id) == ["cli_99", "cli_58", "srv_5"])

        // Reset memory to newest 5 (`srv_56`..`srv_60`) and ensure older `srv_5` is loaded on jump!
        engine.messages["u9"] = recent
        #expect(engine.messages["u9"]?.contains(where: { $0.id == "srv_5" }) == false)
        let olderMatch = try #require(results.last(where: { $0.id == "srv_5" }))
        let loaded = await engine.ensureMessageLoaded(olderMatch, in: "u9")
        #expect(loaded == true)
        #expect(engine.messages["u9"]?.contains(where: { $0.id == "srv_5" }) == true)
        // Surrounding context earlier than srv_5 (`srv_1`..`srv_4`) and up to newest (`srv_60`) are present
        #expect(engine.messages["u9"]?.contains(where: { $0.id == "srv_1" }) == true)
        #expect(engine.messages["u9"]?.contains(where: { $0.id == "srv_60" }) == true)
    }

    @MainActor
    @Test func engineGroupKickSelfGuardAndMemberIdExtraction() async {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-grpguard-test-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let engine = ZaloEngine(dataDirectory: root, useKeychain: false)
        // Inject cached group details & verify member extraction
        engine.cachedGroupDetails["777"] = [
            "memVerList": ["100_0", "200_1", "300_2"]
        ]
        #expect(engine.groupMemberIds(in: "g777") == ["100", "200", "300"])

        // Attempting to kick empty/invalid group or member returns false cleanly
        #expect(await engine.kickMember("", from: "g777") == false)
        #expect(await engine.kickMember("200", from: "") == false)
        #expect(await engine.renameGroup("g777", to: "   ") == false)
        #expect(await engine.inviteMembers([], to: "g777") == false)
        #expect(await engine.leaveGroup("") == false)
    }
}
