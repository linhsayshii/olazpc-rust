import Compression
import CryptoKit
import Foundation
import os
import Testing
@testable import Olaz

@Suite struct NativeCryptoTests {
    @Test func signKeyDeterminismAndSorting() {
        let p1 = ["b": "2", "a": "1", "imei": "abc"]
        let p2 = ["imei": "abc", "a": "1", "b": "2"]
        let k1 = ZaloCrypto.signKey(tag: "reqqr", params: p1)
        let k2 = ZaloCrypto.signKey(tag: "reqqr", params: p2)
        #expect(k1 == k2)
        #expect(k1.count == 32)
        // MD5("zsecure" + "reqqr" + "1" + "2" + "abc")
        #expect(k1 == ZaloCrypto.md5Hex("zsecurereqqr12abc"))
    }

    @Test func paramCipherAndAESCBCRoundTrip() throws {
        let imei = ZaloSessionClient.generateIMEI()
        #expect(imei.count == 69)
        let cipher = try ZaloCrypto.ParamCipher(apiType: "30", imei: imei, firstLaunchTimeMs: 1_700_000_000_000)
        let signed = try cipher.buildSignedParams(
            apiType: "30",
            clientVersion: ZaloDomains.zpwVer,
            payload: ["imei": imei, "computer_name": "Mac", "language": "vi"],
            tag: "getlogininfo"
        )
        #expect(signed["zcid"] != nil)
        #expect(signed["zcid_ext"] != nil)
        #expect(signed["enc_ver"] == "v2")
        #expect(signed["params"] != nil)
        #expect(signed["signkey"] == ZaloCrypto.signKey(tag: "getlogininfo", params: signed.filter { $0.key != "signkey" }))

        let rawKey = Data(repeating: 0x42, count: 16)
        let encrypted = try ZaloCrypto.encodeAES(key: rawKey, plaintext: "{\"ok\":true,\"id\":123}")
        let decrypted = try ZaloCrypto.decodeAES(key: rawKey, base64: encrypted)
        #expect(decrypted == "{\"ok\":true,\"id\":123}")
    }

    @Test func parseSecretKeyAndLiveVectorShape() throws {
        let raw16 = Data("0123456789abcdef".utf8)
        let parsedUTF8 = ZaloCrypto.parseSecretKey("0123456789abcdef")
        #expect(parsedUTF8 == raw16)

        let raw32 = Data((0..<32).map { UInt8($0) })
        let parsedB64 = ZaloCrypto.parseSecretKey(raw32.base64EncodedString())
        #expect(parsedB64 == raw32)
    }

    @Test func wsFrameAESGCMAndGzipDecryption() throws {
        let key = Data((0..<32).map { UInt8(($0 * 7) & 0xFF) })
        let iv = Data((0..<16).map { UInt8($0 + 1) })
        let aad = Data((0..<16).map { UInt8($0 + 17) })

        let jsonStr = #"{"error_code":0,"data":{"msgId":9876543210987654321}}"#
        let plainData = Data(jsonStr.utf8)

        // AES-GCM uncompressed encrypt=3 test (`gcmEncrypt16` already prepends `iv` + `aad`)
        let frame3 = try ZaloCrypto.gcmEncrypt16(key: key, plaintext: plainData, iv: iv, aad: aad)
        let b64Percent3 = frame3.base64EncodedString().addingPercentEncoding(withAllowedCharacters: .alphanumerics)!
        let out3 = try ZaloCrypto.decryptWSFrame(cipherKey: key, encrypt: 3, dataField: b64Percent3)
        #expect(out3 == plainData)

        // Plain zlib encrypt=1 test
        let compressed = try zlibCompress(plainData)
        let out1 = try ZaloCrypto.decryptWSFrame(cipherKey: nil, encrypt: 1, dataField: compressed.base64EncodedString())
        #expect(out1 == plainData)

        // Compressed AES-GCM encrypt=2 test
        let frame2 = try ZaloCrypto.gcmEncrypt16(key: key, plaintext: compressed, iv: iv, aad: aad)
        let out2 = try ZaloCrypto.decryptWSFrame(cipherKey: key, encrypt: 2, dataField: frame2.base64EncodedString())
        #expect(out2 == plainData)
    }

    @Test func jsonLosslessPreserves64BitIntegers() {
        let raw = #"{"msgId":1731849600123456789,"cliMsgId":1731849600987654,"count":42}"#
        let parsed = JSONLossless.parseObject(Data(raw.utf8))
        #expect(JSONLossless.string(parsed?["msgId"]) == "1731849600123456789")
        #expect(JSONLossless.string(parsed?["cliMsgId"]) == "1731849600987654")
        #expect(JSONLossless.int64(parsed?["count"]) == 42)
    }

    @Test func qrPNGGenerationProducesValidPNGHeader() {
        let data = ZaloCrypto.generateQRPNG(payload: "https://zalo.me/qr/test")
        #expect(data != nil)
        #expect((data?.count ?? 0) > 100)
        #expect(data?.prefix(8) == Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]))
    }

    private func zlibCompress(_ source: Data) throws -> Data {
        var out = Data(count: max(64, source.count * 2))
        let count = source.withUnsafeBytes { srcPtr in
            out.withUnsafeMutableBytes { dstPtr in
                compression_encode_buffer(
                    dstPtr.bindMemory(to: UInt8.self).baseAddress!,
                    dstPtr.count,
                    srcPtr.bindMemory(to: UInt8.self).baseAddress!,
                    srcPtr.count,
                    nil,
                    COMPRESSION_ZLIB
                )
            }
        }
        guard count > 0 else { return source }
        return out.prefix(count)
    }
}

@Suite struct NativeDomainsAndWSTests {
    @Test func serviceCandidateFailoverAndWinnerPromotion() {
        #expect(ZaloDomains.zpwType == "23")
        #expect(ZaloDomains.userAgent == "ZaloPC-darwin-23v695")
        #expect(ZaloDomains.wsOrigin == "file://")

        var domains = ZaloDomains()
        let initial = domains.candidates(for: "chat")
        #expect(initial.first == "https://tt-chat3-wpa.api.zaloapp.com")
        #expect(domains.candidates(for: "group_board").first == "https://groupboard-wpa.api.zaloapp.com")
        #expect(initial.count >= 2)

        domains.rememberWinner(for: "chat", host: "https://tt-chat1-wpa.api.zaloapp.com")
        #expect(domains.candidates(for: "chat").first == "https://tt-chat1-wpa.api.zaloapp.com")

        var custom = ZaloDomains()
        custom.applyServerInfo([
            "zpw_service_map_v3": [
                "chat": ["https://custom-chat.api.zaloapp.com"]
            ],
            "zpw_ws": ["wss://ws1-msg.zaloapp.com"]
        ])
        #expect(custom.candidates(for: "chat").first == "https://custom-chat.api.zaloapp.com")
        #expect(custom.ws.first == "wss://ws1-msg.zaloapp.com")
    }

    @Test func isolatedDomainsOmitDefaultsAndFallbacks() throws {
        var nonIsolated = ZaloDomains()
        nonIsolated.serviceCandidates["profile"] = ["http://127.0.0.1:9999"]
        let full = nonIsolated.candidates(for: "profile")
        #expect(full.count > 1)
        #expect(full.first == "http://127.0.0.1:9999")
        #expect(full.contains(where: { $0.contains("zaloapp.com") }))

        var isolated = nonIsolated
        isolated.isolated = true
        #expect(isolated.candidates(for: "profile") == ["http://127.0.0.1:9999"])
        #expect(isolated.candidates(for: "chat").isEmpty)

        let nonIsolatedText = String(decoding: try JSONEncoder().encode(nonIsolated), as: UTF8.self)
        #expect(!nonIsolatedText.contains("\"isolated\""))
        let isolatedData = try JSONEncoder().encode(isolated)
        #expect(String(decoding: isolatedData, as: UTF8.self).contains("\"isolated\":true"))
        #expect(try JSONDecoder().decode(ZaloDomains.self, from: isolatedData).isolated)
    }

    @Test func wsQueuesFromAuthDedupsAndOrders() {
        let queues = ZaloWebSocket.queuesFromAuth([
            "data": [
                "ctrl_qCmds": [["cmd": 603, "subCmd": 1], ["cmd": 604, "subCmd": 0]],
                "qCmds": [["cmd": 510, "subCmd": 1], ["cmd": 510, "subCmd": 1], ["cmd": 511, "subCmd": 0]]
            ]
        ])
        #expect(queues.count == 4)
        #expect(queues.contains(ZaloWSQueue(cmd: 603, subCmd: 1)))
        #expect(queues.contains(ZaloWSQueue(cmd: 510, subCmd: 1)))
    }
}

