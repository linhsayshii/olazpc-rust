import Testing
import Foundation
import os
import OlazCore
@testable import Olaz

@Suite struct JSRuntimeShims {
    @Test func webCryptoSubsetMatchesKnownVectors() async throws {
        let rt = try JSRuntime(name: "test")
        // SHA-256("abc") and HMAC-SHA256(key="key", "The quick brown fox jumps over the lazy dog")
        try await rt.evaluate("""
        globalThis.T = {
          hex: (b) => Array.from(new Uint8Array(b), (x) => x.toString(16).padStart(2, '0')).join(''),
          async sha() { return T.hex(await crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc'))); },
          async mac() {
            const k = await crypto.subtle.importKey('raw', new TextEncoder().encode('key'),
              { name: 'HMAC', hash: { name: 'SHA-256' } }, false, ['sign']);
            return T.hex(await crypto.subtle.sign({ name: 'HMAC' }, k,
              new TextEncoder().encode('The quick brown fox jumps over the lazy dog')));
          },
          async aes() {
            const key = crypto.getRandomValues(new Uint8Array(32)), iv = crypto.getRandomValues(new Uint8Array(16));
            const k = await crypto.subtle.importKey('raw', key, { name: 'AES-CBC' }, false, ['encrypt', 'decrypt']);
            const ct = await crypto.subtle.encrypt({ name: 'AES-CBC', iv }, k, new TextEncoder().encode('xin chào 💙'));
            return new TextDecoder().decode(await crypto.subtle.decrypt({ name: 'AES-CBC', iv }, k, ct));
          },
          timer() { return new Promise((r) => setTimeout(() => r('fired'), 10)); },
        };
        """)
        #expect(try await rt.callAsync("T.sha") == .string("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"))
        #expect(try await rt.callAsync("T.mac") == .string("f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"))
        #expect(try await rt.callAsync("T.aes") == .string("xin chào 💙"))
        #expect(try await rt.callAsync("T.timer") == .string("fired"))
        #expect(try await rt.evaluate("btoa(atob('AAEC/w=='))") == .string("AAEC/w=="))
    }

    @Test func bytesAndExceptionsCrossTheBridge() async throws {
        let rt = try JSRuntime(name: "test")
        try await rt.evaluate("""
        globalThis.T = {
          rev: (b) => new Uint8Array(b).reverse().subarray(1),   // offset view
          boom() { throw new RangeError('nope'); },
          reject: () => Promise.reject(new Error('later')),
        };
        """)
        #expect(try await rt.callAsync("T.rev", [.bytes(Data([1, 2, 3, 4]))]) == .bytes(Data([3, 2, 1])))
        await #expect(throws: JSRuntimeError.self) { try await rt.callAsync("T.boom") }
        await #expect(throws: JSRuntimeError.self) { try await rt.callAsync("T.reject") }
        await #expect(throws: JSRuntimeError.self) { try await rt.callAsync("T.missing") }
    }
}

