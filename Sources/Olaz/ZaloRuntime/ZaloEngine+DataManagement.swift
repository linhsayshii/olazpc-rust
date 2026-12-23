import Foundation

// "Quản lý dữ liệu" and "Xuất dữ liệu / Nhập dữ liệu" (official Settings → Quản lý dữ liệu, menu Xuất dữ liệu/ Nhập dữ liệu).
// Everything here is local: the server is never asked to delete anything, and no message row is ever deleted or overwritten.
// Cleaning removes downloaded copies of media (re-downloaded while Zalo still serves them); importing only adds rows the
// local history does not have yet.

/// Where Olaz keeps what the data settings measure. `ZaloEngine.dataLocations` is the real one; tests pass temp folders.
struct DataLocations: Sendable {
    /// `ZaloData`: per-account history databases (`accounts/<uid>/`), session, logs, `MediaCache/`.
    var dataDirectory: URL
    /// `Caches/Olaz/files`: downloaded files, videos and voice messages, named by `MediaLoader.cachedFileName`.
    var filesDirectory: URL
    /// `Caches/Olaz/zcloud-preview`: staged previews.
    var previewDirectory: URL

    var mediaCacheDirectory: URL { dataDirectory.appendingPathComponent("MediaCache", isDirectory: true) }
    var accountsDirectory: URL { dataDirectory.appendingPathComponent("accounts", isDirectory: true) }
}

/// What one conversation keeps on this Mac ("Dữ liệu trò chuyện").
struct ConversationDataUsage: Identifiable, Equatable, Sendable {
    var id: String
    var name: String
    var avatar: URL?
    var isGroup: Bool
    var bytes: Int64
    /// The downloaded copies that make up `bytes`; cleaning deletes exactly these.
    var files: [URL]
}

/// "Dung lượng Zalo sử dụng" split as the official panel does.
struct DataUsage: Equatable, Sendable {
    /// "Dữ liệu hệ thống": message history, session, logs.
    var systemBytes: Int64
    /// "Dữ liệu trò chuyện": downloaded photos, videos and files, per conversation (largest first, empty ones left out).
    var conversations: [ConversationDataUsage]
    /// "Bộ nhớ đệm": the image cache (photos, avatars, stickers) and staged previews.
    var cacheBytes: Int64
    /// "Tài khoản khác": history of other accounts that signed in on this Mac.
    var otherAccountIds: [String]
    var otherAccountsBytes: Int64
    var computedAt: Date

    var chatBytes: Int64 { conversations.reduce(0) { $0 + $1.bytes } }
    var totalBytes: Int64 { systemBytes + chatBytes + cacheBytes + otherAccountsBytes }
}

enum DataTransferError: LocalizedError, Equatable {
    case notSignedIn
    case notAnExport
    case otherAccount
    case unsafeArchive
    case tool(String)

    /// Official strings where there is one (`EXPORT_ERROR`, `IMPORT_ERROR`, `IMPORT_UNZIP_ERROR`).
    var errorDescription: String? {
        switch self {
        case .notSignedIn: "Đăng nhập để xuất hoặc nhập dữ liệu."
        case .notAnExport: "File này không phải dữ liệu Olaz đã xuất."
        case .otherAccount: "Dữ liệu này thuộc tài khoản Zalo khác."
        case .unsafeArchive, .tool: "Lỗi quá trình giải nén, thử lại sau"
        }
    }
}

extension ZaloEngine {
    var dataLocations: DataLocations {
        DataLocations(dataDirectory: dataDirectory, filesDirectory: MediaLoader.shared.filesDirectory,
                      previewDirectory: CloudFiles.stagingRoot)
    }

    // MARK: - Quản lý dữ liệu