@Suite struct NativeSQLiteAndWireTests {
    @Test func sqliteStoreConversationsMessagesMediaAndPrefs() async throws {
        let dbDir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-np-sqlite-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dbDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dbDir) }
        let store = try ZaloSQLiteStore(path: dbDir.appendingPathComponent("history.sqlite3").path)
        try await store.saveConversations([
            StoredConversation(id: "u1", isGroup: false, name: "An", avatar: "", pinned: false, members: 0, unread: 2, previewText: "Hi", previewTsMs: 1000, previewFromMe: false, updatedAtMs: 1000),
            StoredConversation(id: "g2", isGroup: true, name: "Team", avatar: "", pinned: true, members: 5, unread: 0, previewText: "Yo", previewTsMs: 500, previewFromMe: true, updatedAtMs: 500)
        ])
        let convs = try await store.loadConversations()
        #expect(convs.map(\.id) == ["g2", "u1"])

        let ev1 = ZaloWireParser.parseWireMessage([
            "msgId": "101", "cliMsgId": "c1", "uidFrom": "u1", "idTo": "me", "msgType": "webchat",
            "content": "Tin 1", "ts": 1000
        ], myUid: "me")
        let ev2 = ZaloWireParser.parseWireMessage([
            "msgId": "102", "cliMsgId": "c2", "uidFrom": "me", "idTo": "u1", "msgType": "chat.photo",
            "content": ["hd": "https://cdn.example/p.jpg", "title": "Anh"], "ts": 2000
        ], myUid: "me")
        let ev3 = ZaloWireParser.parseWireMessage([
            "msgId": "103", "cliMsgId": "c3", "uidFrom": "u1", "idTo": "me", "msgType": "chat.recommended",
            "content": ["action": "recommened.link", "href": "https://example.com", "title": "Example"], "ts": 3000
        ], myUid: "me")

        guard case .message(_, let s1) = ev1,
              case .message(_, let s2) = ev2,
              case .message(_, let s3) = ev3 else {
            Issue.record("Expected parsed messages")
            return
        }
        try await store.saveMessages([s1, s2, s3])

        let latestTwo = try await store.messages(convId: "u1", limit: 2)
        #expect(latestTwo.map(\.id) == ["102", "103"])

        let older = try await store.messages(convId: "u1", beforeTsMs: 2_000_000, limit: 5)
        #expect(older.map(\.id) == ["101"])

        let imgMedia = try await store.sharedMediaRaw(convId: "u1", kindTags: ["photo", "video"], afterCursor: nil, limit: 10)
        #expect(imgMedia.rows.count == 1)

        try await store.markRecalled(convId: "u1", id: "101")
        let recalled = try await store.message(convId: "u1", idOrClientId: "101")
        #expect(recalled?.kindTag == "recalled")

        try await store.deleteMessage(convId: "u1", id: "103")
        let remaining = try await store.messages(convId: "u1", limit: 10)
        #expect(remaining.map(\.id) == ["101", "102"])

        try await store.setPreferenceStrings(key: "pinnedIds", value: ["g2"])
        #expect(try await store.getPreferenceStrings(key: "pinnedIds") == ["g2"])
    }

    @Test func wireParserControlTypesAndRoundTrip() {
        let undo = ZaloWireParser.parseWireMessage([
            "msgType": "chat.undo", "uidFrom": "u9", "idTo": "me",
            "content": ["globalMsgId": "555", "cliMsgId": "c555"]
        ], myUid: "me")
        if case .undo(let conv, let mid, let cid) = undo {
            #expect(conv == "u9" && mid == "555" && cid == "c555")
        } else {
            Issue.record("Expected undo")
        }

        let reaction = ZaloWireParser.parseWireMessage([
            "msgType": "chat.reaction", "uidFrom": "u9", "idTo": "g123",
            "content": ["rType": 5, "rIcon": "/-heart", "rMsg": [["gMsgID": "777", "cMsgID": "c777"]]]
        ], myUid: "me", cmd: ZaloWebSocket.cmdPushMsgGroup)
        if case .reaction(let conv, let mid, _, _, let rType, _, _, _, _, _, _) = reaction {
            #expect(conv == "g123" && mid == "777" && rType == "5")
        } else {
            Issue.record("Expected reaction")
        }

        // Self-cloud push arriving over `cmdPushMsgGroup` must route to `selfConvId` (`9200101`), never `"g9200101"`.
        let selfCloudPush = ZaloWireParser.parseWireMessage([
            "msgId": "888", "cliMsgId": "c888", "uidFrom": "me", "idTo": "9200101",
            "msgType": "share.file", "content": ["title": "probe.txt", "href": "https://cdn.example/probe.txt"], "ts": 4000
        ], myUid: "me", cmd: ZaloWebSocket.cmdPushMsgGroup, selfConvId: "9200101")
        if case .message(let msg, _) = selfCloudPush {
            #expect(msg.conversationId == "9200101")
            #expect(msg.isMine)
        } else {
            Issue.record("Expected self-cloud message")
        }
    }

    @MainActor
    @Test func engineInitIsSideEffectFreeAndListOrderWorks() {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-engine-test-\(UUID())")
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        #expect(engine.phase == .starting)
        #expect(engine.conversations.isEmpty)
        #expect(engine.clientVersion == "695 (Native)")
        #expect(!engine.isInCall)

        let a = ZaloEngine.ConversationSummary(id: "u1", isGroup: false, name: "A", avatar: nil, pinned: false, members: 0, unread: 0,
                                               preview: .init(text: "hi", date: Date(timeIntervalSince1970: 200), fromMe: false))
        let b = ZaloEngine.ConversationSummary(id: "u2", isGroup: false, name: "B", avatar: nil, pinned: true, members: 0, unread: 0,
                                               preview: .init(text: "old", date: Date(timeIntervalSince1970: 100), fromMe: false))
        #expect(ZaloEngine.listOrder([a, b]).map(\.id) == ["u2", "u1"])

        // Verify `cachedActivityRanks` orders active un-previewed threads chronologically, and `rebuildConversationExtras` collapses strangers into `stranger_box`.
        engine.contacts.friendsLoaded = true
        engine.contacts.friends = [.init(id: "f1", name: "Friend 1", zaloName: "Friend 1", avatar: nil, lastActive: nil, online: false, section: "F", sortKey: "friend 1")]
        engine.cachedActivityRanks = ["s1": 900, "f1": 500, "s2": 300]
        engine.ensureKnownContactsInConversations()
        engine.rebuildConversationExtras()
        #expect(engine.conversationExtras.strangerFolderIds == ["s1", "s2"])
        #expect(engine.conversationExtras.listIds == [ConversationExtras.strangerBoxId, "f1"])
    }

    @Test func domainHealAndNestedStringDataDecryption() throws {
        var domains = ZaloDomains()
        domains.rememberWinner(for: "chat", host: "https://tt-chat3-wpa.chat.zalo.me")
        domains.rememberWinner(for: "group_board", host: "https://groupboard-wpa.api.zaloapp.com")
        domains.healFromVerified()
        #expect(domains.preferredHosts["chat"] == nil)
        #expect(domains.preferredHosts["group_board"] == "https://groupboard-wpa.api.zaloapp.com")

        let key = Data("0123456789abcdef".utf8)
        let inner = #"{"error_code":0,"data":"{\"groupMsgs\":[{\"msgId\":\"10\"}]}"}"#
        let enc = try ZaloCrypto.encodeAES(key: key, plaintext: inner)
        let unwrapped = ZaloSessionClient.unwrapDecryptedResponse(["error_code": 0, "data": enc], key: key)
        let dataDict = unwrapped["data"] as? [String: Any]
        let groupMsgs = dataDict?["groupMsgs"] as? [[String: Any]]
        #expect(groupMsgs?.count == 1)
    }

    @Test func wsExtractFileDoneControls() {
        let events = ZaloWebSocket.extractFileDoneEvents([
            "data": [
                "controls": [
                    ["content": ["act_type": "file_done", "data": ["fileId": "987654", "url": "https://cdn.example/f.pdf"]]]
                ]
            ]
        ])
        #expect(events.count == 1)
        #expect(events.first?.fileId == "987654")
        #expect(events.first?.url == "https://cdn.example/f.pdf")
    }

    @Test func extractBatchEventsCloudRoutingIntTypesContactCardsAndReactions() {
        // 1. 0->0 Cloud routing + integer msgTypes (text=1, sticker=5, undo=31)
        let events = ZaloWireParser.extractBatchEvents([
            "error_code": 0,
            "data": [
                [
                    "threadId": "thread_ignored",
                    "type": 0,
                    "msgs": [
                        ["msgId": "201", "uidFrom": "0", "idTo": "0", "msgType": 1, "content": "Cloud note", "ts": 1000],
                        ["msgId": "202", "uidFrom": "peer1", "idTo": "0", "msgType": 5, "content": #"{"catId":0,"id":3,"type":7}"#, "ts": 2000],
                        ["msgId": "203", "uidFrom": "peer1", "idTo": "0", "msgType": "chat.recommended",
                         "content": ["action": "recommened.user", "title": "Nguyen Van B", "params": "777888", "thumb": "https://cdn.example/a.jpg"], "ts": 3000],
                        ["msgId": "204", "uidFrom": "peer1", "idTo": "0", "msgType": 31, "content": ["globalMsgId": "202"], "ts": 4000]
                    ]
                ]
            ]
        ], myUid: "me123", selfConvId: "cloud999")

        #expect(events.count == 4)
        var seenCloudText = false
        var seenSticker = false
        var seenContactCard = false
        var seenUndo = false
        for ev in events {
            switch ev {
            case .message(let msg, _):
                if msg.id == "201" {
                    seenCloudText = (msg.conversationId == "cloud999" && msg.isMine && msg.text == "Cloud note")
                } else if msg.id == "202" {
                    if case .sticker(let u) = msg.kind {
                        seenSticker = u?.absoluteString == "https://stc-chat.zdn.vn/images/stickers/default/thumb/3.png"
                    }
                } else if msg.id == "203" {
                    if case .contactCard(let card) = msg.kind {
                        seenContactCard = (card.uid == "777888" && card.name == "Nguyen Van B")
                    }
                }
            case .undo(_, let mid, _):
                if mid == "202" { seenUndo = true }
            default:
                break
            }
        }
        #expect(seenCloudText)
        #expect(seenSticker)
        #expect(seenContactCard)
        #expect(seenUndo)

        // Live reactGroups dict extraction
        let reactEvents = ZaloWireParser.extractBatchEvents([
            "data": [
                "reactGroups": [
                    ["uidFrom": "peer2", "idTo": "999", "content": ["rIcon": "/-heart", "rType": 5, "rMsg": [["gMsgID": "300", "cMsgID": "300"]]]]
                ]
            ]
        ], myUid: "me123", selfConvId: "cloud999")
        #expect(reactEvents.count == 1)
        if case .reaction(let c, let mid, _, let sender, let rType, _, _, _, _, _, _) = reactEvents.first! {
            #expect(c == "g999" && mid == "300" && sender == "peer2" && rType == "5")
        }

    }

    @MainActor
    @Test func openConversationInitializesEmptyMessagesAndUpdatesExtras() {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-openconv-test-\(UUID())")
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        engine.openConversation("conv_1")
        #expect(engine.messages["conv_1"] != nil)

        let msg = ChatMessage(
            id: "m1", conversationId: "conv_1", senderId: "u1", senderName: "Test",
            senderAvatar: nil, isMine: false, kind: .text, text: "Hello",
            date: Date(), status: .sent, quote: nil, reactions: [],
            isE2EE: false, mentions: [], cardButtons: [], suggestsStickers: false,
            menu: MessageMenu(json: [:])
        )
        engine.updateConversationOnMessage(msg, incrementUnread: true)
        #expect(engine.conversationExtras.loaded)
        #expect(engine.conversationExtras.listIds.contains("conv_1"))
    }
}

