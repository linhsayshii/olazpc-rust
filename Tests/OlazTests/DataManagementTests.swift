import Foundation
import Testing
@testable import Olaz

/// "Quản lý dữ liệu" and "Xuất dữ liệu / Nhập dữ liệu": local only, never deleting or overwriting a stored message.
@Suite struct DataManagementTests {
    private func tempDir(_ name: String) throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-data-\(name)-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private func locations(_ root: URL) -> DataLocations {
        DataLocations(dataDirectory: root.appendingPathComponent("ZaloData", isDirectory: true),
                      filesDirectory: root.appendingPathComponent("files", isDirectory: true),
                      previewDirectory: root.appendingPathComponent("preview", isDirectory: true))
    }

    private func msg(_ id: String, conv: String, text: String, ts: TimeInterval,
                     kind: ChatMessage.Kind = .text) -> ChatMessage {
        ChatMessage(id: id, conversationId: conv, senderId: conv, senderName: "Lan", senderAvatar: nil, isMine: false,
                    kind: kind, text: text, date: Date(timeIntervalSince1970: ts), status: .sent, quote: nil, reactions: [],
                    isE2EE: false)
    }

    @MainActor private func signedInEngine(_ root: URL) async throws -> ZaloEngine {
        let engine = ZaloEngine(dataDirectory: root, useKeychain: false)
        engine.sqliteStore = try ZaloSQLiteStore(path: root.appendingPathComponent("history.sqlite3").path)
        var account = ZaloLoginAccount()
        account.userId = "100"
        account.displayName = "Minh"
        await engine.applyAccountProfile(account)
        return engine
    }

    /// Export, then import into another history that already has one of the messages (changed locally): only the
    /// missing messages and the missing conversation are added, the local row stays as it is.
    @MainActor @Test func exportThenImportAddsOnlyMissingRows() async throws {
        let rootA = try tempDir("a"), rootB = try tempDir("b")
        defer { try? FileManager.default.removeItem(at: rootA); try? FileManager.default.removeItem(at: rootB) }
        let source = try await signedInEngine(rootA)
        let storeA = try #require(source.sqliteStore)
        try await storeA.saveChatMessages([
            msg("1", conv: "300", text: "một", ts: 100), msg("2", conv: "300", text: "hai", ts: 200),
            msg("3", conv: "g400", text: "ba", ts: 300),
        ])
        try await storeA.saveConversations([StoredConversation(
            id: "g400", isGroup: true, name: "Nhóm bạn", avatar: "", pinned: false, members: 3, unread: 0,
            previewText: "ba", previewTsMs: 300_000, previewFromMe: false, updatedAtMs: 0)])
        let zip = rootA.appendingPathComponent("export.zip")
        try await source.exportData(to: zip, includeMedia: false, locations: locations(rootA))
        #expect(FileManager.default.fileExists(atPath: zip.path))

        let target = try await signedInEngine(rootB)
        let storeB = try #require(target.sqliteStore)
        try await storeB.saveChatMessages([msg("2", conv: "300", text: "hai (đã sửa trên máy)", ts: 200)])
        let added = try await target.importData(from: zip, locations: locations(rootB))
        #expect(added == 2)
        let kept = try #require(try await storeB.message(convId: "300", idOrClientId: "2"))
        #expect(kept.text == "hai (đã sửa trên máy)")
        #expect(try await storeB.message(convId: "300", idOrClientId: "1") != nil)
        #expect(target.conversations.contains { $0.id == "g400" && $0.name == "Nhóm bạn" })

        // Importing the same export again adds nothing.
        #expect(try await target.importData(from: zip, locations: locations(rootB)) == 0)
    }