    /// Measures what Olaz keeps on disk. `progress` (0...1) follows the per-conversation scan.
    func scanDataUsage(progress: @escaping @MainActor (Double) -> Void = { _ in }) async -> DataUsage {
        let locations = dataLocations
        let currentUid = profile?.userId
        let list = visibleConversations
        let index = await Task.detached { LocalMediaIndex(locations: locations) }.value
        var usage: [ConversationDataUsage] = []
        for (n, conversation) in list.enumerated() {
            progress(Double(n) / Double(max(list.count, 1)))
            let media = await allMediaMessages(in: conversation.id)
            guard !media.isEmpty else { continue }
            let files = index.files(conversationId: conversation.id, messages: media)
            let bytes = files.reduce(Int64(0)) { $0 + (index.sizes[$1] ?? 0) }
            guard bytes > 0 else { continue }
            usage.append(ConversationDataUsage(id: conversation.id, name: conversation.displayName, avatar: conversation.avatar,
                                               isGroup: conversation.isGroup, bytes: bytes, files: files))
        }
        progress(1)
        usage.sort { $0.bytes > $1.bytes }
        let conversationsUsage = usage
        let imageCache = await MediaLoader.shared.imageCacheDiskBytes
        return await Task.detached {
            let others = Self.otherAccountIds(locations: locations, currentUid: currentUid)
            let othersBytes = others.reduce(Int64(0)) {
                $0 + Self.directoryBytes(locations.accountsDirectory.appendingPathComponent($1, isDirectory: true))
            }
            let system = Self.directoryBytes(locations.dataDirectory) - Self.directoryBytes(locations.mediaCacheDirectory) - othersBytes
            return DataUsage(systemBytes: max(0, system), conversations: conversationsUsage,
                             cacheBytes: imageCache + Self.directoryBytes(locations.previewDirectory),
                             otherAccountIds: others, otherAccountsBytes: othersBytes, computedAt: Date())
        }.value
    }

    /// Photos, videos and files ever shared in `conversationId` (the "Kho lưu trữ" lists, all pages).
    private func allMediaMessages(in conversationId: String) async -> [ChatMessage] {
        var out: [ChatMessage] = []
        for kind in [SharedMediaKind.images, .files] {
            var cursor: String?
            repeat {
                guard let page = await sharedMedia(in: conversationId, kind: kind, after: cursor, limit: 200) else { break }
                out += page.items
                cursor = page.more ? page.cursor : nil
            } while cursor != nil
        }
        return out
    }

    /// "Xoá dữ liệu": deletes the downloaded copies of the chosen conversations' media. Messages stay.
    func deleteConversationData(_ items: [ConversationDataUsage]) async {
        let locations = dataLocations
        let files = items.flatMap(\.files)
        await Task.detached { Self.removeOwnFiles(files, locations: locations) }.value
        EngineLog.shared.write("data: deleted media of \(items.count) conversation(s), \(files.count) file(s)")
    }

    /// "Dọn dẹp Bộ nhớ đệm": the image cache and staged previews. Lịch sử trò chuyện is not touched.
    func clearDataCache() async {
        await MediaLoader.shared.clearImageCache()
        CloudFiles.purgeAll()
        EngineLog.shared.write("data: cleared cache")
    }

    /// "Xoá dữ liệu Tài khoản khác": the history folders of accounts other than the signed-in one.
    func deleteOtherAccountsData(_ uids: [String]) async {
        guard let current = profile?.userId, !current.isEmpty else { return }
        let locations = dataLocations
        await Task.detached {
            for uid in uids where uid != current && Self.isPlainName(uid) {
                try? FileManager.default.removeItem(at: locations.accountsDirectory.appendingPathComponent(uid, isDirectory: true))
            }
        }.value
        EngineLog.shared.write("data: deleted \(uids.count) other account folder(s)")
    }

    nonisolated static func otherAccountIds(locations: DataLocations, currentUid: String?) -> [String] {
        guard let currentUid, !currentUid.isEmpty else { return [] }  // signed out: every account is "other", touch none
        let names = (try? FileManager.default.contentsOfDirectory(atPath: locations.accountsDirectory.path)) ?? []
        return names.filter { $0 != currentUid && isPlainName($0) }.sorted()
    }