@Suite struct PhoneSyncAndAuthFixTests {
    @Test func extractZpwSekRejectsWpskVapidKeyAndAcceptsRealSek() {
        let vapidLike = String(repeating: "B", count: 87)
        let badResp: [String: Any] = [
            "error_code": 0,
            "data": [
                "zpw_wpsk": vapidLike,
                "zpw_enk": "abcd1234abcd1234",
                "zpw_kt": "some_kt_token",
                "token": "unrelated_token",
            ]
        ]
        #expect(ZaloSessionClient.extractZpwSek(from: badResp) == nil)
        #expect(!ZaloSessionClient.isValidZpwSek(vapidLike))
        #expect(!ZaloSessionClient.isValidZpwSek("EXPIRED"))
        #expect(!ZaloSessionClient.isValidZpwSek(""))

        let goodResp: [String: Any] = [
            "error_code": 0,
            "data": [
                "zpw_wpsk": vapidLike,
                "zpw_sek": "abcd.123456.a0.xyz789"
            ]
        ]
        #expect(ZaloSessionClient.extractZpwSek(from: goodResp) == "abcd.123456.a0.xyz789")
    }

    @Test func batchEnvelopeNeverRoutes1on1ToGhostG0AndPrefersAlias() {
        let pollingEnvelope: [String: Any] = [
            "data": [
                "msgs": [
                    [
                        "msgId": "9000000001001",
                        "cliMsgId": "1700000000001",
                        "uidFrom": "3000101",
                        "idTo": "0",
                        "dName": "Người B",
                        "msgType": "chat.recommended",
                        "ts": 1700000000000 as Int64,
                        "content": [
                            "action": "recommened.calltime",
                            "params": "{\"duration\":42,\"callType\":1}",
                        ],
                    ]
                ],
                "groupMsgs": [] as [[String: Any]],
            ]
        ]

        let events = ZaloWireParser.extractBatchEvents(
            pollingEnvelope,
            myUid: "2000101",
            selfConvId: "9200101",
            nameLookup: { uid in
                uid == "3000101" ? ("Người A", "https://ava.example/peer.jpg") : nil
            }
        )
        #expect(events.count == 1)
        if case .message(let chatMsg, let stored) = events[0] {
            #expect(chatMsg.conversationId == "3000101")
            #expect(stored.convId == "3000101")
            #expect(chatMsg.senderName == "Người A")
            #expect(chatMsg.senderAvatar?.absoluteString == "https://ava.example/peer.jpg")
            #expect(chatMsg.text == "Cuộc gọi thoại")
        } else {
            Issue.record("Expected parsed 1-1 call message")
        }
        #expect(ZaloWireParser.groupConvId("0") == "")
        #expect(ZaloWireParser.groupConvId("g0") == "")
        #expect(!ZaloWireParser.isGroupId("g0"))

        // Explicit 1-1 uidFrom must never be overridden by an unrelated fallbackConvId
        let crossPeerCheck = ZaloWireParser.parseWireMessage(
            [
                "msgId": "9000000001001",
                "uidFrom": "3000101",
                "idTo": "0",
                "msgType": "webchat",
                "ts": 1700000000000 as Int64,
                "content": "Xin chào",
            ],
            myUid: "2000101",
            fallbackConvId: "3000102",
            isGroupHint: false
        )
        if case .message(let m, _) = crossPeerCheck {
            #expect(m.conversationId == "3000101")
        } else {
            Issue.record("Expected 1-1 message routed to uidFrom")
        }
    }

    @Test func webKitCloneDecoderAndUTF16XOR() {
        let dkey = "2f7a91bc00112233445566778899aabb"
        let plainJSON = "{\"title\":\"Chúc mừng 🎁 năm mới\",\"count\":18}"
        let plainUnits = Array(plainJSON.utf16)
        let keyUnits = Array(dkey.utf16)
        let cipherUnits = plainUnits.enumerated().map { idx, u in u ^ keyUnits[idx % keyUnits.count] }
        #expect(ZaloWebKitMigrator.xorDecryptUTF16(cipherUnits, keyUnits: keyUnits) == plainJSON)

        // Build a real WebKit CloneSerializer v16 object with pooled string + UTF-16 XOR field:
        var bytes = Data()
        func putU32(_ v: UInt32) {
            var le = v.littleEndian
            withUnsafeBytes(of: &le) { bytes.append(contentsOf: $0) }
        }
        func putAscii(_ s: String) {
            let utf8 = Array(s.utf8)
            putU32(UInt32(utf8.count) | 0x8000_0000)
            bytes.append(contentsOf: utf8)
        }
        func putUTF16(_ units: [UInt16]) {
            putU32(UInt32(units.count))
            for u in units {
                var le = u.littleEndian
                withUnsafeBytes(of: &le) { bytes.append(contentsOf: $0) }
            }
        }

        putU32(16) // version 16
        bytes.append(0x02) // ObjectTag
        putAscii("userId") // pool[0]
        bytes.append(0x10); putAscii("3000101") // pool[1]
        putAscii("toUid") // pool[2]
        bytes.append(0x10); putU32(0xFFFF_FFFE); bytes.append(0x01) // StringPoolTag -> pool[1]
        putAscii("message") // pool[3]
        bytes.append(0x10); putUTF16(cipherUnits) // pool[4]
        putU32(0xFFFF_FFFF) // Object terminator

        let decoded = ZaloWebKitMigrator.decodeCloneRecord(
            bytes,
            xorDecryptFields: ["message"],
            xorKeyUnits: keyUnits
        )
        #expect(decoded?["userId"] as? String == "3000101")
        #expect(decoded?["toUid"] as? String == "3000101")
        #expect(decoded?["message"] as? String == plainJSON)
    }
}

@Suite struct MediaFileAndSync2RegressionTests {
    // Minimal valid 1x1 PNG
    private static let onePixelPNG = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")!

