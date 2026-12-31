import Testing
import Foundation
@testable import Olaz

/// Wave 6c (ADR-015): Rust Signal engine in shadow mode and as the authoritative backend, driven through
/// `ZaloE2EEManager` with synthetic test keys and a real JavaScriptCore peer. No network, no user data.
private final class LogBox: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [String] = []
    func append(_ line: String) { lock.withLock { items.append(line) } }
    var lines: [String] { lock.withLock { items } }
}

private let aliceUid = "alice_uid"
private let bobUid = "bob_uid"

/// A JS peer ("Bob", PC device 2) that can encrypt to Alice's PC bundle and decrypt her ciphers.
/// `uid: aliceUid` makes it Alice's own other device (an own-device copy).
private struct JSPeer {
    let rt: JSRuntime
    var uid = bobUid

    static func make(toward aliceStoreJSON: String, uid: String = bobUid) async throws -> JSPeer {
        let rt = try JSRuntime(name: "test-bob-6c")
        try await rt.loadModule("vendor/libsignal-protocol.js")
        try await rt.loadModule("zalo-e2ee.js")
        _ = try await rt.callAsync("ZaloE2EE.pc.initOrRestore", [.string(uid), .string("")])
        let parsed = try #require(JSONLossless.parseObject(Data(aliceStoreJSON.utf8)))
        let spk = try #require((parsed["signedPreKeys"] as? [String: Any])?["1"] as? [String: Any])
        // The lowest one-time prekey still unused (an earlier peer consumed id 1).
        let preKeys = try #require(parsed["preKeys"] as? [String: Any])
        let pkId = try #require(preKeys.keys.compactMap(Int.init).min())
        let pk = try #require(preKeys[String(pkId)] as? [String: Any])
        let identity = try #require(parsed["identity"] as? [String: Any])
        let regId = try #require(parsed["registrationId"])
        let bundle = ZaloE2EEManager.nativeToJSValue([
            "deviceId": 2,
            "preKey": [
                "iKey": ["id": regId, "key": identity["pubKey"] as Any],
                "signature": spk["signature"] as Any,
                "spKey": ["id": 1, "key": spk["pubKey"] as Any],
            ],
            "opKey": ["id": pkId, "key": pk["pubKey"] as Any],
        ])
        let res = try await rt.callAsync(
            "ZaloE2EE.pc.processPreKeyBundle", [.string(uid), .string(aliceUid), .number(2), bundle])
        #expect(res["ok"]?.boolValue == true)
        return JSPeer(rt: rt, uid: uid)
    }

    func encrypt(_ text: String) async throws -> (cipher: String, type: Int) {
        let r = try await rt.callAsync(
            "ZaloE2EE.pc.encryptCipher",
            [.string(uid), .string(aliceUid), .number(2), .string(text), .string("string")])
        return (try #require(r["cipher"]?.stringValue), try #require(r["type"]?.intValue))
    }

    func decrypt(_ cipher: String) async throws -> String? {
        let r = try await rt.callAsync(
            "ZaloE2EE.pc.decryptCipher",
            [.string(bobUid), .string(aliceUid), .number(2), .string(cipher), .string("string")])
        return r["text"]?.stringValue
    }
}

/// `from: "0"` is how an own-device copy arrives (the sender is this account).
private func envelope(_ cipher: String, id: Int, from: String = bobUid, platformType: Int = 2) -> ZaloJSONBox {
    ZaloJSONBox([
        "data": [
            "msgs": [[
                "msgId": "\(id)", "cliMsgId": "\(id)", "uidFrom": from, "idTo": aliceUid,
                "msgType": "webchat", "ts": 1_795_000_000_000 + id, "paramsExt": ["platformType": platformType],
                "content": cipher,
            ]]
        ]
    ])
}

private func content(_ box: ZaloJSONBox) -> String? {
    let msgs = (box.dict["data"] as? [String: Any])?["msgs"] as? [[String: Any]]
    return msgs?.first?["content"] as? String
}

/// Alice's side of the conversation on `mgr`: Bob opens with a prekey message, Alice replies, Bob replies.
/// Returns Bob and the three plaintexts Alice saw.
private func converse(_ mgr: ZaloE2EEManager, store: ZaloSQLiteStore, idBase: Int) async throws -> JSPeer {
    await mgr.prepare(uid: aliceUid, store: store)
    let aliceJSON = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
    let bob = try await JSPeer.make(toward: aliceJSON)

    let first = try await bob.encrypt("Hello Alice! secret-A")
    #expect(first.type == 3)
    let d1 = await mgr.decryptEnvelopeIfNeeded(envelope(first.cipher, id: idBase + 1), myUid: aliceUid, store: store)
    #expect(content(d1) == "Hello Alice! secret-A")

    let out = await mgr.encryptTextMessage(
        peerUid: bobUid, myUid: aliceUid, text: "Reply secret-B", quoteText: nil, store: store)
    #expect(out.count == 1 && out[0].platform == 2 && out[0].ciphers.count == 1)
    #expect(try await bob.decrypt(out[0].ciphers[0]) == "Reply secret-B")

    let second = try await bob.encrypt("Second secret-C")
    #expect(second.type == 1)
    let d2 = await mgr.decryptEnvelopeIfNeeded(envelope(second.cipher, id: idBase + 2), myUid: aliceUid, store: store)
    #expect(content(d2) == "Second secret-C")
    return bob
}

@Suite(.serialized) struct RustE2EEModeTests {
    private static func makeTempStore() throws -> (dir: URL, store: ZaloSQLiteStore) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-mode-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let store = try ZaloSQLiteStore(path: dir.appendingPathComponent("history.sqlite3").path)
        return (dir, store)
    }