    /// Deletes `files`, but only those inside Olaz's own media folders.
    nonisolated static func removeOwnFiles(_ files: [URL], locations: DataLocations) {
        let roots = [locations.mediaCacheDirectory, locations.filesDirectory].map { $0.resolvingSymlinksInPath().path + "/" }
        for file in files where roots.contains(where: { file.resolvingSymlinksInPath().path.hasPrefix($0) }) {
            try? FileManager.default.removeItem(at: file)
        }
    }

    nonisolated static func isPlainName(_ name: String) -> Bool {
        !name.isEmpty && !name.hasPrefix(".") && !name.contains("/") && name != ".."
    }

    nonisolated static func directoryBytes(_ directory: URL) -> Int64 {
        let keys: [URLResourceKey] = [.totalFileAllocatedSizeKey, .fileSizeKey, .isRegularFileKey]
        guard let walker = FileManager.default.enumerator(at: directory, includingPropertiesForKeys: keys) else { return 0 }
        var total: Int64 = 0
        for case let url as URL in walker {
            guard let values = try? url.resourceValues(forKeys: Set(keys)), values.isRegularFile == true else { continue }
            total += Int64(values.totalFileAllocatedSize ?? values.fileSize ?? 0)
        }
        return total
    }

    // MARK: - Xuất dữ liệu / Nhập dữ liệu

    nonisolated static let exportFolderName = "OlazExport"
    nonisolated static let exportFormat = "olaz-export"