    @Test func e2eSessionGCMAndCTRUrlParsingAndDecryption() throws {
        #expect(MediaLoader.isZaloCDN("file-stal-f5.dlfl.vn"))
        #expect(MediaLoader.isZaloCDN("photo-stal-f10.zdn.vn"))

        // 1. 60-byte AES-256-GCM (`[key:32][iv:12][tag:16]`) on `dlfl.vn` file URL
        let keyData = Data((0..<32).map { UInt8($0 + 1) })
        let ivData = Data((0..<12).map { UInt8($0 + 101) })
        let plaintext = Data("Hello Olaz Decrypted File Content 2026!".utf8)
        let sealed = try AES.GCM.seal(plaintext, using: SymmetricKey(data: keyData), nonce: AES.GCM.Nonce(data: ivData))
        let session60 = (keyData + ivData + sealed.tag).base64EncodedString()

        let fileURL = try #require(URL(string: "https://file-stal-f5.dlfl.vn/deadbeef1234?e2esession=\(session60)"))
        let parsedGCM = try #require(ZaloMediaURL.parse(fileURL))
        #expect(parsedGCM.networkURL.absoluteString == "https://file-stal-f5.dlfl.vn/deadbeef1234")
        #expect(parsedGCM.jxlTranscodedURL == nil)
        guard case .stream(let gcmCipher) = parsedGCM.encryption else {
            Issue.record("Expected GCM stream cipher")
            return
        }
        #expect(try gcmCipher.decrypt(sealed.ciphertext) == plaintext)

        // Streaming file decrypt verification
        let tmpDir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-gcm-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmpDir) }
        let cipherFile = tmpDir.appendingPathComponent("cipher.bin")
        let plainFile = tmpDir.appendingPathComponent("plain.bin")
        try sealed.ciphertext.write(to: cipherFile)
        try gcmCipher.decryptFile(at: cipherFile, to: plainFile)
        #expect(try Data(contentsOf: plainFile) == plaintext)

        // 2. 48-byte AES-256-CTR (`[key:32][iv:16]`) + malformed double `?` (`.jxl?jxlstatus=1?e2esession=...`)
        let ctrIV = Data((0..<16).map { UInt8($0 + 50) })
        let session48 = (keyData + ctrIV).base64EncodedString()
        let doubleQURL = try #require(URL(string: "http://photo-stal-f10.zdn.vn/jxl/123/pic.jxl?jxlstatus=1?e2esession=\(session48)&version=2"))
        let parsedCTR = try #require(ZaloMediaURL.parse(doubleQURL))
        #expect(parsedCTR.networkURL.absoluteString == "https://photo-stal-f10.zdn.vn/jxl/123/pic.jxl")
        if case .stream(let ctrCipher) = parsedCTR.encryption {
            #expect(ctrCipher.algorithm == .ctr && ctrCipher.block && ctrCipher.blockSize == 4096)
        } else {
            Issue.record("Expected CTR stream cipher")
        }

        // 3. Unencrypted `.jxl?jxlstatus=1` produces clean `.jxl` networkURL AND `/jpg/.../*.jpg` fallback URL
        let jxlURL = try #require(URL(string: "https://photo-stal-f10.zdn.vn/jxl/2026/sample.jxl?jxlstatus=1"))
        let parsedJXL = try #require(ZaloMediaURL.parse(jxlURL))
        #expect(parsedJXL.networkURL.absoluteString == "https://photo-stal-f10.zdn.vn/jxl/2026/sample.jxl")
        #expect(parsedJXL.jxlTranscodedURL?.absoluteString == "https://photo-stal-f10.zdn.vn/jpg/2026/sample.jpg")
    }

    @Test func wireFileExtensionNormalizationAndPhotoGroupArrayParsing() throws {
        let evFile = ZaloWireParser.parseWireMessage([
            "msgId": "701",
            "uidFrom": "peer1",
            "idTo": "me1",
            "msgType": "share.file",
            "ts": 1_760_000_001_000 as Int64,
            "content": [
                "title": "Báo cáo quý 4",
                "fileUrl": "https://file-stal-f5.dlfl.vn/hash_without_ext",
                "params": #"{"fileSize":20480,"fileExt":".xlsx"}"#,
            ]
        ], myUid: "me1")
        if case .message(let msg, _) = evFile, case .file(let name, let size, let url) = msg.kind {
            #expect(name == "Báo cáo quý 4.xlsx")
            #expect(size == 20480)
            #expect(url?.absoluteString == "https://file-stal-f5.dlfl.vn/hash_without_ext")
        } else {
            Issue.record("Expected normalized share.file message")
        }

        // MSG.PHOTO_GROUP (`zdbMsgType(for: 11)`) with JSON array content
        #expect(ZaloWireParser.zdbMsgType(for: 11) == "chat.photo")
        #expect(ZaloWireParser.zdbMsgType(for: 12) == "chat.photo")
        let evAlbum = ZaloWireParser.parseWireMessage([
            "msgId": "702",
            "uidFrom": "peer1",
            "idTo": "me1",
            "msgType": ZaloWireParser.zdbMsgType(for: 11),
            "ts": 1_760_000_002_000 as Int64,
            "content": #"[{"hdUrl":"https://photo-stal.zdn.vn/album1.jpg","thumbUrl":"https://photo-stal.zdn.vn/album1_t.jpg","width":800,"height":600}]"#
        ], myUid: "me1")
        if case .message(let albumMsg, _) = evAlbum, case .photo(let u, let w, let h) = albumMsg.kind {
            #expect(u?.absoluteString == "https://photo-stal.zdn.vn/album1.jpg")
            #expect(w == 800 && h == 600)
            #expect(albumMsg.fallbackURLs.map(\.absoluteString) == ["https://photo-stal.zdn.vn/album1_t.jpg"])
        } else {
            Issue.record("Expected parsed photo from MSG.PHOTO_GROUP array")
        }
    }

    @MainActor
    @Test func resolveMediaQueriesSQLiteWhenNotInMemoryAndSaveToDownloadsDisambiguates() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-media-sqlite-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let prevAllowed = MediaLoader.allowedLocalRoots
        MediaLoader.allowedLocalRoots.append(root.resolvingSymlinksInPath().path)
        defer {
            MediaLoader.allowedLocalRoots = prevAllowed
            try? FileManager.default.removeItem(at: root)
        }

        let localImg = root.appendingPathComponent("local_photo.png")
        try Self.onePixelPNG.write(to: localImg)

        let engine = ZaloEngine(dataDirectory: root, useKeychain: false)
        let dbPath = root.appendingPathComponent("history.sqlite3")
        let store = try ZaloSQLiteStore(path: dbPath.path)
        engine.sqliteStore = store

        let msg = ChatMessage(
            id: "db_only_msg_1",
            conversationId: "conv_archive",
            senderId: "u1",
            senderName: "Sender",
            senderAvatar: nil,
            isMine: false,
            kind: .photo(url: localImg, width: 100, height: 100),
            text: "",
            date: Date(),
            status: .sent,
            quote: nil,
            reactions: [],
            isE2EE: false
        )
        let stored = try #require(ZaloWireParser.encodeChatMessage(msg))
        try await store.saveMessages([stored])

        // `engine.messages["conv_archive"]` is nil — `resolveMedia` must find it in SQLite!
        #expect(engine.messages["conv_archive"] == nil)
        let res = await engine.resolveMedia(conversationId: "conv_archive", messageId: "db_only_msg_1", kind: .photo)
        #expect(res == .file(localImg))

        // Verify `saveToDownloads` preserves real filename/ext and disambiguates duplicates (`name (1).ext`)
        let dlDir = root.appendingPathComponent("Downloads", isDirectory: true)
        let saved1 = try ChatFileResolver.saveToDownloads(staged: localImg, displayName: "Ảnh chụp/màn hình", downloadsDirectory: dlDir)
        let saved2 = try ChatFileResolver.saveToDownloads(staged: localImg, displayName: "Ảnh chụp/màn hình", downloadsDirectory: dlDir)
        #expect(saved1.lastPathComponent == "Ảnh chụp-màn hình.png")
        #expect(saved2.lastPathComponent == "Ảnh chụp-màn hình (1).png")
    }

    @MainActor
    @Test func nativeVoiceAndVideoCallProtocolAndVoipControlsMatchOfficialSchema() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-call-proto-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: root) }

        // 1. Verify `init` JSON schema for VNG `ZaloCall`
        let initJSON = ZaloVoiceCallProtocol.buildInitJSON(uid: "12345", name: "Linh", avatar: "https://a.vn/1.jpg", dataDirectory: root)
        let initObj = try #require(JSONLossless.parseObject(Data(initJSON.utf8)))
        #expect(JSONLossless.string(initObj["type"]) == "update")
        #expect(JSONLossless.string(initObj["command"]) == "init")
        let initData = try #require(initObj["data"] as? [String: Any])
        let local = try #require(initData["local"] as? [String: Any])
        #expect(JSONLossless.string(local["id"]) == "12345")
        #expect(JSONLossless.string(local["name"]) == "Linh")
        #expect(JSONLossless.int64(initData["clientVersion"]) == Int64(ZaloDomains.zpwVer))

        // 2. Verify `makeCall` 1-1 audio (`type=1`), 1-1 video (`type=3`), and group video (`type=6`)
        let audio11 = try #require(JSONLossless.parseObject(Data(
            ZaloVoiceCallProtocol.buildMakeCallJSON(partners: [(id: "u_99", name: "An", avatar: "")], video: false).utf8
        )))
        #expect(JSONLossless.string(audio11["type"]) == "request")
        #expect(JSONLossless.string(audio11["command"]) == "makeCall")
        #expect(JSONLossless.int64((audio11["data"] as? [String: Any])?["type"]) == 1)

        let video11 = try #require(JSONLossless.parseObject(Data(
            ZaloVoiceCallProtocol.buildMakeCallJSON(partners: [(id: "99", name: "An", avatar: "")], video: true).utf8
        )))
        #expect(JSONLossless.int64((video11["data"] as? [String: Any])?["type"]) == 3)

        let groupVideo = try #require(JSONLossless.parseObject(Data(
            ZaloVoiceCallProtocol.buildMakeCallJSON(
                partners: [(id: "99", name: "An", avatar: ""), (id: "88", name: "Bình", avatar: "")],
                video: true,
                groupInfo: (id: "g777", name: "Team", avatar: "", maxUsers: 11)
            ).utf8
        )))
        let gvData = try #require(groupVideo["data"] as? [String: Any])
        #expect(JSONLossless.int64(gvData["type"]) == 6)
        #expect(JSONLossless.string((gvData["groupInfo"] as? [String: Any])?["id"]) == "777")

        // 3. Verify `/api/voicecall/*` endpoint & payload mapping (`OU7N` + `fBUP`)
        let req401 = try #require(ZaloVoiceCallProtocol.buildSignalRequest(
            command: 401,
            params: ["calleeId": "99", "callId": 42, "type": 1],
            imei: "IMEI_TEST"
        ))
        #expect(req401.path == "/api/voicecall/requestcall")
        #expect(JSONLossless.int64(req401.payload["typeRequest"]) == 1)
        #expect(JSONLossless.string(req401.payload["imei"]) == "IMEI_TEST")

        let req402 = try #require(ZaloVoiceCallProtocol.buildSignalRequest(
            command: 402,
            params: ["callerId": "99", "callId": 42, "status": 0, "session": "sess1", "extendData": "{\"sdp\":1}"],
            imei: "IMEI_TEST"
        ))
        #expect(req402.path == "/api/voicecall/answer")
        #expect(req402.activateApp == true)
        #expect(JSONLossless.string(req402.payload["session_id"]) == "sess1")
        #expect(JSONLossless.int64(req402.payload["subCommand"]) == 3)

        let req12433 = try #require(ZaloVoiceCallProtocol.buildSignalRequest(
            command: 12433,
            params: ["groupId": "777", "callId": 55, "typeRequest": 6, "partners": ["99", "88"]],
            imei: "IMEI_TEST"
        ))
        #expect(req12433.path == "/api/voicecall/group/requestcall")

        let recvJSON = ZaloVoiceCallProtocol.buildRecvSignalJSON(command: 401, data: ["callId": 42, "servers": []])
        let recvObj = try #require(JSONLossless.parseObject(Data(recvJSON.utf8)))
        #expect(JSONLossless.string(recvObj["type"]) == "recvSignal")
        #expect(JSONLossless.int64(recvObj["command"]) == 401)

        // 4. Verify incoming VoIP control envelope (`act_type == "voip"`) sets & clears ringing banner and skips >60s stale events
        let engine = ZaloEngine(dataDirectory: root, useKeychain: false)
        engine.call.helperInstalled = true
        engine.call.rendererReady = true
        engine.call.supported = true
        engine.call.videoSupported = true

        // Open conversation before friends load -> call buttons available!
        engine.updateCallGateForConversation("99")
        let conv99 = ZaloEngine.ConversationSummary(id: "99", isGroup: false, name: "An", avatar: nil, pinned: false, members: 0, unread: 0, preview: nil)
        #expect(engine.callAvailability(for: conv99, video: false) == .available)
        #expect(engine.callAvailability(for: conv99, video: true) == .available)

        // Open group conversation -> video call button available, voice hidden!
        engine.updateCallGateForConversation("g777")
        let convG777 = ZaloEngine.ConversationSummary(id: "g777", isGroup: true, name: "Team", avatar: nil, pinned: false, members: 5, unread: 0, preview: nil)
        #expect(engine.callAvailability(for: convG777, video: true) == .available)
        #expect(engine.callAvailability(for: convG777, video: false) == .hidden)

        // Stale request (> 60s old) is ignored
        let staleTs = Int64(Date().timeIntervalSince1970 * 1000) - 120_000
        await engine.processControlEnvelope([
            "data": ["controls": [["content": ["act_type": "voip", "act": "request", "data": ["callerId": "99", "callerName": "An", "ts": staleTs]]]]]
        ])
        #expect(engine.call.incoming == nil)

        // Fresh incoming request rings!
        let freshTs = Int64(Date().timeIntervalSince1970 * 1000)
        await engine.processControlEnvelope([
            "data": ["controls": [["content": ["act_type": "voip", "act": "request", "data": ["callerId": "99", "callerName": "An", "ts": freshTs]]]]]
        ])
        #expect(engine.call.incoming?.name == "An")
        #expect(engine.call.incoming?.group == false)

        // Cancel control clears incoming banner!
        await engine.processControlEnvelope([
            "data": ["controls": [["content": ["act_type": "voip", "act": "cancel", "data": ["callerId": "99"]]]]]
        ])
        #expect(engine.call.incoming == nil)
    }

    @Test func e2eeSignalDecryptionPlaceholderProtectionAndSQLiteSelfHealing() async throws {
        let samplePreKeyCipher = "AzMIAQgPFh0kKzI5QEdOVVxjanF4f4aNlJuiqbC3vsXM09rh6O/2/QQLEhkgJy41PENKUVhfZm10e4KJ"
        let sampleWhisperCipher = "AjMKAw4ZJC86RVBbZnF8h5KdqLO+ydTf6vUACxYhLDdCTVhjbnmEj5qlsLvG0dzn8v0IEx4pND9KVWBr"
        let brokenStickerURL = "https://api.zaloapp.com/api/emoticon/sticker/webpc?eid=\(samplePreKeyCipher)&size=130"

        #expect(ZaloWireParser.isSignalCiphertext(samplePreKeyCipher))
        #expect(ZaloWireParser.isSignalCiphertext(sampleWhisperCipher))
        #expect(!ZaloWireParser.isSignalCiphertext("xin chào bạn"))
        #expect(!ZaloWireParser.isSignalCiphertext("https://api.zaloapp.com/api/emoticon/sticker/webpc?eid=34840&size=130"))
        #expect(ZaloWireParser.urlHasUndecryptedSignalCipher(brokenStickerURL))

        // 1. Undecryptable Signal ciphertext becomes a clean `.placeholder(symbol: "lock.fill", ...)` with `e2ee_locked`, NEVER raw Base64 or broken sticker URL!
        let lockedTextEvent = ZaloWireParser.parseWireMessage([
            "msgId": "9000000002001",
            "cliMsgId": "1700000002001",
            "uidFrom": "3000101",
            "idTo": "2000101",
            "msgType": "webchat",
            "ts": 1_700_000_002_000,
            "content": samplePreKeyCipher,
        ], myUid: "2000101")
        guard case .message(let lockedChatMsg, let lockedStored) = lockedTextEvent else {
            Issue.record("Expected locked placeholder message"); return
        }
        #expect(lockedChatMsg.isE2EE == true)
        #expect(lockedStored.status == "e2ee_locked")
        if case .placeholder(let sym, let label) = lockedChatMsg.kind {
            #expect(sym == "lock.fill")
            #expect(label.contains("mã hóa đầu cuối"))
        } else {
            Issue.record("Expected .placeholder kind, got \(lockedChatMsg.kind)")
        }

        let lockedStickerEvent = ZaloWireParser.parseWireMessage([
            "msgId": "9000000002002",
            "cliMsgId": "1700000002002",
            "uidFrom": "3000101",
            "idTo": "2000101",
            "msgType": "chat.sticker",
            "ts": 1_700_000_003_000,
            "content": ["id": samplePreKeyCipher, "catId": samplePreKeyCipher, "type": samplePreKeyCipher],
        ], myUid: "2000101")
        if case .message(let sMsg, let sStored) = lockedStickerEvent {
            #expect(sStored.status == "e2ee_locked")
            if case .placeholder(_, let label) = sMsg.kind {
                #expect(label.contains("Sticker mã hóa đầu cuối"))
            } else {
                Issue.record("Sticker with Signal eid must render as lock placeholder, not broken image")
            }
        } else {
            Issue.record("Expected locked sticker placeholder")
        }

        // 2. Verify SQLite plaintext protection + Sync2 replacement + boot self-healing (`repairUndecryptedE2EEMessages`)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-sql-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let store = try ZaloSQLiteStore(path: root.appendingPathComponent("history.sqlite3").path)
        try await store.saveMessages([lockedStored])

        // Sync2 arrives with real plaintext for the exact same message -> replaces `e2ee_locked`!
        let plainEvent = ZaloWireParser.parseWireMessage([
            "msgId": "9000000002001",
            "cliMsgId": "1700000002001",
            "uidFrom": "3000101",
            "idTo": "2000101",
            "msgType": "webchat",
            "ts": 1_700_000_002_000,
            "content": "Hẹn gặp lúc 10 giờ nhé",
        ], myUid: "2000101")
        guard case .message(_, let plainStored) = plainEvent else { Issue.record("Expected plain"); return }
        try await store.saveMessages([plainStored])

        // Now server preload/polling re-sends `lockedStored` -> MUST NOT overwrite `"Hẹn gặp lúc 10 giờ nhé"`!
        try await store.saveMessages([lockedStored])
        let loadedAfter = try await store.messages(convId: "3000101", limit: 10)
        #expect(loadedAfter.count == 1)
        #expect(loadedAfter.first?.text == "Hẹn gặp lúc 10 giờ nhé")
        #expect(loadedAfter.first?.status == "sent")

        // Legacy poisoned row in SQLite (stored before this fix with status='sent' and raw Base64) is repaired on boot!
        let poisonedRaw = try JSONSerialization.data(withJSONObject: [
            "id": "legacy_poison_1",
            "clientId": "999111",
            "conversationId": "3000101",
            "senderId": "3000101",
            "senderName": "Người A",
            "senderAvatar": "",
            "isMine": false,
            "kind": ["type": "sticker", "url": brokenStickerURL],
            "text": "[Sticker]",
            "date": 1_700_000_003_000,
            "status": "sent",
            "isE2EE": false,
        ] as [String: Any])
        try await store.saveMessages([StoredMessage(
            id: "legacy_poison_1",
            convId: "3000101",
            clientId: "999111",
            senderId: "3000101",
            senderName: "Người A",
            senderAvatar: "",
            isMine: false,
            text: "[Sticker]",
            kindTag: "sticker",
            tsMs: 1_700_000_003_000,
            status: "sent",
            rawJSONData: poisonedRaw
        )])
        let repaired = try await store.repairUndecryptedE2EEMessages()
        #expect(repaired >= 1)
        let afterRepair = try await store.messages(convId: "3000101", limit: 10)
        let repairedSticker = try #require(afterRepair.first(where: { $0.id == "legacy_poison_1" }))
        #expect(repairedSticker.kindTag == "placeholder")
        #expect(repairedSticker.status == "e2ee_locked")

        // 3. Real libsignal-protocol PC E2EE round-trip (`ZaloE2EEManager` decrypting live text & 4-byte LE uint32 sticker!)
        let e2eeMgr = ZaloE2EEManager()
        await e2eeMgr.prepare(uid: "me_uid", store: store)
        let savedStoreJSON = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))

        // Simulate sender ("peer_uid", deviceId = 0) encrypting a text message + a 4-byte LE sticker ID (34840) to our PC bundle!
        let senderRT = try JSRuntime(name: "test-peer-sender")
        try await senderRT.loadModule("vendor/libsignal-protocol.js")
        try await senderRT.loadModule("zalo-e2ee.js")
        _ = try await senderRT.evaluate("""
        globalThis.__testEncryptToPC = async function(pcJSON) {
          const pc = JSON.parse(pcJSON);
          const b64ToBuf = (b64) => {
            const bin = atob(b64);
            const u = new Uint8Array(bin.length);
            for (let i = 0; i < bin.length; i++) u[i] = bin.charCodeAt(i);
            return u.buffer;
          };
          const wrapZalo = (msg) => {
            const head = String.fromCharCode(msg.type === 3 ? 3 : 2);
            return btoa(head + msg.body);
          };
          const sStore = {
            s: {},
            Direction: { SENDING: 1, RECEIVING: 2 },
            getIdentityKeyPair() { return Promise.resolve(this.s.ik); },
            getLocalRegistrationId() { return Promise.resolve(this.s.reg); },
            isTrustedIdentity() { return Promise.resolve(true); },
            loadIdentityKey(k) { return Promise.resolve(this.s['ik_' + k]); },
            saveIdentity(k, v) { this.s['ik_' + k] = v; return Promise.resolve(false); },
            loadPreKey(k) { return Promise.resolve(this.s['pk_' + k]); },
            storePreKey(k, v) { this.s['pk_' + k] = v; return Promise.resolve(); },
            removePreKey(k) { delete this.s['pk_' + k]; return Promise.resolve(); },
            loadSignedPreKey(k) { return Promise.resolve(this.s['spk_' + k]); },
            storeSignedPreKey(k, v) { this.s['spk_' + k] = v; return Promise.resolve(); },
            loadSession(k) { return Promise.resolve(this.s['sess_' + k]); },
            storeSession(k, v) { this.s['sess_' + k] = v; return Promise.resolve(); },
            getSessionTs() { return undefined; }
          };
          sStore.s.reg = 777;
          sStore.s.ik = await libsignal.KeyHelper.generateIdentityKeyPair();
          const spkEntry = pc.signedPreKeys['1'];
          const pkEntry = pc.preKeys['1'];
          const toAddr = new libsignal.SignalProtocolAddress('me_uid_2', 2);
          const builder = new libsignal.SessionBuilder(sStore, toAddr, { logger: console });
          await builder.processPreKey({
            registrationId: pc.registrationId,
            identityKey: b64ToBuf(pc.identity.pubKey),
            signedPreKey: { keyId: 1, publicKey: b64ToBuf(spkEntry.pubKey), signature: b64ToBuf(spkEntry.signature) },
            preKey: { keyId: 1, publicKey: b64ToBuf(pkEntry.pubKey) }
          });
          const cipher = new libsignal.SessionCipher(sStore, toAddr, { logger: console });
          const textMsg = await cipher.encrypt(new TextEncoder().encode('Hôm nay trời đẹp quá!').buffer);
          const idBytes = new Uint8Array([34840 & 0xff, (34840 >> 8) & 0xff, 0, 0]);
          const catBytes = new Uint8Array([420 & 0xff, (420 >> 8) & 0xff, 0, 0]);
          const typeBytes = new Uint8Array([7, 0, 0, 0]);
          const sId = await cipher.encrypt(idBytes.buffer);
          const sCat = await cipher.encrypt(catBytes.buffer);
          const sType = await cipher.encrypt(typeBytes.buffer);
          return {
            text: wrapZalo(textMsg),
            stickerId: wrapZalo(sId),
            stickerCat: wrapZalo(sCat),
            stickerType: wrapZalo(sType)
          };
        };
        """)
        let ciphersVal = try await senderRT.callAsync("__testEncryptToPC", [.string(savedStoreJSON)])

        let encText = try #require(ciphersVal["text"]?.stringValue)
        let encStickerId = try #require(ciphersVal["stickerId"]?.stringValue)
        let encStickerCat = try #require(ciphersVal["stickerCat"]?.stringValue)
        let encStickerType = try #require(ciphersVal["stickerType"]?.stringValue)

        let rawEnvelope: [String: Any] = [
            "data": [
                "msgs": [
                    [
                        "msgId": "9001",
                        "cliMsgId": "9001",
                        "uidFrom": "peer_uid",
                        "idTo": "me_uid",
                        "msgType": "webchat",
                        "ts": 1_700_000_004_000,
                        "paramsExt": ["platformType": 0],
                        "content": encText,
                    ],
                    [
                        "msgId": "9002",
                        "cliMsgId": "9002",
                        "uidFrom": "peer_uid",
                        "idTo": "me_uid",
                        "msgType": "chat.sticker",
                        "ts": 1_700_000_005_000,
                        "paramsExt": ["platformType": 0],
                        "content": ["id": encStickerId, "catId": encStickerCat, "type": encStickerType],
                    ],
                ]
            ]
        ]

        let decryptedBox = await e2eeMgr.decryptEnvelopeIfNeeded(ZaloJSONBox(rawEnvelope), myUid: "me_uid", store: store)
        let parsedEvents = ZaloWireParser.extractBatchEvents(decryptedBox.dict, myUid: "me_uid")
        #expect(parsedEvents.count == 2)

        if case .message(let m1, _) = parsedEvents[0] {
            #expect(m1.text == "Hôm nay trời đẹp quá!")
            #expect(m1.isE2EE == true)
        } else {
            Issue.record("Expected decrypted E2EE text message")
        }

        if case .message(let m2, _) = parsedEvents[1], case .sticker(let sURL) = m2.kind {
            #expect(sURL?.absoluteString.contains("eid=34840") == true)
            #expect(m2.isE2EE == true)
        } else {
            Issue.record("Expected decrypted E2EE sticker URL with eid=34840")
        }
    }
}