@Suite(.serialized) struct ZaloPCE2EETests {
    /// Two PC stores on the Rust Signal engine (`CoreSignal`, ADR-034): bundle, session, PreKey then
    /// Whisper messages, uint32 sticker fields, a missing device, and a tampered cipher.
    @Test func pcRoundTripProcessPreKeyBundleEncryptAndDecrypt() async throws {
        let alice = try await signalInitOrRestore(savedJson: "")
        let bob = try await signalInitOrRestore(savedJson: "")
        let aliceRegId = Int(alice.registrationId())
        #expect(aliceRegId > 0 && bob.registrationId() > 0)
        #expect(!alice.restored())

        let alicePayload = try #require(JSONLossless.parseObject(Data(try await alice.bundlePayloadJson().utf8)))
        #expect(JSONLossless.int64(alicePayload["delSS"]) == 0)
        let aliceKey = try #require(alicePayload["key"] as? [String: Any])
        #expect(JSONLossless.int64(aliceKey["deviceId"]) == 2)

        // Bob opens a session to Alice's PC (device 2) from the bundle in her saved store.
        let aliceStore = try await alice.exportStoreJson()
        _ = try await bob.processPrekeyBundle(
            remoteUid: "alice_pc", device: 2, bundleJson: try RustSignalPeer.pcBundleJSON(fromStore: aliceStore))
        #expect(try await bob.hasSession(remoteUid: "alice_pc", device: 2))
        let sessRows = try await bob.listSessions(remoteUid: "alice_pc")
        #expect(sessRows.count == 1)
        #expect(sessRows.first?.deviceId == 2)
        #expect(sessRows.first.map { Int($0.registrationId) } == aliceRegId)

        // 1. Bob -> Alice: PreKeyWhisperMessage (type 3).
        let enc1 = try await bob.encryptCipher(remoteUid: "alice_pc", device: 2, plaintext: Data("Xin chào Alice từ PC! 🔒".utf8))
        #expect(enc1.messageType == 3)
        #expect(enc1.cipher.hasPrefix("AzM"))
        #expect(ZaloWireParser.isSignalCiphertext(enc1.cipher))
        let dec1 = try await alice.decryptCipher(senderUid: "bob_pc", device: 2, cipherB64: enc1.cipher)
        #expect(String(decoding: dec1, as: UTF8.self) == "Xin chào Alice từ PC! 🔒")

        // 2. Alice replies: ratcheted WhisperMessage (type 1).
        let reply = try await alice.encryptCipher(remoteUid: "bob_pc", device: 2, plaintext: Data("Chào Bob, ratchet ok!".utf8))
        #expect(reply.messageType == 1)
        #expect(ZaloWireParser.isSignalCiphertext(reply.cipher))
        #expect(ZaloE2EEManager.envelopeContainsSignalCipher(["content": reply.cipher]))
        let decReply = try await bob.decryptCipher(senderUid: "alice_pc", device: 2, cipherB64: reply.cipher)
        #expect(String(decoding: decReply, as: UTF8.self) == "Chào Bob, ratchet ok!")

        // 3. uint32 sticker fields; a device with no session fails and is skipped by the batch.
        var decodedNums: [Int] = []
        for n in [34840, 420, 7] {
            let c = try await bob.encryptCipher(remoteUid: "alice_pc", device: 2, plaintext: ZaloE2EEManager.uint32LE(n))
            let d = try await alice.decryptCipher(senderUid: "bob_pc", device: 2, cipherB64: c.cipher)
            decodedNums.append(d.prefix(4).enumerated().reduce(0) { $0 | (Int($1.element) << (8 * $1.offset)) })
        }
        #expect(decodedNums == [34840, 420, 7])
        await #expect(throws: (any Error).self) {
            _ = try await bob.encryptCipher(remoteUid: "alice_pc", device: 9, plaintext: Data("x".utf8))
        }