    /// An export of another account is refused before anything is written.
    @MainActor @Test func importRefusesOtherAccount() async throws {
        let rootA = try tempDir("o1"), rootB = try tempDir("o2")
        defer { try? FileManager.default.removeItem(at: rootA); try? FileManager.default.removeItem(at: rootB) }
        let source = try await signedInEngine(rootA)
        try await #require(source.sqliteStore).saveChatMessages([msg("1", conv: "300", text: "x", ts: 1)])
        let zip = rootA.appendingPathComponent("export.zip")
        try await source.exportData(to: zip, includeMedia: false, locations: locations(rootA))

        let target = ZaloEngine(dataDirectory: rootB, useKeychain: false)
        target.sqliteStore = try ZaloSQLiteStore(path: rootB.appendingPathComponent("history.sqlite3").path)
        var other = ZaloLoginAccount()
        other.userId = "999"
        await target.applyAccountProfile(other)
        await #expect(throws: DataTransferError.otherAccount) {
            try await target.importData(from: zip, locations: locations(rootB))
        }
        #expect(try await #require(target.sqliteStore).message(convId: "300", idOrClientId: "1") == nil)
    }

    @Test func zipEntriesMustStayInside() {
        #expect(ZaloEngine.isSafeEntry("OlazExport/manifest.json"))
        #expect(!ZaloEngine.isSafeEntry("../evil"))
        #expect(!ZaloEngine.isSafeEntry("OlazExport/../../evil"))
        #expect(!ZaloEngine.isSafeEntry("/etc/passwd"))
    }

    /// A conversation's downloaded copies are found by the resolver's hash and by the media URL's cache name, and
    /// deleting them removes only files inside the media folders.
    @Test func conversationFilesAndDeletion() throws {
        let root = try tempDir("files")
        defer { try? FileManager.default.removeItem(at: root) }
        let loc = locations(root)
        let fm = FileManager.default
        try fm.createDirectory(at: loc.mediaCacheDirectory, withIntermediateDirectories: true)
        try fm.createDirectory(at: loc.filesDirectory, withIntermediateDirectories: true)

        let photo = msg("10", conv: "300", text: "", ts: 1, kind: .photo(url: URL(string: "https://photo-stal.zadn.vn/a.jpg"), width: 1, height: 1))
        let fileURL = URL(string: "https://f21-zpc.zdn.vn/doc.pdf")!
        let file = msg("11", conv: "300", text: "", ts: 2, kind: .file(name: "doc.pdf", size: 4, url: fileURL))
        let photoHash = MediaLoader.stableHash("300|10|photo")
        let cachedPhoto = loc.mediaCacheDirectory.appendingPathComponent("\(photoHash).jpg")
        let cachedFile = loc.filesDirectory.appendingPathComponent(try #require(MediaLoader.cachedFileNameIfMedia(fileURL)))
        let unrelated = loc.mediaCacheDirectory.appendingPathComponent("\(MediaLoader.stableHash("999|1|photo")).jpg")
        for url in [cachedPhoto, cachedFile, unrelated] { try Data(repeating: 1, count: 10).write(to: url) }

        let index = LocalMediaIndex(locations: loc)
        let found = index.files(conversationId: "300", messages: [photo, file])
        let path: (URL) -> String = { $0.resolvingSymlinksInPath().path }
        #expect(Set(found.map(path)) == Set([cachedPhoto, cachedFile].map(path)))

        let outside = root.appendingPathComponent("keep.txt")
        try Data("x".utf8).write(to: outside)
        ZaloEngine.removeOwnFiles(found + [outside], locations: loc)
        #expect(!fm.fileExists(atPath: cachedPhoto.path))
        #expect(!fm.fileExists(atPath: cachedFile.path))
        #expect(fm.fileExists(atPath: unrelated.path))
        #expect(fm.fileExists(atPath: outside.path))
    }

    /// Signed out, no account folder counts as "other" (nothing to delete by mistake); signed in, only the others do.
    @Test func otherAccounts() throws {
        let root = try tempDir("acct")
        defer { try? FileManager.default.removeItem(at: root) }
        let loc = locations(root)
        for uid in ["100", "200", ".DS_Store"] {
            try FileManager.default.createDirectory(at: loc.accountsDirectory.appendingPathComponent(uid), withIntermediateDirectories: true)
        }
        #expect(ZaloEngine.otherAccountIds(locations: loc, currentUid: nil).isEmpty)
        #expect(ZaloEngine.otherAccountIds(locations: loc, currentUid: "100") == ["200"])
    }
}
