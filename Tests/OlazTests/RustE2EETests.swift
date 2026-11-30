import Testing
import Foundation
import OlazCore
@testable import Olaz

/// `ZaloE2EEManager` on the Rust Signal engine (ADR-015, ADR-034), driven with synthetic test keys
/// and a Rust peer (`RustSignalPeer`). No network, no user data.
private final class LogBox: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [String] = []
    func append(_ line: String) { lock.withLock { items.append(line) } }
    var lines: [String] { lock.withLock { items } }
}

private let aliceUid = "alice_uid"
private let bobUid = "bob_uid"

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

/// Alice's side on `mgr`: Bob opens with a prekey message, Alice replies, Bob replies.
private func converse(_ mgr: ZaloE2EEManager, store: ZaloSQLiteStore, idBase: Int) async throws -> RustSignalPeer {
    await mgr.prepare(uid: aliceUid, store: store)
    let aliceJSON = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
    let bob = try await RustSignalPeer.make(toward: aliceUid, storeJSON: aliceJSON)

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

@Suite(.serialized) struct RustE2EETests {
    private static func makeTempStore() throws -> (dir: URL, store: ZaloSQLiteStore) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-rust-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let store = try ZaloSQLiteStore(path: dir.appendingPathComponent("history.sqlite3").path)
        return (dir, store)
    }

    @Test func conversationPersistsTheJSShapedStoreAndSurvivesRelaunch() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let log = LogBox()
        let mgr = ZaloE2EEManager(logSink: { log.append($0) })
        let bob = try await converse(mgr, store: store, idBase: 200)
        #expect(await mgr.debugHasRustStore)
        #expect(log.lines.contains("e2ee: rust authoritative restored=false"))  // first use: a new identity

        // Same preference key, same JSON shape older builds wrote and read.
        let persisted = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        let json = try #require(JSONLossless.parseObject(Data(persisted.utf8)))
        #expect(json["version"] as? Int == 1)
        #expect((json["sessions"] as? [String: Any])?.isEmpty == false)

        // A sticker-style uint32 batch.
        let sticker = await mgr.encryptStickerMessage(
            peerUid: bobUid, myUid: aliceUid, stickerId: 55123, cateId: 88, store: store)
        #expect(sticker.count == 1 && sticker[0].ciphers.count == 3)
        #expect(try await bob.decryptUInt32(sticker[0].ciphers[0]) == 55123)

        // Relaunch: the next manager restores the store and keeps the session.
        await mgr.reset()
        let relaunchLog = LogBox()
        let next = ZaloE2EEManager(logSink: { relaunchLog.append($0) })
        let third = try await bob.encrypt("After relaunch secret-D")
        #expect(third.type == 1)
        let d3 = await next.decryptEnvelopeIfNeeded(envelope(third.cipher, id: 203), myUid: aliceUid, store: store)
        #expect(content(d3) == "After relaunch secret-D")
        #expect(relaunchLog.lines.contains("e2ee: rust authoritative restored=true"))

        // Shapes only: no plaintext, cipher or uid in any log line.
        let all = (log.lines + relaunchLog.lines).joined(separator: "\n")
        for secret in ["secret-", "Hello", "Reply", bobUid, aliceUid] {
            #expect(!all.contains(secret))
        }
    }

    @Test func ownDeviceCopyDecrypts() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let mgr = ZaloE2EEManager(logSink: { _ in })
        await mgr.prepare(uid: aliceUid, store: store)
        let aliceJSON = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        // Alice's phone opens a session to her PC; its copies arrive with sender "0".
        let phone = try await RustSignalPeer.make(toward: aliceUid, storeJSON: aliceJSON)
        let own = try await phone.encrypt("Own copy secret-G")
        let d = await mgr.decryptEnvelopeIfNeeded(
            envelope(own.cipher, id: 403, from: "0", platformType: 1), myUid: aliceUid, store: store)
        #expect(content(d) == "Own copy secret-G")
    }

    /// ADR-034: a saved store that cannot load turns E2EE off for the launch. Nothing is overwritten,
    /// no identity is made, ciphers stay ciphers (the UI shows the encrypted placeholder) and sends fail.
    @Test func unreadableSavedStoreFailsClosed() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        try await store.setPreferenceString(key: ZaloE2EEManager.storePrefKey, value: "{not json at all")
        let log = LogBox()
        let mgr = ZaloE2EEManager(logSink: { log.append($0) })
        await mgr.prepare(uid: aliceUid, store: store)
        #expect(await !mgr.debugHasRustStore)
        #expect(log.lines.contains("e2ee: rust init failed kind=parse, E2EE off for this launch"))

        let cipher = "AzMohGkIATABEiEFl2dSXiIZhwbJnsgE6Zhab4f8AAAA"
        let out = await mgr.decryptEnvelopeIfNeeded(envelope(cipher, id: 501), myUid: aliceUid, store: store)
        #expect(content(out) == cipher)
        let sent = await mgr.encryptTextMessage(peerUid: bobUid, myUid: aliceUid, text: "x", store: store)
        #expect(sent.isEmpty)
        #expect(await mgr.localRegistrationId() == 0)
        #expect(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey) == "{not json at all")
        // Logged once per launch, not per message.
        #expect(log.lines.filter { $0.hasPrefix("e2ee: rust init failed") }.count == 1)

        // Logout / next launch tries again.
        await mgr.reset()
        await mgr.prepare(uid: aliceUid, store: store)
        #expect(log.lines.filter { $0.hasPrefix("e2ee: rust init failed") }.count == 2)
    }

    /// Several first calls at once (an incoming envelope and a send) load one store, not one each:
    /// the identity in memory is the one saved.
    @Test func concurrentFirstPreparesMakeOneIdentity() async throws {
        for _ in 0..<5 {
            let (dir, store) = try Self.makeTempStore()
            defer { try? FileManager.default.removeItem(at: dir) }
            let log = LogBox()
            let mgr = ZaloE2EEManager(logSink: { log.append($0) })
            await withTaskGroup(of: Void.self) { group in
                for _ in 0..<8 { group.addTask { await mgr.prepare(uid: aliceUid, store: store) } }
            }
            let persisted = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
            let savedRegId = try #require(JSONLossless.parseObject(Data(persisted.utf8))?["registrationId"] as? Int)
            #expect(await mgr.localRegistrationId() == savedRegId)
            #expect(log.lines.filter { $0.hasPrefix("e2ee: rust authoritative restored=") }.count == 1)
        }
    }

    /// First QR login on a new account: E2EE calls may come before the account store is attached and
    /// race once it is. Exactly one identity is made, and it is the one saved, the one in the cmd 540
    /// bundle, and the one a relaunch restores (a peer that used the submitted bundle reaches it).
    @Test func newAccountSubmitsTheOneSavedIdentity() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let log = LogBox()
        let mgr = ZaloE2EEManager(logSink: { log.append($0) })
        await mgr.prepare(uid: aliceUid, store: nil)
        #expect(await mgr.submitBundleInnerData().dict.isEmpty)  // nothing to submit before the store
        await withTaskGroup(of: Void.self) { group in
            for i in 0..<8 { group.addTask { await mgr.prepare(uid: aliceUid, store: i % 2 == 0 ? store : nil) } }
        }
        await mgr.prepare(uid: aliceUid, store: store)
        #expect(log.lines.filter { $0.hasPrefix("e2ee: rust authoritative restored=") } == ["e2ee: rust authoritative restored=false"])

        let savedJSON = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        let saved = try #require(JSONLossless.parseObject(Data(savedJSON.utf8)))
        let savedRegId = try #require(saved["registrationId"] as? Int)
        let savedIdentity = try #require((saved["identity"] as? [String: Any])?["pubKey"] as? String)
        #expect(await mgr.localRegistrationId() == savedRegId)

        // cmd 540 SUBMIT_BUNDLE: official `{delSS: 0, key: {deviceId: 2, preKey: {iKey, signature, spKey}, opKeys}}`.
        let submit = await mgr.submitBundleInnerData().dict
        #expect(JSONLossless.int64(submit["delSS"]) == 0)
        let key = try #require(submit["key"] as? [String: Any])
        #expect(JSONLossless.int64(key["deviceId"]) == 2)
        let preKey = try #require(key["preKey"] as? [String: Any])
        let iKey = try #require(preKey["iKey"] as? [String: Any])
        #expect(JSONLossless.int64(iKey["id"]) == Int64(savedRegId))
        #expect(iKey["key"] as? String == savedIdentity)
        let spKey = try #require(preKey["spKey"] as? [String: Any])
        let savedSpk = try #require((saved["signedPreKeys"] as? [String: Any])?[JSONLossless.string(spKey["id"])] as? [String: Any])
        #expect(spKey["key"] as? String == savedSpk["pubKey"] as? String)
        #expect(preKey["signature"] as? String == savedSpk["signature"] as? String)
        let opKeys = try #require(key["opKeys"] as? [[String: Any]])
        let savedPreKeys = try #require(saved["preKeys"] as? [String: Any])
        #expect(!opKeys.isEmpty)
        for op in opKeys {
            #expect((savedPreKeys[JSONLossless.string(op["id"])] as? [String: Any])?["pubKey"] as? String == op["key"] as? String)
        }

        // A peer opens a session from the submitted bundle (as cmd 541 would serve it); the next
        // launch, restored from the saved store, reads its message.
        let served: [String: Any] = ["deviceId": 2, "preKey": preKey, "opKey": opKeys[0]]
        let peer = try await signalInitOrRestore(savedJson: "")
        _ = try await peer.processPrekeyBundle(
            remoteUid: aliceUid, device: 2,
            bundleJson: String(decoding: try JSONSerialization.data(withJSONObject: served), as: UTF8.self))
        let first = try await peer.encryptCipher(remoteUid: aliceUid, device: 2, plaintext: Data("first secret-H".utf8))
        await mgr.reset()
        let relaunched = ZaloE2EEManager(logSink: { _ in })
        let d = await relaunched.decryptEnvelopeIfNeeded(envelope(first.cipher, id: 601), myUid: aliceUid, store: store)
        #expect(content(d) == "first secret-H")
        #expect(await relaunched.localRegistrationId() == savedRegId)
    }

    @Test func noAccountStoreMakesNoIdentity() async throws {
        let (dir, store) = try Self.makeTempStore()
        defer { try? FileManager.default.removeItem(at: dir) }
        let mgr = ZaloE2EEManager(logSink: { _ in })
        await mgr.prepare(uid: aliceUid, store: nil)
        #expect(await !mgr.debugHasRustStore)
        #expect(await mgr.localRegistrationId() == 0)
        // Once the store is there the identity is made and saved.
        await mgr.prepare(uid: aliceUid, store: store)
        #expect(await mgr.debugHasRustStore)
        #expect(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey) != nil)
    }

    @Test func cipherTypeAndErrorKindAreValueFree() {
        #expect(ZaloE2EEManager.cipherType("AzMohGkIATAB") == "prekey")
        #expect(ZaloE2EEManager.cipherType("ATMKIQUmoM6y") == "whisper")
        #expect(ZaloE2EEManager.cipherType("") == "unknown")
        #expect(ZaloE2EEManager.errorKind(CancellationError()) == "other")
        #expect(ZaloE2EEManager.uint32LE(55123) == Data([0x53, 0xd7, 0, 0]))
    }
}