@Suite struct SyncProfilesAndSQLiteIndexTests {
    @Test func sanitizeProfileUidAndExtractProfilesMapVariants() {
        // Rejects invalid / group / zero / stranger / global IDs / overlong
        #expect(ZaloWireParser.sanitizeProfileUid("") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("   ") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("0") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("000") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("-1") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("g123") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("G123456") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("stranger_box") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("u") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("u0") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("123_abc") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("123_") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid("2000.globalEncryptedId==") == nil)
        #expect(ZaloWireParser.sanitizeProfileUid(String(repeating: "9", count: 25)) == nil)

        // Accepts numeric UIDs, u-prefixed UIDs, and _<version> suffixed UIDs
        #expect(ZaloWireParser.sanitizeProfileUid("123456") == "123456")
        #expect(ZaloWireParser.sanitizeProfileUid("  123456  ") == "123456")
        #expect(ZaloWireParser.sanitizeProfileUid("u123456") == "123456")
        #expect(ZaloWireParser.sanitizeProfileUid("123456_0") == "123456")
        #expect(ZaloWireParser.sanitizeProfileUid("u123456_12") == "123456")
        #expect(ZaloWireParser.sanitizeProfileUid(String(repeating: "7", count: 24)) == String(repeating: "7", count: 24))
    }