        // 4. A tampered cipher is rejected.
        let enc4 = try await bob.encryptCipher(remoteUid: "alice_pc", device: 2, plaintext: Data("secret".utf8))
        var bytes = try #require(Data(base64Encoded: enc4.cipher))
        bytes[bytes.count / 2] ^= 0x5A
        await #expect(throws: (any Error).self) {
            _ = try await alice.decryptCipher(senderUid: "bob_pc", device: 2, cipherB64: bytes.base64EncodedString())
        }
    }

    @Test func e2eeManagerOutgoingTextAndStickerRoundTripWithSQLite() async throws {
        let dbDir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-alice-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dbDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dbDir) }
        let storeAlice = try ZaloSQLiteStore(path: dbDir.appendingPathComponent("history.sqlite3").path)
        let mgrAlice = ZaloE2EEManager()
        await mgrAlice.prepare(uid: "alice_uid", store: storeAlice)

        // Bob opens a session to Alice's PC from her saved bundle and sends a first message.
        let aliceStoreJSON = try #require(try await storeAlice.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        let bob = try await RustSignalPeer.make(toward: "alice_uid", storeJSON: aliceStoreJSON)
        let bobCipher = try await bob.encrypt("Hello Alice!").cipher

        let decryptedBox = await mgrAlice.decryptEnvelopeIfNeeded(ZaloJSONBox([
            "data": [
                "msgs": [[
                    "msgId": "1001",
                    "cliMsgId": "1001",
                    "uidFrom": "bob_uid",
                    "idTo": "alice_uid",
                    "msgType": "webchat",
                    "ts": 1_795_000_000_000,
                    "paramsExt": ["platformType": 2],
                    "content": bobCipher,
                ]]
            ]
        ]), myUid: "alice_uid", store: storeAlice)
        let decryptedEvents = ZaloWireParser.extractBatchEvents(decryptedBox.dict, myUid: "alice_uid")
        #expect(decryptedEvents.count == 1)

        // Now Alice has an open session with Bob (device 2) and can encrypt outgoing text + quote + sticker!
        let textTargets = await mgrAlice.encryptTextMessage(
            peerUid: "bob_uid",
            myUid: "alice_uid",
            text: "Reply from Alice",
            quoteText: "Hello Alice!",
            quoteExtras: ["{}", "", "Bob", "gid-bob"],
            store: storeAlice
        )
        #expect(textTargets.count == 1)
        #expect(textTargets[0].toId == "bob_uid")
        #expect(textTargets[0].platform == 2)
        // Official quote layout: text, quote, attach, styles, owner name, owner global id.
        #expect(textTargets[0].ciphers.count == 6)

        let decText = try await bob.decrypt(textTargets[0].ciphers[0])
        let decQuote = try await bob.decrypt(textTargets[0].ciphers[1])
        #expect(decText == "Reply from Alice")
        #expect(decQuote == "Hello Alice!")
        // The peer never decrypts the attach cipher (index 2) of a text quote: later ones must still open.
        let decOwner = try await bob.decrypt(textTargets[0].ciphers[5])
        let decName = try await bob.decrypt(textTargets[0].ciphers[4])
        #expect(decOwner == "gid-bob")
        #expect(decName == "Bob")
        let fields = try #require(ZaloEngine.e2eeQuoteFields(ciphers: textTargets[0].ciphers, msgId: 9001, cliMsgId: 7001, ts: 5))
        #expect(fields["qmsgOwner"] as? String == textTargets[0].ciphers[5])
        #expect(fields["qmsgOwnerDName"] as? String == textTargets[0].ciphers[4])
        #expect(fields["qmsg"] as? String == textTargets[0].ciphers[1])
        #expect(fields["textProperties"] as? String == textTargets[0].ciphers[3])
        #expect(fields["qmsgAttach"] == nil)
        #expect(fields["qmsgCliId"] as? Int64 == 7001)
        #expect(ZaloEngine.e2eeQuoteFields(ciphers: Array(textTargets[0].ciphers.prefix(2)), msgId: 1, cliMsgId: 1, ts: 1) == nil)

        let stickerTargets = await mgrAlice.encryptStickerMessage(
            peerUid: "bob_uid",
            myUid: "alice_uid",
            stickerId: 55123,
            cateId: 88,
            store: storeAlice
        )
        #expect(stickerTargets.count == 1)
        #expect(stickerTargets[0].ciphers.count == 3)
        let decSid = try await bob.decryptUInt32(stickerTargets[0].ciphers[0])
        let decCat = try await bob.decryptUInt32(stickerTargets[0].ciphers[1])
        let decType = try await bob.decryptUInt32(stickerTargets[0].ciphers[2])
        #expect(decSid == 55123)
        #expect(decCat == 88)
        #expect(decType == 7)

        // Bob replies quoting Alice: text, quote text, owner name and owner global id all arrive encrypted.
        func bobEncrypt(_ text: String) async throws -> String { try await bob.encrypt(text).cipher }
        let cText = try await bobEncrypt("Đúng rồi")
        let cQuote = try await bobEncrypt("Reply from Alice")
        let cName = try await bobEncrypt("Alice")
        let cOwner = try await bobEncrypt("gid-alice")
        await mgrAlice.setGlobalIdResolver { gid, candidates in
            gid == "gid-alice" && candidates.first == "alice_uid" ? ("alice_uid", "own") : nil
        }
        let quoted = await mgrAlice.decryptEnvelopeIfNeeded(ZaloJSONBox([
            "data": ["msgs": [[
                "msgId": "1002", "cliMsgId": "1002", "uidFrom": "bob_uid", "idTo": "alice_uid", "msgType": "chat.quote",
                "ts": 1_795_000_001_000, "paramsExt": ["platformType": 2], "content": cText,
                "quote": ["msg": cQuote, "fromD": cName, "gOwnerId": cOwner, "globalMsgId": 1001],
            ]]]
        ]), myUid: "alice_uid", store: storeAlice)
        let q = try #require(((quoted.dict["data"] as? [String: Any])?["msgs"] as? [[String: Any]])?.first?["quote"] as? [String: Any])
        #expect(q["msg"] as? String == "Reply from Alice")
        #expect(q["fromD"] as? String == "Alice")
        #expect(q["ownerId"] as? String == "alice_uid")
        #expect(q["gOwnerId"] == nil)
        // The parser then shows the local name ("Bạn" for our own message), not the sender's nickname for us.
        guard case .message(let parsed, _)? = ZaloWireParser.extractBatchEvents(quoted.dict, myUid: "alice_uid").first else {
            Issue.record("quote reply did not parse as a message"); return
        }
        #expect(parsed.quote?.senderName == "Bạn")
    }

    /// Extracts the raw binary payload of the first multipart part (`chunkContent`) from a `FakeZaloServer.HTTPRequest`.
    private static func extractMultipartPartBytes(from req: FakeZaloServer.HTTPRequest) -> Data? {
        guard let ct = req.header("content-type"),
              let bRange = ct.range(of: "boundary=") else {
            return nil
        }
        let boundary = String(ct[bRange.upperBound...]).trimmingCharacters(in: CharacterSet(charactersIn: "\" "))
        let sep = Data("\r\n\r\n".utf8)
        let closing = Data("\r\n--\(boundary)".utf8)
        guard let headerEnd = req.body.range(of: sep),
              let bodyEnd = req.body.range(of: closing, in: headerEnd.upperBound..<req.body.endIndex) else {
            return nil
        }
        return req.body.subdata(in: headerEnd.upperBound..<bodyEnd.lowerBound)
    }

    private static func extractQueryParam(_ name: String, from urlStr: String) -> String? {
        guard let qIdx = urlStr.firstIndex(of: "?") else { return nil }
        let query = String(urlStr[urlStr.index(after: qIdx)...])
        for pair in query.split(separator: "&") {
            let parts = pair.split(separator: "=", maxSplits: 1)
            if parts.count == 2, parts[0] == name {
                return String(parts[1])
            }
        }
        return nil
    }

    @Test("E2EE photo (16004), video (16012), video fallback (16005), AES-256-GCM round-trip, and fail-closed")
    func e2eePhotoAndVideoWireFormatRoundTripAndFailClosed() async throws {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-e2ee-media-wire-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        // Establish a real Signal session between Alice (ZaloE2EEManager) and Bob (a Rust peer).
        let storeAlice = try ZaloSQLiteStore(path: root.appendingPathComponent("history.sqlite3").path)
        let mgrAlice = ZaloE2EEManager()
        await mgrAlice.prepare(uid: "alice_uid", store: storeAlice)

        let aliceStoreJSON = try #require(try await storeAlice.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        let bob = try await RustSignalPeer.make(toward: "alice_uid", storeJSON: aliceStoreJSON)
        let bobCipher = try await bob.encrypt("Hi Alice").cipher
        _ = await mgrAlice.decryptEnvelopeIfNeeded(ZaloJSONBox([
            "data": ["msgs": [[
                "msgId": "1001", "cliMsgId": "1001", "uidFrom": "bob_uid", "idTo": "alice_uid",
                "msgType": "webchat", "ts": 1_795_000_000_000,
                "paramsExt": ["platformType": 2], "content": bobCipher,
            ]]]
        ]), myUid: "alice_uid", store: storeAlice)

        func bobDecrypt(_ cipher: String) async throws -> String { try await bob.decrypt(cipher) }

        let key = Data("0123456789abcdef".utf8)
        let failVideoForward = OSAllocatedUnfairLock<Bool>(initialState: false)
        struct RecordedReq: @unchecked Sendable {
            let path: String
            let query: String
            let payload: ZaloJSONBox
            let chunkBytes: Data?
        }
        let captured = OSAllocatedUnfairLock<[RecordedReq]>(initialState: [])

        let server = try FakeZaloServer { req in
            let box = ZaloJSONBox(req.decodeEncryptedParams(key: key) ?? [:])
            let chunk = Self.extractMultipartPartBytes(from: req)
            captured.withLock { $0.append(RecordedReq(path: req.path, query: req.query, payload: box, chunkBytes: chunk)) }

            switch req.path {
            case "/api/message/photo_original/upload":
                let eeType = box.dict["eeType"] as? String
                if eeType == "normal" {
                    return .json(200, ["error_code": 0, "data": [
                        "rawUrl": "https://cdn.example/e2ee_photo_thumb.jpg",
                        "normalUrl": "https://cdn.example/e2ee_photo_thumb.jpg",
                        "photoId": "88002",
                    ]])
                }
                return .json(200, ["error_code": 0, "data": [
                    "normalUrl": "https://cdn.example/e2ee_photo_normal.jpg",
                    "hdUrl": "https://cdn.example/e2ee_photo_hd.jpg",
                    "rawUrl": "https://cdn.example/e2ee_photo_raw.jpg",
                    "oriUrl": "https://cdn.example/e2ee_photo_ori.jpg",
                    "thumbUrl": "https://cdn.example/server_raw_thumb.jpg",
                    "photoId": "88001",
                ]])
            case "/api/e2ee/pc/message/photo":
                return .json(200, ["error_code": 0, "data": ["minGlobalMsgId": "77001"]])
            case "/api/message/video/file/upload":
                return .json(200, ["error_code": 0, "data": [
                    "fileId": "66001",
                    "fileUrl": "https://cdn.example/e2ee_video.mp4",
                ]])
            case "/api/message/video/thumb/upload":
                return .json(200, ["error_code": 0, "data": [
                    "thumbUrl": "https://cdn.example/e2ee_video_thumb.jpg",
                ]])
            case "/api/e2ee/pc/message/forward":
                if failVideoForward.withLock({ $0 }) {
                    return .json(200, ["error_code": 114, "error_message": "Forward rejected"])
                }
                return .json(200, ["error_code": 0, "data": ["minGlobalMsgId": "77002"]])
            case "/api/message/asyncfile/upload":
                return .json(200, ["error_code": 0, "data": [
                    "fileId": "66002",
                    "url": "https://cdn.example/e2ee_video_as_file.mp4",
                ]])
            case "/api/e2ee/pc/message/file":
                return .json(200, ["error_code": 0, "data": ["minGlobalMsgId": "77003"]])
            case "/api/e2ee/pc/key/get":
                return .json(200, ["error_code": 0, "data": [:]])
            default:
                return .json(404, ["error_code": -1])
            }
        }
        try await server.start()
        defer { server.stop() }

        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        let ws = ZaloWebSocket()
        let domains = server.domains(for: ["file", "chat_e2e", "e2ee"])
        var account = ZaloLoginAccount()
        account.userId = "alice_uid"
        await client.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: domains)

        // 1) E2EE Photo (cmd 16004): HD upload (`isE2EE: 1, eeType: "HD"`), thumb upload (`isE2EE: 1, eeType: "normal"`),
        //    /api/e2ee/pc/message/photo request shape, Signal decryption, and AES-256-GCM byte-for-byte round trip.
        let plainPNG = MediaRecorderTests.onePixelPNG
        let photoRes = try await client.uploadAndSendE2EEPhoto(
            convId: "bob_uid",
            fileName: "secret.png",
            plaintextData: plainPNG,
            width: 1,
            height: 1,
            e2eeManager: mgrAlice,
            store: storeAlice,
            webSocket: ws
        )
        #expect(photoRes.msgId == "77001")
        #expect(photoRes.url.hasPrefix("https://cdn.example/e2ee_photo_hd.jpg?e2esession="))

        let photoReqs = captured.withLock { $0 }
        let hdUpload = try #require(photoReqs.first(where: { $0.path == "/api/message/photo_original/upload" && ($0.payload.dict["eeType"] as? String) == "HD" }))
        let thumbUpload = try #require(photoReqs.first(where: { $0.path == "/api/message/photo_original/upload" && ($0.payload.dict["eeType"] as? String) == "normal" }))
        #expect(JSONLossless.int64(hdUpload.payload.dict["isE2EE"]) == 1)
        #expect(JSONLossless.int64(thumbUpload.payload.dict["isE2EE"]) == 1)
        let uploadedPhotoBytes = try #require(hdUpload.chunkBytes)
        let uploadedThumbBytes = try #require(thumbUpload.chunkBytes)
        #expect(uploadedPhotoBytes != plainPNG)

        let sendPhotoReq = try #require(photoReqs.first(where: { $0.path == "/api/e2ee/pc/message/photo" }))
        #expect(JSONLossless.int64(sendPhotoReq.payload.dict["destType"]) == 3)
        #expect(JSONLossless.string(sendPhotoReq.payload.dict["threadId"]) == "bob_uid")
        let photoListStr = try #require(sendPhotoReq.payload.dict["listParams"] as? String)
        let photoList = try #require(try JSONSerialization.jsonObject(with: Data(photoListStr.utf8)) as? [[String: Any]])
        let photoEntry = try #require(photoList.first)
        #expect(photoEntry["toId"] as? String == "bob_uid")
        #expect(JSONLossless.int64(photoEntry["platform"]) == 2)
        #expect(JSONLossless.int64(photoEntry["photoId"]) == 88001)

        func decryptFromURL(_ urlStr: String, ciphertext: Data) throws -> Data {
            guard let parsedURL = URL(string: urlStr),
                  let mediaURL = ZaloMediaURL.parse(parsedURL),
                  case .stream(let stream) = mediaURL.encryption else {
                throw NSError(domain: "E2EETest", code: 1, userInfo: [NSLocalizedDescriptionKey: "Expected valid SecureStream"])
            }
            return try stream.decrypt(ciphertext)
        }

        // Bob decrypts the Signal ciphers embedded in URLs + prmE2EE, then AES-256-GCM decrypts uploaded photo & thumb.
        let hdUrlStr = try #require(photoEntry["hdUrl"] as? String)
        let thumbUrlStr = try #require(photoEntry["thumbUrl"] as? String)
        let normalUrlStr = try #require(photoEntry["normalUrl"] as? String)
        let encHdKey = try #require(Self.extractQueryParam("e2esession", from: hdUrlStr))
        let encThumbKey = try #require(Self.extractQueryParam("e2esession", from: thumbUrlStr))
        let encNormalKey = try #require(Self.extractQueryParam("e2esession", from: normalUrlStr))
        let decDesc = try await bobDecrypt(try #require(photoEntry["desc"] as? String))
        let decPhotoParams = try await bobDecrypt(try #require(photoEntry["prmE2EE"] as? String))
        let decThumbSession = try await bobDecrypt(encThumbKey)
        let decNormalSession = try await bobDecrypt(encNormalKey)
        let decHdSession = try await bobDecrypt(encHdKey)
        #expect(decDesc == "")
        #expect(decNormalSession == decHdSession)
        #expect(decThumbSession != decHdSession)
        let photoParamsObj = try #require(JSONLossless.parseObject(Data(decPhotoParams.utf8)))
        #expect(JSONLossless.int64(photoParamsObj["width"]) == 1)
        #expect(JSONLossless.int64(photoParamsObj["height"]) == 1)
        #expect(photoParamsObj["hd"] as? String == "https://cdn.example/e2ee_photo_hd.jpg?e2esession=\(decHdSession)")

        let recoveredPNG = try decryptFromURL("https://cdn.example/e2ee_photo_hd.jpg?e2esession=\(decHdSession)", ciphertext: uploadedPhotoBytes)
        #expect(recoveredPNG == plainPNG)

        let recoveredThumb = try decryptFromURL("https://cdn.example/e2ee_photo_thumb.jpg?e2esession=\(decThumbSession)", ciphertext: uploadedThumbBytes)
        #expect(recoveredThumb.starts(with: [0xFF, 0xD8, 0xFF]))

        // 2) E2EE Video (cmd 16012, msgType 5): video & thumb upload (`isE2EE: 1`),
        //    /api/e2ee/pc/message/forward request shape, Signal decryption, and AES-256-GCM round trip.
        captured.withLock { $0.removeAll() }
        let plainVideo = Data((0..<4096).map { UInt8(($0 * 31) & 0xFF) })
        let plainVideoThumb = Data([0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01])
        let vidRes = try await client.uploadAndSendE2EEVideo(
            convId: "bob_uid",
            fileName: "clip.mp4",
            plaintextData: plainVideo,
            thumbnailData: plainVideoThumb,
            durationMs: 4200,
            width: 1280,
            height: 720,
            e2eeManager: mgrAlice,
            store: storeAlice,
            webSocket: ws
        )
        #expect(vidRes.msgId == "77002")
        #expect(vidRes.url.hasPrefix("https://cdn.example/e2ee_video.mp4?e2esession="))
        #expect(vidRes.thumbUrl.hasPrefix("https://cdn.example/e2ee_video_thumb.jpg?e2esession="))

        let vidReqs = captured.withLock { $0 }
        let vidUpload = try #require(vidReqs.first(where: { $0.path == "/api/message/video/file/upload" }))
        let vidThumbUpload = try #require(vidReqs.first(where: { $0.path == "/api/message/video/thumb/upload" }))
        #expect(JSONLossless.int64(vidUpload.payload.dict["isE2EE"]) == 1)
        #expect(JSONLossless.int64(vidThumbUpload.payload.dict["isE2EE"]) == 1)
        let uploadedVidBytes = try #require(vidUpload.chunkBytes)
        let uploadedVidThumbBytes = try #require(vidThumbUpload.chunkBytes)
        #expect(uploadedVidBytes != plainVideo)
        #expect(uploadedVidThumbBytes != plainVideoThumb)

        let fwdReq = try #require(vidReqs.first(where: { $0.path == "/api/e2ee/pc/message/forward" }))
        #expect(JSONLossless.int64(fwdReq.payload.dict["msgType"]) == 5)
        #expect(JSONLossless.int64(fwdReq.payload.dict["destType"]) == 3)
        #expect(JSONLossless.string(fwdReq.payload.dict["threadId"]) == "bob_uid")
        let fwdListStr = try #require(fwdReq.payload.dict["listParams"] as? String)
        let fwdList = try #require(try JSONSerialization.jsonObject(with: Data(fwdListStr.utf8)) as? [[String: Any]])
        let fwdEntry = try #require(fwdList.first)
        let msgInfoStr = try #require(fwdEntry["msgInfo"] as? String)
        let msgInfo = try #require(JSONLossless.parseObject(Data(msgInfoStr.utf8)))
        let vidUrlStr = try #require(msgInfo["videoUrl"] as? String)
        let vidThumbUrlStr = try #require(msgInfo["thumbUrl"] as? String)
        let decVidTitle = try await bobDecrypt(try #require(msgInfo["title"] as? String))
        let decVidSession = try await bobDecrypt(try #require(Self.extractQueryParam("e2esession", from: vidUrlStr)))
        let decVidThumbSession = try await bobDecrypt(try #require(Self.extractQueryParam("e2esession", from: vidThumbUrlStr)))
        let decVidParams = try await bobDecrypt(try #require(msgInfo["prmE2EE"] as? String))
        #expect(decVidTitle == "")
        #expect(decVidSession != decVidThumbSession)
        let vidParamsObj = try #require(JSONLossless.parseObject(Data(decVidParams.utf8)))
        #expect(JSONLossless.int64(vidParamsObj["duration"]) == 4200)
        #expect(JSONLossless.int64(vidParamsObj["video_width"]) == 1280)
        #expect(JSONLossless.int64(vidParamsObj["video_height"]) == 720)
        #expect(JSONLossless.int64(vidParamsObj["fileSize"]) == Int64(plainVideo.count))

        #expect(try decryptFromURL("https://cdn.example/e2ee_video.mp4?e2esession=\(decVidSession)", ciphertext: uploadedVidBytes) == plainVideo)
        #expect(try decryptFromURL("https://cdn.example/e2ee_video_thumb.jpg?e2esession=\(decVidThumbSession)", ciphertext: uploadedVidThumbBytes) == plainVideoThumb)

        // 3) E2EE Video fallback (cmd 16005) when 16012 rejects: falls back to /api/e2ee/pc/message/file, NEVER plaintext.
        captured.withLock { $0.removeAll() }
        failVideoForward.withLock { $0 = true }
        let fbRes = try await client.uploadAndSendE2EEVideo(
            convId: "bob_uid",
            fileName: "fallback.mp4",
            plaintextData: plainVideo,
            thumbnailData: plainVideoThumb,
            durationMs: 2000,
            width: 640,
            height: 360,
            e2eeManager: mgrAlice,
            store: storeAlice,
            webSocket: ws
        )
        #expect(fbRes.msgId == "77003")
        #expect(fbRes.url.hasPrefix("https://cdn.example/e2ee_video_as_file.mp4?e2esession="))
        let fbReqs = captured.withLock { $0 }
        #expect(!fbReqs.contains(where: { $0.path == "/api/message/forward" || $0.path == "/api/message/asyncfile/msg" }))
        let asyncUp = try #require(fbReqs.first(where: { $0.path == "/api/message/asyncfile/upload" }))
        #expect(JSONLossless.int64(asyncUp.payload.dict["isE2EE"]) == 1)
        let fileSendReq = try #require(fbReqs.first(where: { $0.path == "/api/e2ee/pc/message/file" }))
        let fileListStr = try #require(fileSendReq.payload.dict["listParams"] as? String)
        let fileList = try #require(try JSONSerialization.jsonObject(with: Data(fileListStr.utf8)) as? [[String: Any]])
        let fileEntry = try #require(fileList.first)
        let fileUrlStr = try #require(fileEntry["fileUrl"] as? String)
        let decFileSession = try await bobDecrypt(try #require(Self.extractQueryParam("e2esession", from: fileUrlStr)))
        let decFileParams = try await bobDecrypt(try #require(fileEntry["prmE2EE"] as? String))
        let decFileName = try await bobDecrypt(try #require(fileEntry["fileName"] as? String))
        #expect(decFileName == "fallback.mp4")
        #expect(decFileParams.contains("\"fileExt\":\"mp4\""))
        let uploadedAsyncBytes = try #require(asyncUp.chunkBytes)
        #expect(try decryptFromURL("https://cdn.example/e2ee_video_as_file.mp4?e2esession=\(decFileSession)", ciphertext: uploadedAsyncBytes) == plainVideo)

        // 4) Fail-closed when recipient has no E2EE session: zero upload/send requests leave the device.
        captured.withLock { $0.removeAll() }
        do {
            _ = try await client.uploadAndSendE2EEPhoto(
                convId: "no_session_peer",
                fileName: "secret.png",
                plaintextData: plainPNG,
                width: 1,
                height: 1,
                e2eeManager: mgrAlice,
                store: storeAlice,
                webSocket: ws
            )
            Issue.record("Expected uploadAndSendE2EEPhoto to fail closed without a session")
        } catch is ZaloSessionError {
            // expected
        }
        do {
            _ = try await client.uploadAndSendE2EEVideo(
                convId: "no_session_peer",
                fileName: "secret.mp4",
                plaintextData: plainVideo,
                thumbnailData: plainVideoThumb,
                durationMs: 1000,
                width: 640,
                height: 360,
                e2eeManager: mgrAlice,
                store: storeAlice,
                webSocket: ws
            )
            Issue.record("Expected uploadAndSendE2EEVideo to fail closed without a session")
        } catch is ZaloSessionError {
            // expected
        }
        let failClosedPaths = captured.withLock { $0.map(\.path) }
        #expect(!failClosedPaths.contains(where: { $0.contains("upload") || $0.contains("/message/photo") || $0.contains("/message/forward") || $0.contains("/message/file") }))
    }
}
