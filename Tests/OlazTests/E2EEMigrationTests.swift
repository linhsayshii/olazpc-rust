import Testing
import Foundation
import OlazCore
@testable import Olaz

/// U0b: a `zaloE2EEPCStoreV1` value written by the JS runtime loads into the Rust-authoritative
/// `ZaloE2EEManager` on first launch and keeps working. The stores are the JS snapshots in
/// `rust/crates/olaz-signal/tests/fixtures/js_scenario.json`, produced by the real bundled JS
/// library with fresh test keys (TEST KEYS ONLY, synthetic text); the file stays after the JS
/// runtime is deleted. No network, no user data.
@Suite(.serialized) struct E2EEMigrationTests {
    private struct Scenario {
        let steps: [[String: Any]]
        let snapshots: [[String: Any]]

        /// The receiver's JS store JSON as of just before step `index` (`snapshots[i]` = after `i` steps).
        func jsStore(before index: Int, of uid: String) throws -> String {
            let snap = snapshots[index]
            #expect(snap["after_step"] as? Int == index)
            return try #require(snap[uid == "alice-test" ? "alice" : "bob"] as? String)
        }
    }

    private static func scenario() throws -> Scenario {
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let url = root.appendingPathComponent("rust/crates/olaz-signal/tests/fixtures/js_scenario.json")
        let json = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        return Scenario(
            steps: try #require(json["steps"] as? [[String: Any]]),
            snapshots: try #require(json["snapshots"] as? [[String: Any]]))
    }

    /// A fresh account store holding only `jsJSON` under the JS preference key, as an upgrading user has it.
    private static func storeWith(jsJSON: String) async throws -> (dir: URL, store: ZaloSQLiteStore) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-migrate-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let store = try ZaloSQLiteStore(path: dir.appendingPathComponent("history.sqlite3").path)
        try await store.setPreferenceString(key: ZaloE2EEManager.storePrefKey, value: jsJSON)
        return (dir, store)
    }

    private static func envelope(_ cipher: String, from: String, to: String, device: Int, id: Int) -> ZaloJSONBox {
        ZaloJSONBox(["data": ["msgs": [[
            "msgId": "\(id)", "cliMsgId": "\(id)", "uidFrom": from, "idTo": to,
            "msgType": "webchat", "ts": 1_795_000_000_000 + id, "paramsExt": ["platformType": device],
            "content": cipher,
        ]]]])
    }

    private static func content(_ box: ZaloJSONBox) -> String? {
        ((box.dict["data"] as? [String: Any])?["msgs"] as? [[String: Any]])?.first?["content"] as? String
    }

    private final class LogBox: @unchecked Sendable {
        private let lock = NSLock()
        private var items: [String] = []
        func append(_ line: String) { lock.withLock { items.append(line) } }
        var lines: [String] { lock.withLock { items } }
    }

    @Test func everyJSWrittenSnapshotMigratesAndDecryptsTheNextMessage() async throws {
        let sc = try Self.scenario()
        var decrypted = 0
        var prekeys = 0
        for (index, step) in sc.steps.enumerated() where step["op"] as? String == "decrypt" {
            let me = try #require(step["at"] as? String)
            let from = try #require(step["from"] as? String)
            let cipher = try #require(step["cipher"] as? String)
            let device = try #require(step["device"] as? Int)
            let (dir, store) = try await Self.storeWith(jsJSON: try sc.jsStore(before: index, of: me))
            defer { try? FileManager.default.removeItem(at: dir) }

            let log = LogBox()
            let mgr = ZaloE2EEManager(mode: .authoritative, logSink: { log.append($0) })
            let out = await mgr.decryptEnvelopeIfNeeded(
                Self.envelope(cipher, from: from, to: me, device: device, id: index), myUid: me, store: store)
            #expect(Self.content(out) == step["plaintext"] as? String, "step \(index)")
            #expect(await mgr.debugHasRustStore)
            #expect(log.lines.contains("e2ee: rust authoritative restored=true"), "step \(index)")
            if E2EEShadow.cipherType(cipher) == "prekey" { prekeys += 1 }
            decrypted += 1
        }
        #expect(decrypted == 13)
        #expect(prekeys == 3)
    }

    @Test func migratedStoreKeepsTalkingAndSurvivesRelaunch() async throws {
        let sc = try Self.scenario()
        let last = sc.snapshots.count - 1
        // Alice is this PC (JS-written store, holding a skipped key for Bob's late message); Bob is a
        // Rust peer restored from his own JS-written store.
        let (dir, store) = try await Self.storeWith(jsJSON: try sc.jsStore(before: last, of: "alice-test"))
        defer { try? FileManager.default.removeItem(at: dir) }
        let bob = try await signalInitOrRestore(savedJson: try sc.jsStore(before: last, of: "bob-test"))
        let bobDeviceAtAlice = 1, aliceDeviceAtBob = 2

        let mgr = ZaloE2EEManager(mode: .authoritative, logSink: { _ in })
        // The message Bob sent before the last JS snapshot but never delivered: its skipped key came over.
        let late = try #require(sc.steps.first { ($0["plaintext"] as? String)?.contains("(late)") == true })
        let d1 = await mgr.decryptEnvelopeIfNeeded(
            Self.envelope(try #require(late["cipher"] as? String), from: "bob-test", to: "alice-test",
                          device: bobDeviceAtAlice, id: 1), myUid: "alice-test", store: store)
        #expect(Self.content(d1) == late["plaintext"] as? String)

        // Alice replies through the normal send path; Bob reads it.
        let out = await mgr.encryptTextMessage(
            peerUid: "bob-test", myUid: "alice-test", text: "migrated reply", quoteText: nil, store: store)
        #expect(out.count == 1 && out[0].platform == bobDeviceAtAlice && out[0].ciphers.count == 1)
        let reply = try await bob.decryptCipher(
            senderUid: "alice-test", device: UInt32(aliceDeviceAtBob), cipherB64: try #require(out.first?.ciphers.first))
        #expect(String(decoding: reply, as: UTF8.self) == "migrated reply")

        // Relaunch: a new manager restores what Rust persisted (still the JS-shaped JSON) and goes on.
        let persisted = try #require(try await store.getPreferenceString(key: ZaloE2EEManager.storePrefKey))
        #expect(JSONLossless.parseObject(Data(persisted.utf8))?["version"] as? Int == 1)
        await mgr.reset()
        let relaunched = ZaloE2EEManager(mode: .authoritative, logSink: { _ in })
        let next = try await bob.encryptCipher(remoteUid: "alice-test", device: UInt32(aliceDeviceAtBob), plaintext: Data("after relaunch".utf8))
        let d2 = await relaunched.decryptEnvelopeIfNeeded(
            Self.envelope(next.cipher, from: "bob-test", to: "alice-test", device: bobDeviceAtAlice, id: 2),
            myUid: "alice-test", store: store)
        #expect(Self.content(d2) == "after relaunch")
    }
}