    /// "Xuất dữ liệu": a zip with the signed-in account's conversations and messages (and, with `includeMedia`, the
    /// downloaded photos, videos and files), which "Nhập dữ liệu" on another Mac reads back. No session or keys.
    func exportData(to destination: URL, includeMedia: Bool, locations: DataLocations? = nil) async throws {
        guard let uid = profile?.userId, !uid.isEmpty, let store = sqliteStore else { throw DataTransferError.notSignedIn }
        let locations = locations ?? dataLocations
        let work = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-export-\(UUID().uuidString)", isDirectory: true)
        let folder = work.appendingPathComponent(Self.exportFolderName, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: work) }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try await store.exportArchive(to: folder.appendingPathComponent("messages.sqlite3").path)
        let count = try ZaloArchiveReader(path: folder.appendingPathComponent("messages.sqlite3").path).messageCount()
        let manifest: [String: Any] = ["format": Self.exportFormat, "version": 1, "uid": uid, "messages": count,
                                       "createdAt": Int64(Date().timeIntervalSince1970 * 1000)]
        try JSONSerialization.data(withJSONObject: manifest).write(to: folder.appendingPathComponent("manifest.json"))
        try await Task.detached {
            if includeMedia {
                for (source, name) in [(locations.mediaCacheDirectory, "MediaCache"), (locations.filesDirectory, "files")]
                where FileManager.default.fileExists(atPath: source.path) {
                    try FileManager.default.copyItem(at: source, to: folder.appendingPathComponent(name, isDirectory: true))
                }
            }
            let zip = work.appendingPathComponent("export.zip")
            try Self.runTool("/usr/bin/ditto", ["-c", "-k", "--keepParent", folder.path, zip.path])
            if FileManager.default.fileExists(atPath: destination.path) {
                _ = try FileManager.default.replaceItemAt(destination, withItemAt: zip)
            } else {
                try FileManager.default.moveItem(at: zip, to: destination)
            }
        }.value
        EngineLog.shared.write("data: exported \(count) message(s) media=\(includeMedia)")
    }

    /// "Nhập dữ liệu": adds the messages of an export of this same account that the history does not have yet (never
    /// replacing a stored row), conversations the list does not have yet, and media files not on this Mac yet.
    /// Returns how many messages were added.
    @discardableResult
    func importData(from archive: URL, locations: DataLocations? = nil) async throws -> Int {
        guard let uid = profile?.userId, !uid.isEmpty, let store = sqliteStore else { throw DataTransferError.notSignedIn }
        let locations = locations ?? dataLocations
        let work = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-import-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: work) }
        let folder = try await Task.detached { try Self.unpackExport(archive, into: work) }.value
        guard let manifestData = try? Data(contentsOf: folder.appendingPathComponent("manifest.json")),
              let manifest = (try? JSONSerialization.jsonObject(with: manifestData)) as? [String: Any],
              manifest["format"] as? String == Self.exportFormat else { throw DataTransferError.notAnExport }
        guard manifest["uid"] as? String == uid else { throw DataTransferError.otherAccount }

        let reader = try ZaloArchiveReader(path: folder.appendingPathComponent("messages.sqlite3").path)
        var added = 0
        var latestByConv: [String: StoredMessage] = [:]
        var cursor: Int64 = 0
        while true {
            let page = try reader.messages(afterRowid: cursor, limit: 2000)
            guard !page.rows.isEmpty else { break }
            cursor = page.next
            var fresh: [StoredMessage] = []
            for (convId, rows) in Dictionary(grouping: page.rows, by: \.convId) {
                let known = try await store.existingMessageIds(convId: convId, ids: rows.flatMap { [$0.id, $0.clientId] }.filter { !$0.isEmpty })
                fresh += rows.filter { !known.contains($0.id) && ($0.clientId.isEmpty || !known.contains($0.clientId)) }
            }
            if !fresh.isEmpty {
                try await store.saveMessages(fresh, preserveExistingReactions: true)
                added += fresh.count
            }
            for row in page.rows where row.tsMs >= (latestByConv[row.convId]?.tsMs ?? .min) { latestByConv[row.convId] = row }
        }

        // Conversations the list does not have yet, with their name and last message from the export.
        let known = Set(conversations.map(\.id))
        var list = conversations
        for row in try reader.conversations() where !known.contains(row.id) {
            let latest = latestByConv[row.id].flatMap(ZaloWireParser.decodeStoredMessage)
            let preview = latest.map { ConversationSummary.Preview(text: Self.messagePreviewLabel($0), date: $0.date, fromMe: $0.isMine) }
                ?? (row.previewText.isEmpty ? nil : ConversationSummary.Preview(
                    text: row.previewText, date: Date(timeIntervalSince1970: Double(row.previewTsMs) / 1000), fromMe: row.previewFromMe))
            list.append(ConversationSummary(id: row.id, isGroup: row.isGroup, name: row.name, avatar: URL(string: row.avatar),
                                            pinned: false, members: row.members, unread: 0, preview: preview))
        }
        if list.count != conversations.count {
            sortConversations(&list)
            conversations = list
            rebuildConversationFlags()
            rebuildConversationExtras()
            await persistConversationsToSQLite()
        }

        await Task.detached {
            for (name, target) in [("MediaCache", locations.mediaCacheDirectory), ("files", locations.filesDirectory)] {
                Self.copyMissingFiles(from: folder.appendingPathComponent(name, isDirectory: true), to: target)
            }
        }.value
        EngineLog.shared.write("data: imported \(added) message(s)")
        return added
    }

    /// Unzips `archive` into `work` after checking that no entry leaves it; returns the export folder inside.
    nonisolated static func unpackExport(_ archive: URL, into work: URL) throws -> URL {
        let entries = try runTool("/usr/bin/zipinfo", ["-1", archive.path]).split(separator: "\n").map(String.init)
        guard !entries.isEmpty else { throw DataTransferError.notAnExport }
        guard entries.allSatisfy(isSafeEntry) else { throw DataTransferError.unsafeArchive }
        try FileManager.default.createDirectory(at: work, withIntermediateDirectories: true)
        try runTool("/usr/bin/ditto", ["-x", "-k", archive.path, work.path])
        let folder = work.appendingPathComponent(exportFolderName, isDirectory: true)
        guard FileManager.default.fileExists(atPath: folder.appendingPathComponent("manifest.json").path) else {
            throw DataTransferError.notAnExport
        }
        return folder
    }

    /// A zip entry that stays inside the folder it is unpacked into.
    nonisolated static func isSafeEntry(_ entry: String) -> Bool {
        !entry.hasPrefix("/") && !entry.hasPrefix("~") && !entry.split(separator: "/").contains("..")
    }

    /// Copies the plain files directly in `source` that `target` does not have; never overwrites.
    nonisolated static func copyMissingFiles(from source: URL, to target: URL) {
        let fm = FileManager.default
        guard let names = try? fm.contentsOfDirectory(atPath: source.path), !names.isEmpty else { return }
        try? fm.createDirectory(at: target, withIntermediateDirectories: true)
        for name in names where isPlainName(name) {
            let from = source.appendingPathComponent(name)
            let to = target.appendingPathComponent(name)
            var isDir: ObjCBool = false
            guard fm.fileExists(atPath: from.path, isDirectory: &isDir), !isDir.boolValue,
                  (try? from.resourceValues(forKeys: [.isSymbolicLinkKey]).isSymbolicLink) != true,
                  !fm.fileExists(atPath: to.path) else { continue }
            try? fm.copyItem(at: from, to: to)
        }
    }

    @discardableResult
    nonisolated static func runTool(_ path: String, _ arguments: [String]) throws -> String {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = arguments
        let out = Pipe()
        process.standardOutput = out
        process.standardError = FileHandle.nullDevice
        try process.run()
        let data = out.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw DataTransferError.tool("\(URL(fileURLWithPath: path).lastPathComponent) \(process.terminationStatus)") }
        return String(decoding: data, as: UTF8.self)
    }
}