    @Test func sqliteClientIdIndexExistsBulkSaveIsFastAndE2EETwinProtectionIntact() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-sql-idx-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let store = try ZaloSQLiteStore(path: root.appendingPathComponent("history.sqlite3").path)
        let indexes = try await store.messageIndexNames()
        #expect(indexes.contains("idx_messages_conv_client"))

        func makeMsg(id: String, clientId: String, ts: Int64, text: String = "Hello", status: String = "sent") -> StoredMessage {
            StoredMessage(
                id: id,
                convId: "conv_bulk",
                clientId: clientId,
                senderId: "111",
                senderName: "Alice",
                senderAvatar: "",
                isMine: false,
                text: text,
                kindTag: "text",
                tsMs: ts,
                status: status,
                rawJSONData: Data("{\"id\":\"\(id)\",\"text\":\"\(text)\"}".utf8)
            )
        }

        // Seed 2,000 existing rows in the same conversation so an unindexed twin scan would be O(N^2)
        let seedBatch = (1...2_000).map { i in
            makeMsg(id: "seed_\(i)", clientId: "cli_seed_\(i)", ts: Int64(1_700_000_000_000 + i))
        }
        try await store.saveMessages(seedBatch)

        // Bulk save another 2,500 rows with `skipTwinChecks: false` (default) -> indexed O(log N) completes well under 0.5s!
        let nextBatch = (2_001...4_500).map { i in
            makeMsg(id: "msg_\(i)", clientId: "cli_\(i)", ts: Int64(1_700_000_000_000 + i))
        }
        let t0 = Date()
        try await store.saveMessages(nextBatch)
        let indexedElapsed = Date().timeIntervalSince(t0)
        #expect(indexedElapsed < 0.5)

