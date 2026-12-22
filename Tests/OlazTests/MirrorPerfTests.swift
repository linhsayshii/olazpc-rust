import Foundation
import OlazCore
import Testing

@testable import Olaz

/// The shortcuts taken on hot paths (mirror application, launch repair, row building) must give the same result as the
/// plain versions they replaced.
@Suite struct MirrorPerfTests {
    private static func tempDir(_ name: String) throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-\(name)-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private static func message(_ id: String, dateMs: Int64, text: String = "x", conv: String = "3000901") -> ChatMessage {
        ChatMessage(
            id: id,
            conversationId: conv,
            senderId: conv,
            senderName: "Alice",
            senderAvatar: nil,
            isMine: false,
            kind: .text,
            text: text,
            date: Date(timeIntervalSince1970: Double(dateMs) / 1000.0),
            status: .sent,
            quote: nil,
            reactions: [],
            isE2EE: false
        )
    }

    private static func changes(version: UInt64, windowDeltas: [WindowDeltaRecord]) -> CoreChangesRecord {
        CoreChangesRecord(
            version: version,
            session: nil,
            conversations: nil,
            conversationFlags: nil,
            conversationExtras: nil,
            conversationUi: nil,
            conversationPrompt: nil,
            windowDeltas: windowDeltas,
            messagesResetAll: false,
            messageMeta: nil,
            contacts: nil,
            typing: nil,
            forwardRequest: nil,
            clearSelection: false,
            deleteUndo: nil,
            messageConfirm: nil,
            autoDelete: nil,
            starredIds: nil,
            cachedProfiles: nil,
            notificationSettings: nil,
            aliases: nil,
            pins: nil,
            cachedGroups: nil,
            polls: nil,
            cloud: nil,
            stickerSuggest: nil,
            composerConfirm: nil,
            queuedComposerConfirms: nil
        )
    }

    /// The patch handler as it was before batching: a scan per upsert and a full sort after every insert.
    private static func referencePatch(_ start: [ChatMessage], upserts: [ChatMessage], removed: [String]) -> [ChatMessage] {
        var list = start
        let rm = Set(removed)
        list.removeAll { rm.contains($0.id) }
        for msg in upserts {
            if let idx = list.firstIndex(where: { $0.id == msg.id }) {
                list[idx] = msg
            } else {
                list.append(msg)
                list.sort { a, b in
                    if a.date != b.date { return a.date < b.date }
                    return a.id < b.id
                }
            }
        }
        return list
    }

    @MainActor
    @Test func aPatchOfManyUpsertsGivesTheSameWindowAsOneSortPerInsert() throws {
        let dir = try Self.tempDir("patch")
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        let conv = "3000901"
        let base: Int64 = 1_700_000_000_000

        // A window whose rows are not all in (date, id) order, as an id upgrade in place can leave it.
        let window = (0..<40).map { i in
            Self.message(i == 6 ? "zz-upgraded" : "m\(100 + i)", dateMs: base + Int64(i / 2) * 1000)
        }
        engine.applyCoreChanges(Self.changes(
            version: 1,
            windowDeltas: [.reset(convId: conv, messages: window.map(ChatMessageRecord.init(message:)))]
        ))
        #expect(engine.messages[conv] == window)

        // Inserts (an older page, rows between existing ones, equal dates), in-place edits before and after inserts,
        // one edit that moves a row's date, an id sent twice, and removals.
        var upserts: [ChatMessage] = []
        upserts.append(Self.message("m103", dateMs: base + 1000, text: "edited before any insert"))
        for i in 0..<12 { upserts.append(Self.message("old\(i)", dateMs: base - Int64(12 - i) * 500)) }
        upserts.append(Self.message("m110", dateMs: base + 90_000, text: "moved to the end"))
        upserts.append(Self.message("mid-a", dateMs: base + 3000))
        upserts.append(Self.message("mid-b", dateMs: base + 3000))
        upserts.append(Self.message("old3", dateMs: base - 4500, text: "sent twice"))
        upserts.append(Self.message("m120", dateMs: base + 10_000, text: "edited after the inserts"))
        upserts.append(Self.message("tail", dateMs: base + 95_000))
        let removed = ["m101", "m139", "not-there"]

        engine.applyCoreChanges(Self.changes(
            version: 2,
            windowDeltas: [.patch(convId: conv, upserts: upserts.map(ChatMessageRecord.init(message:)), removedIds: removed)]
        ))
        let expected = Self.referencePatch(window, upserts: upserts, removed: removed)
        #expect(engine.messages[conv]?.map(\.id) == expected.map(\.id))
        #expect(engine.messages[conv] == expected)

        // The small-patch path (no index) agrees too.
        let few = [Self.message("few-1", dateMs: base + 500), Self.message("tail", dateMs: base + 95_000, text: "edited")]
        engine.applyCoreChanges(Self.changes(
            version: 3,
            windowDeltas: [.patch(convId: conv, upserts: few.map(ChatMessageRecord.init(message:)), removedIds: [])]
        ))
        #expect(engine.messages[conv] == Self.referencePatch(expected, upserts: few, removed: []))
    }