/// The files in Olaz's two media folders, indexed so a conversation's copies are found without touching the disk again.
struct LocalMediaIndex: Sendable {
    /// Every file in `MediaCache/` and `files/`, with its size on disk.
    var sizes: [URL: Int64] = [:]
    /// `MediaCache/` files by the hash before their first dot (`<hash>.jpg`, `<hash>.mp4.poster.jpg`).
    private var mediaCacheByHash: [String: [URL]] = [:]
    /// `files/` files by name.
    private var filesByName: [String: URL] = [:]

    init(locations: DataLocations) {
        for (directory, isMediaCache) in [(locations.mediaCacheDirectory, true), (locations.filesDirectory, false)] {
            let keys: [URLResourceKey] = [.totalFileAllocatedSizeKey, .fileSizeKey, .isRegularFileKey]
            let urls = (try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: keys)) ?? []
            for url in urls {
                guard let values = try? url.resourceValues(forKeys: Set(keys)), values.isRegularFile == true else { continue }
                sizes[url] = Int64(values.totalFileAllocatedSize ?? values.fileSize ?? 0)
                let name = url.lastPathComponent
                if isMediaCache {
                    mediaCacheByHash[String(name.prefix { $0 != "." }), default: []].append(url)
                } else {
                    filesByName[name] = url
                }
            }
        }
    }

    /// The downloaded copies of `messages` (photos, videos, files of `conversationId`): the official resolver's
    /// `MediaCache/<hash(conv|msg|kind)>.*` copies and the `files/` download of each media URL.
    func files(conversationId: String, messages: [ChatMessage]) -> [URL] {
        var out: [URL] = []
        for message in messages {
            let kinds: [MediaKind]
            let urls: [URL?]
            switch message.kind {
            case .photo(let url, _, _): kinds = [.photo]; urls = [url]
            case .video(let thumbnail, _, let url): kinds = [.videoThumb, .video]; urls = [thumbnail, url]
            case .file(_, _, let url): kinds = []; urls = [url]
            default: continue
            }
            for kind in kinds {
                out += mediaCacheByHash[MediaLoader.stableHash("\(conversationId)|\(message.id)|\(kind.rawValue)")] ?? []
            }
            for case let url? in urls {
                if let name = MediaLoader.cachedFileNameIfMedia(url), let file = filesByName[name] { out.append(file) }
            }
        }
        return Array(Set(out))
    }
}