        // Also test fast-path `skipTwinChecks: true` on 2,500 rows
        let fastBatch = (4_501...7_000).map { i in
            makeMsg(id: "msg_\(i)", clientId: "cli_\(i)", ts: Int64(1_700_000_000_000 + i))
        }
        let t1 = Date()
        try await store.saveMessages(fastBatch, skipTwinChecks: true)
        let fastElapsed = Date().timeIntervalSince(t1)
        #expect(fastElapsed < 0.5)

        // Verify E2EE twin protection remains 100% intact:
        // 1) Locked twin arriving after plaintext twin with matching clientId is ignored
        try await store.saveMessages([makeMsg(id: "e2ee_dup_1", clientId: "cli_2001", ts: 1_700_000_002_001, text: "Locked", status: "e2ee_locked")])
        #expect(try await store.message(convId: "conv_bulk", idOrClientId: "e2ee_dup_1") == nil)

        // 2) Locked placeholder stored first is deleted when plaintext twin arrives with different id and matching clientId
        try await store.saveMessages([makeMsg(id: "locked_temp_99", clientId: "cli_twin_99", ts: 1_700_000_999_000, text: "Locked", status: "e2ee_locked")])
        #expect(try await store.message(convId: "conv_bulk", idOrClientId: "locked_temp_99") != nil)
        try await store.saveMessages([makeMsg(id: "plain_real_99", clientId: "cli_twin_99", ts: 1_700_000_999_000, text: "Decrypted!", status: "sent")])
        #expect(try await store.message(convId: "conv_bulk", idOrClientId: "locked_temp_99") == nil)
        let real99 = try await store.message(convId: "conv_bulk", idOrClientId: "plain_real_99")
        #expect(real99?.text == "Decrypted!")
    }
}

@Suite struct OutgoingE2EEProtocolTests {
    @Test func e2eeInnerDataBuildersHaveNoNestedDataWrapperAndWSOuterEnvelope() throws {
        let getKeyId = ZaloE2EEManager.buildGetKeyIdInnerData()
        #expect(getKeyId["platformType"] as? Int == 2)
        #expect(getKeyId["data"] == nil)

        let submitBundle = ZaloE2EEManager.buildSubmitBundleInnerData(bundlePayload: [
            "delSS": 0,
            "key": ["deviceId": 2],
        ])
        #expect(submitBundle["delSS"] as? Int == 0)
        #expect((submitBundle["key"] as? [String: Any])?["deviceId"] as? Int == 2)
        #expect(submitBundle["data"] == nil)

        let submitPreKeys = ZaloE2EEManager.buildSubmitPreKeysInnerData(
            registrationId: 12345,
            opKeys: [["id": 1, "key": "pub"]]
        )
        #expect(submitPreKeys["deviceId"] as? Int == 2)
        #expect(submitPreKeys["id"] as? Int == 12345)
        #expect((submitPreKeys["opKeys"] as? [[String: Any]])?.count == 1)
        #expect(submitPreKeys["data"] == nil)

        // Official sendAckSession: SUCCESS (1) carries the encrypted subDevice payload, FAILED (0) our iid.
        let ackInit = ZaloE2EEManager.buildAckInitSessionInnerData(uidTo: "222", deviceId: 0, ts: 1700000000000, cipher: "Mw==", registrationId: 7)
        #expect(ackInit["type"] as? Int == 1)
        #expect(ackInit["uidTo"] as? String == "222")
        let ackEntry = try #require((ackInit["data"] as? [[String: Any]])?.first)
        #expect(ackEntry["data"] as? String == "Mw==")
        #expect(ackEntry["iid"] == nil)
        #expect(ackEntry["ts"] as? Int64 == 1700000000000)
        let ackFail = ZaloE2EEManager.buildAckInitSessionInnerData(uidTo: "222", deviceId: 0, ts: 1, cipher: nil, registrationId: 7)
        #expect(ackFail["type"] as? Int == 0)
        #expect((ackFail["data"] as? [[String: Any]])?.first?["iid"] as? Int == 7)

        let doneProc = ZaloE2EEManager.buildDoneProcessSessionInnerData(info: [["gid": "10", "cmd": 543]])
        #expect(doneProc["queueName"] as? String == "")
        #expect((doneProc["info"] as? [[String: Any]])?.count == 1)
        #expect(doneProc["data"] == nil)

        // DELIVER_SEEN_ONEONE (553): a recipient device reports a message it could not decrypt; the log keeps shapes only.
        let deliver: [String: Any] = ["data": ["delivereds": [
            ["deviceId": 2, "err": -1, "errC": -7, "retry": 0, "fromDI": 2, "cliMsgId": "123", "threadId": "999"],
            ["deviceId": 0, "err": 0, "fromDI": 2],
        ]]]
        let reports = ZaloE2EEManager.deliverReports(deliver)
        #expect(reports.count == 2)
        #expect(ZaloE2EEManager.deliverReportSummary(reports[0]) == "dev=2 err=-1 errC=-7 retry=0 fromDI=2")
        #expect(ZaloE2EEManager.deliverReportSummary(reports[1]) == "dev=0 err=0 errC=- retry=- fromDI=2")
        #expect(ZaloE2EEManager.deliverReports(["data": [:]]).isEmpty)

        // Official processRequestResend gates: failed decrypt about our device's message, first retry only.
        let failedReport: [String: Any] = ["deviceId": 2, "err": -1, "errC": -7, "retry": 0, "fromDI": 2,
                                           "cliMsgId": "1700000000123", "msgId": "77", "threadId": "999", "deliveredUids": ["999"]]
        #expect(ZaloE2EEManager.resendRequest(from: failedReport)
                == .init(peerUid: "999", deviceId: 2, cliMsgId: "1700000000123", msgId: "77"))
        #expect(ZaloE2EEManager.resendRequest(from: failedReport.merging(["retry": 1]) { _, n in n }) == nil)
        #expect(ZaloE2EEManager.resendRequest(from: failedReport.merging(["fromDI": 0]) { _, n in n }) == nil)
        #expect(ZaloE2EEManager.resendRequest(from: failedReport.merging(["err": -2]) { _, n in n }) == nil)
        #expect(ZaloE2EEManager.resendRequest(from: failedReport.merging(["err": 0]) { _, n in n }) == nil)