    @MainActor
    @Test func groupsMirrorReparsesOnlyChangedDetailsAndStillOverridesLocalWrites() throws {
        let dir = try Self.tempDir("groups")
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)

        func record(_ details: [(String, String)]) -> GroupsStateRecord {
            GroupsStateRecord(
                detailsJson: details.map { StringPairEntry(key: $0.0, value: $0.1) },
                memberCache: [],
                cachedGroups: [],
                navigationRequest: nil
            )
        }
        func creator(_ gid: String) -> String? { engine.cachedGroupDetails[gid]?["creatorId"] as? String }

        engine.applyGroupsMirror(record([
            ("g1", #"{"creatorId":"100"}"#),
            ("g2", #"{"creatorId":"200"}"#),
            ("bad", "not json"),
        ]))
        #expect(creator("g1") == "100")
        #expect(creator("g2") == "200")
        #expect(engine.cachedGroupDetails["bad"] == nil)
        let afterFirst = engine.cachedGroupDetailsRevision

        // The same record again: nothing is written.
        engine.applyGroupsMirror(record([
            ("g1", #"{"creatorId":"100"}"#),
            ("g2", #"{"creatorId":"200"}"#),
            ("bad", "not json"),
        ]))
        #expect(engine.cachedGroupDetailsRevision == afterFirst)

        // One group changes, one goes away, one arrives.
        engine.applyGroupsMirror(record([
            ("g1", #"{"creatorId":"100"}"#),
            ("g2", #"{"creatorId":"201"}"#),
            ("g3", #"{"creatorId":"300"}"#),
        ]))
        #expect(creator("g1") == "100")
        #expect(creator("g2") == "201")
        #expect(creator("g3") == "300")
        #expect(engine.cachedGroupDetails.count == 3)

        // A write from elsewhere is replaced by the core's state on the next mirror, even if the JSON did not change.
        engine.cachedGroupDetails["g1"] = ["creatorId": "999"]
        engine.cachedGroupDetails["local-only"] = ["creatorId": "1"]
        engine.applyGroupsMirror(record([
            ("g1", #"{"creatorId":"100"}"#),
            ("g2", #"{"creatorId":"201"}"#),
            ("g3", #"{"creatorId":"300"}"#),
        ]))
        #expect(creator("g1") == "100")
        #expect(engine.cachedGroupDetails["local-only"] == nil)
        #expect(engine.cachedGroupDetails.count == 3)
    }

    @Test func e2eeRepairScansEachRowOnce() async throws {
        let dir = try Self.tempDir("repair")
        defer { try? FileManager.default.removeItem(at: dir) }
        let store = try ZaloSQLiteStore(path: dir.appendingPathComponent("history.sqlite3").path)
        let brokenStickerURL = "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=AzMxyz&size=130"

        func poisoned(_ id: String, ts: Int64) throws -> StoredMessage {
            let raw = try JSONSerialization.data(withJSONObject: [
                "id": id,
                "clientId": "c-\(id)",
                "conversationId": "3000101",
                "senderId": "3000101",
                "senderName": "A",
                "senderAvatar": "",
                "isMine": false,
                "kind": ["type": "sticker", "url": brokenStickerURL],
                "text": "[Sticker]",
                "date": ts,
                "status": "sent",
                "isE2EE": false,
            ] as [String: Any])
            return StoredMessage(
                id: id, convId: "3000101", clientId: "c-\(id)", senderId: "3000101", senderName: "A", senderAvatar: "",
                isMine: false, text: "[Sticker]", kindTag: "sticker", tsMs: ts, status: "sent", rawJSONData: raw
            )
        }
        func status(_ id: String) async throws -> String? {
            try await store.messages(convId: "3000101", limit: 50).first(where: { $0.id == id })?.status
        }

        // An empty store: nothing to repair, nothing remembered above the (absent) rows.
        #expect(try await store.repairUndecryptedE2EEMessages() == 0)

        try await store.saveMessages([try poisoned("legacy-1", ts: 1_700_000_001_000)])
        #expect(try await store.repairUndecryptedE2EEMessages() >= 1)
        #expect(try await status("legacy-1") == "e2ee_locked")
        let firstMark = try #require(try await store.getPreferenceString(key: "e2eeRepairRowid2").flatMap { Int64($0) })
        #expect(firstMark > 0)

        // Nothing new: the next launch has no row to look at.
        #expect(try await store.repairUndecryptedE2EEMessages() == 0)
        #expect(try await store.getPreferenceString(key: "e2eeRepairRowid2").flatMap { Int64($0) } == firstMark)

        // A row saved later sits above the mark and is still repaired.
        try await store.saveMessages([try poisoned("legacy-2", ts: 1_700_000_002_000)])
        #expect(try await store.repairUndecryptedE2EEMessages() >= 1)
        #expect(try await status("legacy-2") == "e2ee_locked")
        let secondMark = try #require(try await store.getPreferenceString(key: "e2eeRepairRowid2").flatMap { Int64($0) })
        #expect(secondMark > firstMark)

        // A mark above every rowid (rowids renumbered) falls back to the whole table.
        try await store.setPreferenceString(key: "e2eeRepairRowid2", value: String(secondMark + 1_000_000))
        #expect(try await store.repairUndecryptedE2EEMessages() == 0)
        #expect(try await store.getPreferenceString(key: "e2eeRepairRowid2").flatMap { Int64($0) } == secondMark)
    }

    @MainActor
    @Test func identityPreferencesAreDecodedOncePerDistinctBytes() async throws {
        let dir = try Self.tempDir("identity-prefs")
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        let store = try ZaloSQLiteStore(path: dir.appendingPathComponent("history.sqlite3").path)
        engine.sqliteStore = store

        let aliases = try JSONSerialization.data(withJSONObject: ["3000101": "Anh Ba"])
        let profiles = try JSONEncoder().encode(["3000102": ZaloWebKitMigrator.CachedProfile(name: "Chị Tư", avatar: "")])
        try await store.setPreferenceData(key: "aliases", data: aliases)
        try await store.setPreferenceData(key: "cachedProfiles", data: profiles)

        await engine.syncCachedIdentityPreferencesFromStore()
        #expect(engine.cachedAliases == ["3000101": "Anh Ba"])
        #expect(engine.cachedProfiles["3000102"]?.name == "Chị Tư")
        #expect(engine.identityPreferenceMemo.aliases?.data == aliases)
        #expect(engine.identityPreferenceMemo.profiles?.data == profiles)

        // Memory drifted from the store while the bytes stayed the same: the store still wins, as before.
        engine.cachedAliases["3000101"] = "changed in memory"
        await engine.syncCachedIdentityPreferencesFromStore()
        #expect(engine.cachedAliases == ["3000101": "Anh Ba"])

        // New bytes are decoded.
        let aliases2 = try JSONSerialization.data(withJSONObject: ["3000101": "Anh Ba", "3000103": "Út"])
        try await store.setPreferenceData(key: "aliases", data: aliases2)
        await engine.syncCachedIdentityPreferencesFromStore()
        #expect(engine.cachedAliases["3000103"] == "Út")
        #expect(engine.identityPreferenceMemo.aliases?.data == aliases2)
    }

    /// Opening a chat re-reads the aliases from the store; one removed while that read runs must not come back.
    @MainActor
    @Test func anAliasRemovedDuringTheStoreReadStaysRemoved() async throws {
        let dir = try Self.tempDir("identity-prefs-race")
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        let store = try ZaloSQLiteStore(path: dir.appendingPathComponent("history.sqlite3").path)
        engine.sqliteStore = store
        try await store.setPreferenceData(
            key: "aliases", data: JSONSerialization.data(withJSONObject: ["3000101": "Anh Ba"]))

        let read = Task { await engine.syncCachedIdentityPreferencesFromStore() }
        await Task.yield()  // the read is now waiting on the store
        // Saved, then removed: the aliases end up equal to what they were when the read began.
        engine.cachedAliases = ["3000101": "Anh Ba"]
        engine.cachedAliases = [:]
        await read.value
        #expect(engine.cachedAliases.isEmpty)
    }

    @Test func dayStartsMatchTheCalendarForEveryMessage() {
        var calendar = Calendar(identifier: .gregorian)
        // A zone with daylight saving, so some days are 23 or 25 hours long.
        calendar.timeZone = TimeZone(identifier: "America/New_York") ?? .current
        var rng = SystemRandomNumberGenerator()
        // Spring-forward (2026-03-08) and fall-back (2026-11-01) weeks, at minute steps around midnight and at random.
        var stamps: [Double] = []
        for start in [1_772_900_000.0, 1_793_400_000.0] {
            var t = start
            while t < start + 4 * 86_400 {
                stamps.append(t)
                t += Double(Int.random(in: 1...5400, using: &rng))
            }
        }
        for sorted in [true, false] {
            let dates = sorted ? stamps.sorted() : stamps.shuffled(using: &rng)
            let msgs = dates.enumerated().map { Self.message("d\($0.offset)", dateMs: Int64($0.element * 1000)) }
            let expected = msgs.map { calendar.startOfDay(for: $0.date) }
            #expect(ChatRow.dayStarts(of: msgs, calendar: calendar) == expected)
        }
    }
}