    @Test func shadowModeCountsMatchesAndNeverWrites() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let log = LogBox()
        let mgr = ZaloE2EEManager(mode: .shadow, logSink: { log.append($0) })
        _ = try await converse(mgr, store: store, idBase: 100)
        await mgr.shadowStats.waitUntilIdle()

        let snap = mgr.shadowStats.snapshot
        #expect(snap.matches == 2)  // one prekey, one whisper
        #expect(snap.mismatches == 0)
        #expect(snap.errors == 0)
        #expect(await mgr.activeMode == .shadow)
        #expect(await !mgr.debugHasRustStore)

        // JS stayed the only writer: the persisted JSON is exactly what JS exports now.
        let persisted = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        #expect(persisted == (await mgr.debugExportJSStore()))

        // Shapes only: no plaintext, cipher, uid, key material in any line.
        let shadowLines = log.lines.filter { $0.hasPrefix("e2ee-shadow:") && !$0.hasPrefix("e2ee-shadow: lifetime") }
        #expect(shadowLines.count == 2)
        #expect(shadowLines.contains("e2ee-shadow: match type=prekey"))
        #expect(shadowLines.contains("e2ee-shadow: match type=whisper"))
        let all = log.lines.joined(separator: "\n")
        for secret in ["secret-", "Hello", "Reply", bobUid, aliceUid] {
            #expect(!all.contains(secret))
        }
    }

    @Test func switchModeIsAuthoritativeAndJSCanReadItsStore() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let log = LogBox()
        let mgr = ZaloE2EEManager(mode: .authoritative, logSink: { log.append($0) })
        let bob = try await converse(mgr, store: store, idBase: 200)
        #expect(await mgr.activeMode == .authoritative)
        #expect(await mgr.debugHasRustStore)
        #expect(await mgr.debugExportJSStore() == nil)  // the JS runtime was never loaded
        #expect(mgr.shadowStats.snapshot == E2EEShadowStats.Snapshot())

        // Rust wrote the same preference key, in the shape JS restores.
        let persisted = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        let json = try #require(JSONLossless.parseObject(Data(persisted.utf8)))
        #expect(json["version"] as? Int == 1)
        let probe = try JSRuntime(name: "test-js-reader")
        try await probe.loadModule("vendor/libsignal-protocol.js")
        try await probe.loadModule("zalo-e2ee.js")
        let restored = try await probe.callAsync("ZaloE2EE.pc.initOrRestore", [.string(aliceUid), .string(persisted)])
        #expect(restored["restored"]?.boolValue == true)
        let sessions = try await probe.callAsync("ZaloE2EE.pc.listSessions", [.string(aliceUid), .string(bobUid)])
        #expect(sessions.arrayValue?.contains { $0["deviceId"]?.intValue == 2 } == true)

        // A sticker-style uint32 batch also goes through Rust.
        let sticker = await mgr.encryptStickerMessage(
            peerUid: bobUid, myUid: aliceUid, stickerId: 55123, cateId: 88, store: store)
        #expect(sticker.count == 1 && sticker[0].ciphers.count == 3)
        let n = try await bob.rt.callAsync("ZaloE2EE.pc.decryptCipher", [
            .string(bobUid), .string(aliceUid), .number(2), .string(sticker[0].ciphers[0]), .string("uint32"),
        ])
        #expect(n["number"]?.intValue == 55123)
        #expect(!log.lines.joined().contains("secret-"))
    }

    @Test func switchingOffLetsJSContinueFromTheRustWrittenStore() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let rustMgr = ZaloE2EEManager(mode: .authoritative, logSink: { _ in })
        let bob = try await converse(rustMgr, store: store, idBase: 300)

        // Flag off: a fresh manager (JS only) restores from what Rust persisted.
        let jsMgr = ZaloE2EEManager(mode: .off, logSink: { _ in })
        await jsMgr.prepare(uid: aliceUid, store: store)
        #expect(await !jsMgr.debugHasRustStore)

        let third = try await bob.encrypt("Third secret-D")
        let d3 = await jsMgr.decryptEnvelopeIfNeeded(envelope(third.cipher, id: 303), myUid: aliceUid, store: store)
        #expect(content(d3) == "Third secret-D")

        let out = await jsMgr.encryptTextMessage(
            peerUid: bobUid, myUid: aliceUid, text: "JS reply secret-E", quoteText: nil, store: store)
        #expect(out.count == 1)
        #expect(try await bob.decrypt(out[0].ciphers[0]) == "JS reply secret-E")

        // And back on: Rust reads the JS-rewritten store and keeps going.
        let rustAgain = ZaloE2EEManager(mode: .authoritative, logSink: { _ in })
        let fourth = try await bob.encrypt("Fourth secret-F")
        let d4 = await rustAgain.decryptEnvelopeIfNeeded(envelope(fourth.cipher, id: 304), myUid: aliceUid, store: store)
        #expect(content(d4) == "Fourth secret-F")
    }

    @Test func corruptSavedStoreFallsBackToJSWithoutOverwriting() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        try await store.setPreferenceString(key: ZaloE2EEManager.storePrefKey, value: "{not json at all")
        let log = LogBox()
        let mgr = ZaloE2EEManager(mode: .authoritative, logSink: { log.append($0) })
        await mgr.prepare(uid: aliceUid, store: store)
        #expect(await !mgr.debugHasRustStore)
        #expect(await mgr.activeMode == .off)
        #expect(log.lines.contains { $0.hasPrefix("e2ee: rust init failed kind=") })
    }

    @Test func modeResolutionHonoursFlags() throws {
        let suite = "olaz.test.e2eeRust.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        #expect(E2EERustMode.resolve(env: [:], defaults: defaults) == .authoritative)
        #expect(E2EERustMode.resolve(env: ["OLAZ_E2EE_RUST": "1"], defaults: defaults) == .authoritative)
        #expect(E2EERustMode.resolve(env: ["OLAZ_E2EE_RUST": "0"], defaults: defaults) == .shadow)
        defaults.set(true, forKey: E2EERustMode.defaultsKey)
        #expect(E2EERustMode.resolve(env: [:], defaults: defaults) == .authoritative)
        defaults.set(false, forKey: E2EERustMode.defaultsKey)
        #expect(E2EERustMode.resolve(env: [:], defaults: defaults) == .shadow)
    }

    /// The launch call and the first envelopes prepare at once: one load, and the identity in memory
    /// is the one saved.
    @Test(arguments: [E2EERustMode.off, .authoritative])
    func concurrentFirstPreparesLoadOnce(mode: E2EERustMode) async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let log = LogBox()
        let mgr = ZaloE2EEManager(mode: mode, logSink: { log.append($0) })
        await mgr.prepare(uid: aliceUid, store: nil)
        #expect(await mgr.localRegistrationId() == 0)  // no store yet, no identity
        await withTaskGroup(of: Void.self) { group in
            for _ in 0..<8 { group.addTask { await mgr.prepare(uid: aliceUid, store: store) } }
        }
        let saved = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        let savedId = JSONLossless.int64(JSONLossless.parseObject(Data(saved.utf8))?["registrationId"])
        let loadedId = await mgr.localRegistrationId()
        #expect(loadedId > 0)
        #expect(savedId == Int64(loadedId))
        #expect(log.lines.filter { $0.hasPrefix("e2ee: rust authoritative restored=") }.count == (mode == .authoritative ? 1 : 0))
    }

    @Test func shadowComparatorClassifiesWithoutLeakingValues() {
        let text = Data("hello".utf8)
        #expect(E2EEShadow.classify(js: .plain(text), rust: .success(text), format: "string") == .match)
        #expect(E2EEShadow.classify(js: .plain(text), rust: .success(Data("other".utf8)), format: "string")
            == .mismatch(reason: "plaintext_differs"))
        #expect(E2EEShadow.classify(js: .failed, rust: .success(text), format: "string")
            == .mismatch(reason: "js_failed_rust_ok"))
        #expect(E2EEShadow.classify(js: .failed, rust: .failure(CancellationError()), format: "string") == .bothFailed)
        #expect(E2EEShadow.classify(js: .plain(text), rust: .failure(CancellationError()), format: "string")
            == .mismatch(reason: "rust_error_other"))
        #expect(E2EEShadow.classify(js: E2EEShadow.jsPlain(number: 55123),
                                    rust: .success(Data([0x53, 0xd7, 0, 0, 9, 9])), format: "uint32") == .match)
        let line = E2EEShadow.logLine(.mismatch(reason: "plaintext_differs"), type: "whisper")
        #expect(line == "e2ee-shadow: mismatch type=whisper reason=plaintext_differs")
        #expect(E2EEShadow.logLine(.bothFailed, type: "prekey") == nil)
        #expect(E2EEShadow.cipherType("AzMohGkIATAB") == "prekey")
        #expect(E2EEShadow.cipherType("ATMKIQUmoM6y") == "whisper")

        let stats = E2EEShadowStats()
        for v: E2EEShadowVerdict? in [.match, .match, .mismatch(reason: "x"), .bothFailed, nil] {
            #expect(stats.tryBegin(bucket: "peer.whisper"))
            _ = stats.finish(v, bucket: "peer.whisper")
        }
        #expect(stats.snapshot == .init(matches: 2, mismatches: 1, errors: 1, skipped: 0, bothFailed: 1))
        for _ in 0..<E2EEShadowStats.maxInFlight { #expect(stats.tryBegin(bucket: "peer.whisper")) }
        #expect(!stats.tryBegin(bucket: "peer.whisper"))
        #expect(stats.snapshot.skipped == 1)
        #expect(E2EEShadow.bucket(own: false, cipher: "AzMohGkIATAB") == "peer.prekey")
        #expect(E2EEShadow.bucket(own: true, cipher: "ATMKIQUmoM6y") == "own.whisper")
    }

    // MARK: Lifetime evidence (U0b phase 1)

    private static func tempLifetimeURL() throws -> (dir: URL, url: URL) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-lifetime-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return (dir, dir.appendingPathComponent(E2EEShadowLifetime.fileName))
    }

    @Test func lifetimeRecordsPerBucketAndDecodesTolerantly() throws {
        var lt = E2EEShadowLifetime()
        let t0 = Date(timeIntervalSince1970: 1_795_000_000)
        lt.record(.match, bucket: "peer.prekey", at: t0)
        lt.record(.match, bucket: "peer.whisper", at: t0.addingTimeInterval(60))
        lt.record(.mismatch(reason: "rust_error_crypto_protocol_invalidmessage"), bucket: "own.whisper", at: t0.addingTimeInterval(120))
        lt.record(nil, bucket: "own.prekey", at: t0.addingTimeInterval(180))
        lt.record(.bothFailed, bucket: "peer.whisper", at: t0.addingTimeInterval(240))
        lt.recordSkip(bucket: "peer.whisper")

        #expect(lt.buckets["peer.prekey"] == .init(matches: 1))
        #expect(lt.buckets["peer.whisper"] == .init(matches: 1, bothFailed: 1, skipped: 1))
        #expect(lt.buckets["own.whisper"] == .init(mismatches: 1))
        #expect(lt.buckets["own.prekey"] == .init(errors: 1))
        #expect(lt.mismatchReasons == ["rust_error_crypto_protocol_invalidmessage": 1])
        #expect(lt.totals == .init(matches: 2, mismatches: 1, errors: 1, bothFailed: 1, skipped: 1))
        #expect(lt.events == 5)
        #expect(lt.since == "2026-11-18T11:06:40Z")
        #expect(lt.last == "2026-11-18T11:10:40Z")
        #expect(lt.lastMismatch == "2026-11-18T11:08:40Z")

        let encoded = try JSONEncoder().encode(lt)
        #expect(try JSONDecoder().decode(E2EEShadowLifetime.self, from: encoded) == lt)
        // Older or partial files decode with zero defaults instead of being dropped.
        #expect(try JSONDecoder().decode(E2EEShadowLifetime.self, from: Data("{}".utf8)) == E2EEShadowLifetime())
        let partial = try JSONDecoder().decode(
            E2EEShadowLifetime.self, from: Data(#"{"buckets":{"peer.prekey":{"matches":3}}}"#.utf8))
        #expect(partial.buckets["peer.prekey"] == .init(matches: 3))

        let line = lt.summaryLine
        #expect(line.hasPrefix("e2ee-shadow: lifetime matches=2 mismatches=1 errors=1 bothFailed=1 skipped=1 "))
        for bucket in ["peer.prekey=m1/x0/e0", "peer.whisper=m1/x0/e0", "own.prekey=m0/x0/e1", "own.whisper=m0/x1/e0"] {
            #expect(line.contains(bucket))
        }
        #expect(line.contains("reasons=rust_error_crypto_protocol_invalidmessage:1"))
        #expect(line.contains("since=2026-11-18T11:06:40Z last=2026-11-18T11:10:40Z"))
        // Every standard bucket is listed even before it has events.
        #expect(E2EEShadowLifetime().summaryLine
            == "e2ee-shadow: lifetime matches=0 mismatches=0 errors=0 bothFailed=0 skipped=0 "
            + "peer.prekey=m0/x0/e0 peer.whisper=m0/x0/e0 own.prekey=m0/x0/e0 own.whisper=m0/x0/e0 reasons=- since=- last=-")
    }

    @Test func lifetimeSurvivesRestartAndLogsPeriodically() throws {
        let (dir, url) = try Self.tempLifetimeURL()
        defer { try? FileManager.default.removeItem(at: dir) }

        let first = E2EEShadowStats()
        #expect(first.attachLifetime(at: url)?.hasPrefix("e2ee-shadow: lifetime matches=0 ") == true)
        #expect(first.attachLifetime(at: url) == nil)  // same file: no reload, no second line
        for verdict: E2EEShadowVerdict in [.match, .match, .mismatch(reason: "plaintext_differs")] {
            #expect(first.tryBegin(bucket: "peer.whisper"))
            _ = first.finish(verdict, bucket: "peer.whisper")
        }
        #expect(FileManager.default.fileExists(atPath: url.path))

        // A new launch reads the file and keeps counting.
        let second = E2EEShadowStats()
        let launchLine = try #require(second.attachLifetime(at: url))
        #expect(launchLine.hasPrefix("e2ee-shadow: lifetime matches=2 mismatches=1 "))
        #expect(second.snapshot == E2EEShadowStats.Snapshot())  // per-launch counters start at zero
        var periodic: [Int] = []
        for i in 4...(2 * E2EEShadowLifetime.logEvery) {
            #expect(second.tryBegin(bucket: "peer.prekey"))
            if second.finish(.match, bucket: "peer.prekey") != nil { periodic.append(i) }
        }
        #expect(periodic == [E2EEShadowLifetime.logEvery, 2 * E2EEShadowLifetime.logEvery])
        let reread = try #require(E2EEShadowLifetime.load(from: url))
        #expect(reread.totals.matches == 2 * E2EEShadowLifetime.logEvery - 1)
        #expect(reread.totals.mismatches == 1)

        // After detaching (logout) nothing more is written to that account's file.
        second.detachLifetime()
        #expect(second.tryBegin(bucket: "peer.prekey"))
        _ = second.finish(.match, bucket: "peer.prekey")
        #expect(E2EEShadowLifetime.load(from: url) == reread)

        // A corrupt file starts a fresh record instead of failing the launch.
        try Data("{not json".utf8).write(to: url)
        #expect(E2EEShadowStats().attachLifetime(at: url)?.hasPrefix("e2ee-shadow: lifetime matches=0 ") == true)
    }

    /// A cipher no device can open logs why and what the Mac already holds, never ids or text.
    @Test(arguments: [
        (E2EERustMode.shadow, "peer.whisper 2:duplicate 0:no_session 1:no_session"),
        (.authoritative, "peer.whisper 2:crypto_protocol_duplicatedmessage 0:crypto_protocol_sessionnotfound 1:crypto_protocol_sessionnotfound"),
    ])
    func repeatedMessageLogsWhyAndWhetherItIsStored(mode: E2EERustMode, failed: String) async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let log = LogBox()
        let mgr = ZaloE2EEManager(mode: mode, logSink: { log.append($0) })
        let bob = try await converse(mgr, store: store, idBase: 500)
        let third = try await bob.encrypt("Third secret-H")
        let box = envelope(third.cipher, id: 503)
        let opened = await mgr.decryptEnvelopeIfNeeded(box, myUid: aliceUid, store: store)
        #expect(content(opened) == "Third secret-H")
        #expect(!log.lines.contains { $0.hasPrefix("e2ee: undecryptable") })

        for (status, stored) in [(nil, "no"), ("e2ee_locked", "locked"), ("sent", "readable")] as [(String?, String)] {
            if let status {
                try await store.saveMessages([StoredMessage(
                    id: "503", convId: bobUid, clientId: "503", senderId: bobUid, senderName: "", senderAvatar: "",
                    isMine: false, text: "Third secret-H", kindTag: "text", tsMs: 1_795_000_000_503, status: status,
                    rawJSONData: Data("{}".utf8))])
            }
            let again = await mgr.decryptEnvelopeIfNeeded(box, myUid: aliceUid, store: store)
            #expect(content(again) == third.cipher)
            let line = log.lines.last { $0.hasPrefix("e2ee: undecryptable") }
            #expect(line == "e2ee: undecryptable stored=\(stored) failed=[\(failed)]")
        }
        await mgr.shadowStats.waitUntilIdle()
        let all = log.lines.joined(separator: "\n")
        for secret in ["secret-", bobUid, aliceUid, third.cipher] {
            #expect(!all.contains(secret))
        }
    }

    /// Every field of a link card has its own cipher. Sent again after a launch, it no longer decrypts and must not
    /// replace the card already read, nor show its cipher.
    @Test(arguments: [E2EERustMode.shadow, .authoritative])
    func linkCardIsReadAndSurvivesBeingSentAgain(mode: E2EERustMode) async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let mgr = ZaloE2EEManager(mode: mode, logSink: { _ in })
        let bob = try await converse(mgr, store: store, idBase: 600)
        let text = "Lịch hẹn\nXem tại https://example.com/a"
        let box = ZaloJSONBox(["data": ["msgs": [[
            "msgId": "603", "cliMsgId": "603", "uidFrom": bobUid, "idTo": aliceUid,
            "msgType": "chat.recommended", "ts": 1_795_000_000_603, "paramsExt": ["platformType": 2],
            "content": [
                "action": "recommened.link", "thumb": "",
                "href": try await bob.encrypt("https://example.com/a").cipher,
                "title": try await bob.encrypt(text).cipher,
                "description": try await bob.encrypt("Mô tả").cipher,
                "params": try await bob.encrypt(#"{"mediaTitle":"Trang mẫu","src":"example.com"}"#).cipher,
            ],
        ] as [String: Any]]]])

        for locked in [false, true] {
            let opened = await mgr.decryptEnvelopeIfNeeded(box, myUid: aliceUid, store: store)
            let raw = try #require(((opened.dict["data"] as? [String: Any])?["msgs"] as? [[String: Any]])?.first)
            guard case .message(let msg, let stored) = ZaloWireParser.parseWireMessage(raw, myUid: aliceUid) else {
                Issue.record("Expected a message"); return
            }
            #expect(stored.status == (locked ? "e2ee_locked" : "sent"))
            if locked {
                guard case .placeholder = msg.kind else { Issue.record("Expected a placeholder, got \(msg.kind)"); return }
            }
            try await store.saveMessages([stored])
            let row = try #require(try await store.message(convId: bobUid, idOrClientId: "603"))
            #expect(row.text == text)
            #expect(row.kindTag == "link")
            #expect(row.status == "sent")
        }
    }

    @Test func jsErrorKindNeverCarriesTheMessage() {
        #expect(E2EEShadow.jsErrorKind("Message key not found, 0 0 0 0 0") == "duplicate")
        #expect(E2EEShadow.jsErrorKind("No record for device 123_0.0") == "no_session")
        #expect(E2EEShadow.jsErrorKind("Bad MAC") == "bad_mac")
        #expect(E2EEShadow.jsErrorKind("something about 123_0.0") == "other")
        #expect(E2EEShadow.jsErrorKind(nil) == "js_call")
    }

    @Test func shadowModePersistsLifetimeNextToTheAccountStore() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let log = LogBox()
        let mgr = ZaloE2EEManager(mode: .shadow, logSink: { log.append($0) })
        _ = try await converse(mgr, store: store, idBase: 400)

        // Own-device copy: Alice's other device ("0" sender) opens a session to this PC and sends.
        let aliceJSON = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        let phone = try await JSPeer.make(toward: aliceJSON, uid: aliceUid)
        let own = try await phone.encrypt("Own copy secret-G")
        let d3 = await mgr.decryptEnvelopeIfNeeded(
            envelope(own.cipher, id: 403, from: "0", platformType: 1), myUid: aliceUid, store: store)
        #expect(content(d3) == "Own copy secret-G")
        await mgr.shadowStats.waitUntilIdle()

        // Launch line before any decrypt.
        #expect(log.lines.first { $0.hasPrefix("e2ee-shadow: lifetime ") }?.hasPrefix("e2ee-shadow: lifetime matches=0 ") == true)
        let url = dir.appendingPathComponent(E2EEShadowLifetime.fileName)
        let lt = try #require(E2EEShadowLifetime.load(from: url))
        #expect(lt.buckets["peer.prekey"]?.matches == 1)
        #expect(lt.buckets["peer.whisper"]?.matches == 1)
        #expect(lt.buckets["own.prekey"]?.matches == 1)
        #expect(lt.totals.mismatches == 0 && lt.totals.errors == 0)

        // Shapes only on disk too: no uid, plaintext or key material.
        let onDisk = try String(contentsOf: url, encoding: .utf8)
        for secret in ["secret-", "Hello", "Own copy", bobUid, aliceUid] {
            #expect(!onDisk.contains(secret))
        }

        // Next launch on the same account: the launch line carries the earlier evidence.
        await mgr.reset()
        let relaunchLog = LogBox()
        let next = ZaloE2EEManager(mode: .shadow, logSink: { relaunchLog.append($0) })
        await next.prepare(uid: aliceUid, store: store)
        #expect(relaunchLog.lines.contains { $0.hasPrefix("e2ee-shadow: lifetime matches=3 mismatches=0 errors=0 ") })

        // Authoritative mode keeps no shadow evidence.
        let (dir2, store2) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir2) }
        let rustMgr = ZaloE2EEManager(mode: .authoritative, logSink: { _ in })
        await rustMgr.prepare(uid: aliceUid, store: store2)
        #expect(!FileManager.default.fileExists(atPath: dir2.appendingPathComponent(E2EEShadowLifetime.fileName).path))
    }
}