        let initSession = ZaloE2EEManager.buildInitSessionInnerData(uidTo: "999", deviceId: 2, cipher: "Mw==")
        #expect(initSession["type"] as? Int == 1)
        #expect((initSession["data"] as? [[String: Any]])?.first?["deviceId"] as? Int == 2)
        func ext(_ entry: [String: Any]) -> [String: Any]? {
            (entry["e2eeExt"] as? String).flatMap { JSONLossless.parseObject(Data($0.utf8)) }
        }
        let retryEntry = try #require(ZaloSessionClient.buildE2EEListParamEntry(
            toId: "999", platform: 0, clientId: 1, imei: "i", registrationId: 5, senderIid: 6, retry: 1)).fields
        #expect(JSONLossless.int64(ext(retryEntry)?["retry"]) == 1)
        let plainEntry = try #require(ZaloSessionClient.buildE2EEListParamEntry(
            toId: "999", platform: 0, clientId: 1, imei: "i", registrationId: 5, senderIid: 6)).fields
        #expect(ext(plainEntry)?["retry"] == nil)

        let peerList = ZaloE2EEManager.buildGetListUserE2EEInnerData()
        #expect(peerList["reqIid"] as? Int == 1)
        #expect(peerList["data"] == nil)

        let getBundleBoth = ZaloE2EEManager.buildGetBundleInnerData(peerUid: "222", myUid: "111")
        let uidsBoth = try #require(getBundleBoth["uids"] as? [[String: Any]])
        #expect(uidsBoth.count == 2)
        #expect(uidsBoth[0]["uid"] as? String == "222" && uidsBoth[0]["deviceId"] as? Int == -1)
        #expect(uidsBoth[1]["uid"] as? String == "111" && uidsBoth[1]["deviceId"] as? Int == -1)
        #expect(getBundleBoth["isReInit"] as? Int == 0)
        #expect(getBundleBoth["msgInfoNoti"] as? Int == 0)
        #expect(getBundleBoth["isAutoUpgrade"] as? Int == 0)
        #expect(getBundleBoth["data"] == nil)

        let getBundleSingle = ZaloE2EEManager.buildGetBundleInnerData(peerUid: "222", myUid: nil)
        let uidsSingle = try #require(getBundleSingle["uids"] as? [[String: Any]])
        #expect(uidsSingle.count == 1)

    }

    @Test func e2eePeerListBundleParsingAndSQLitePersistence() async throws {
        let peerListResp: [String: Any] = [
            "error_code": 0,
            "data": [
                "data": [
                    "threads": [
                        ["uid": "111", "devices": [["di": 0, "iid": 9001]]],
                        ["uid": "222", "devices": [["di": 0, "iid": 3001], ["di": 2, "iid": 3002]]],
                    ],
                    "hasMore": 0,
                ]
            ]
        ]
        let parsedList = ZaloE2EEManager.parseE2EEPeerListResponse(peerListResp, myUid: "111")
        #expect(parsedList.threads == Set(["222"]))
        #expect(parsedList.devices["111"] == nil)
        #expect(parsedList.devices["222"]?.count == 2)
        #expect(parsedList.devices["222"]?[0].deviceId == 0 && parsedList.devices["222"]?[0].sessionKey == 3001)
        #expect(parsedList.devices["222"]?[1].deviceId == 2 && parsedList.devices["222"]?[1].sessionKey == 3002)
        #expect(parsedList.nextReqIid == nil)

        let bundleResp: [String: Any] = [
            "data": [
                "data": [
                    "keys": [
                        [
                            "uid": "222",
                            "keys": [
                                ["deviceId": 0, "preKey": ["iKey": ["id": 3001, "key": "k0"], "signature": "sig", "spKey": ["id": 1, "key": "sp0"]]],
                            ],
                        ]
                    ]
                ]
            ]
        ]
        let bundles = ZaloE2EEManager.parseGetBundleResponse(bundleResp)
        #expect(bundles.count == 1)
        #expect(bundles[0].uid == "222")
        #expect(bundles[0].devices.count == 1)

        // Verify `e2eeThreadsV1` persistence in SQLite across manager instances.
        let dbDir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-np-e2ee-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dbDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dbDir) }
        let store = try ZaloSQLiteStore(path: dbDir.appendingPathComponent("history.sqlite3").path)
        let mgr1 = ZaloE2EEManager()
        await mgr1.markE2EEConversation("222", enabled: true, store: store)
        await mgr1.markE2EEConversation("g999", enabled: true, store: store)
        #expect(await mgr1.isE2EEConversation("222"))
        #expect(!(await mgr1.isE2EEConversation("g999")))

        let persisted = try await store.getPreferenceStrings(key: ZaloE2EEManager.e2eeThreadsPrefKey)
        #expect(persisted == ["222"])

        let mgr2 = ZaloE2EEManager()
        await mgr2.loadPersistedThreads(store: store)
        #expect(await mgr2.isE2EEConversation("222"))
        #expect(!(await mgr2.isE2EEConversation("g999")))
    }

    @Test func e2eeDomainsListParamEntryAndAPIServiceMockSend() async throws {
        var domains = ZaloDomains()
        #expect(domains.candidates(for: "chat_e2e") == domains.candidates(for: "chat"))
        #expect(domains.candidates(for: "group_e2e") == domains.candidates(for: "group"))

        domains.applyServerInfo([
            "zpw_service_map_v3": [
                "chat_e2e": ["https://custom-e2e.zaloapp.com"],
                "group_e2e": ["https://custom-ge2e.zaloapp.com"],
            ]
        ])
        #expect(domains.candidates(for: "chat_e2e").first == "https://custom-e2e.zaloapp.com")
        #expect(domains.candidates(for: "group_e2e").first == "https://custom-ge2e.zaloapp.com")

        let built = try #require(ZaloSessionClient.buildE2EEListParamEntry(
            toId: "222",
            platform: 0,
            clientId: 1_795_000_000_123,
            imei: "IMEI_TEST",
            registrationId: 3001,
            senderIid: 9002,
            extraFields: ["message": "AzM_CIPHER"]
        ))
        let entry = built.fields
        #expect(entry["toId"] as? String == "222")
        #expect(entry["platform"] as? Int == 0)
        #expect(entry["clientId"] as? Int64 == 1_795_000_000_123)
        #expect(entry["imei"] as? String == "IMEI_TEST")
        #expect(entry["ttl"] as? Int == 0)
        #expect(entry["message"] as? String == "AzM_CIPHER")

        let extStr = try #require(entry["e2eeExt"] as? String)
        let extObj = try #require(JSONLossless.parseObject(Data(extStr.utf8)))
        // Official VERSION_MSG.TEXT_MSG: Zalo PC drops anything with a higher compat_version before decrypting.
        #expect(JSONLossless.int64(extObj["version"]) == 0)
        #expect(JSONLossless.int64(extObj["compat_version"]) == 0)
        #expect(JSONLossless.int64(extObj["iid"]) == 3001)
        #expect(JSONLossless.int64(extObj["sender_iid"]) == 9002)
        let noIidEntry = try #require(ZaloSessionClient.buildE2EEListParamEntry(
            toId: "222", platform: 0, clientId: 1, imei: "i", registrationId: 0, senderIid: 0)).fields
        let noIid = try #require((noIidEntry["e2eeExt"] as? String).flatMap { JSONLossless.parseObject(Data($0.utf8)) })
        #expect(noIid["iid"] == nil && noIid["sender_iid"] == nil)

        // End-to-end mock HTTP verification of `sendE2EEMessageAPI`
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-http-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let key = Data("0123456789abcdef".utf8)
        let captured = OSAllocatedUnfairLock<(path: String, payload: ZaloJSONBox)?>(initialState: nil)

        let server = try FakeZaloServer { req in
            let box = ZaloJSONBox(req.decodeEncryptedParams(key: key) ?? [:])
            captured.withLock { $0 = (path: req.path, payload: box) }
            return .json(200, ["error_code": 0, "data": ["msgId": "8800112233"]])
        }
        try await server.start()
        defer { server.stop() }

        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        let mockDomains = server.domains(for: ["chat_e2e"])
        var account = ZaloLoginAccount()
        account.userId = "100"
        await client.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: mockDomains)

        let sendRes = try await client.sendE2EEMessageAPI(
            endpoint: "sms",
            threadId: "222",
            isGroup: false,
            clientId: 1_795_000_000_123,
            listParams: [built]
        )
        #expect(sendRes.msgId == "8800112233")
        let reqInfo = try #require(captured.withLock { $0 })
        #expect(reqInfo.path == "/api/e2ee/pc/message/sms")
        #expect(JSONLossless.int64(reqInfo.payload.dict["destType"]) == 3)
        #expect(JSONLossless.string(reqInfo.payload.dict["threadId"]) == "222")
        #expect(JSONLossless.int64(reqInfo.payload.dict["clientId"]) == 1_795_000_000_123)
        let sentListRaw = try #require((reqInfo.payload.dict["listParams"] as? String)?.data(using: .utf8))
        let sentList = try #require(JSONLossless.parseAny(sentListRaw) as? [[String: Any]])
        #expect(sentList.count == 1)
        #expect(sentList[0]["e2eeExt"] as? String == extStr)
    }

    @MainActor
    @Test func engineSendTextAndStickerE2EEFailsCleanlyWithoutSession() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-fail-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let engine = ZaloEngine(dataDirectory: root, useKeychain: false)
        let store = try ZaloSQLiteStore(path: root.appendingPathComponent("history.sqlite3").path)
        engine.sqliteStore = store

        await engine.e2eeManager.markE2EEConversation("999", enabled: true, store: store)
        #expect(await engine.e2eeManager.isE2EEConversation("999"))

        let sent = await engine.sendText("Tin nhắn mật", to: "999")
        #expect(sent == false)
        #expect((engine.messages["999"] ?? []).isEmpty)
        #expect((try await store.messages(convId: "999", limit: 10)).isEmpty)

        let stickerOutcome = await engine.sendSticker(
            StickerEntry(cateId: 0, stickerId: 3, url: URL(string: "https://stc-chat.zdn.vn/images/stickers/default/thumb/3.png")!),
            in: "999",
            source: .category
        )
        if case .failed = stickerOutcome {} else {
            Issue.record("Expected E2EE sticker send without session to fail cleanly")
        }
        #expect((try await store.messages(convId: "999", limit: 10)).isEmpty)

        let suggestions = await engine.typingStickerSuggestions(in: "999", text: "haha")
        #expect(suggestions.isEmpty)
    }
}
