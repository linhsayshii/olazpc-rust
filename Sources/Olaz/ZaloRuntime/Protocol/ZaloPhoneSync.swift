import Foundation
import os

// MARK: - ASAR libzproto WASM Reader

enum AsarWasmReader {
    private static let cachedWasm = OSAllocatedUnfairLock<Data?>(initialState: nil)

    static var cachedFileURL: URL {
        ZaloRuntime.root.appendingPathComponent("libzproto_wasm_bg.wasm")
    }

    static func loadZprotoWasm() -> Data? {
        if let hit = cachedWasm.withLock({ $0 }), isValidWasm(hit) {
            return hit
        }

        let fm = FileManager.default
        if let envPath = ProcessInfo.processInfo.environment["ZPROTO_WASM_PATH"],
           !envPath.isEmpty,
           let data = try? Data(contentsOf: URL(fileURLWithPath: envPath)),
           isValidWasm(data) {
            cachedWasm.withLock { $0 = data }
            return data
        }

        let localCache = cachedFileURL
        if fm.fileExists(atPath: localCache.path),
           let data = try? Data(contentsOf: localCache),
           isValidWasm(data) {
            cachedWasm.withLock { $0 = data }
            return data
        }

        let home = fm.homeDirectoryForCurrentUser
        let asarCandidates = [
            URL(fileURLWithPath: "/Applications/Zalo.app/Contents/Resources/app.asar"),
            home.appendingPathComponent("Applications/Zalo.app/Contents/Resources/app.asar"),
            ZaloRuntime.current.appendingPathComponent("Contents/Resources/app.asar"),
        ]
        for asarURL in asarCandidates where fm.fileExists(atPath: asarURL.path) {
            if let data = readWasmFromAsar(at: asarURL) {
                cacheToDisk(data)
                cachedWasm.withLock { $0 = data }
                return data
            }
        }
        return nil
    }

    /// `pc-dist/libs/libzproto_backup_wasm_bg.*.wasm` ("Sao lưu tin nhắn từ máy tính"), read from the installed
    /// official app each time a backup starts.
    static func loadBackupWasm() -> Data? {
        let fm = FileManager.default
        let candidates = [
            URL(fileURLWithPath: "/Applications/Zalo.app/Contents/Resources/app.asar"),
            fm.homeDirectoryForCurrentUser.appendingPathComponent("Applications/Zalo.app/Contents/Resources/app.asar"),
            ZaloRuntime.current.appendingPathComponent("Contents/Resources/app.asar"),
        ]
        for asarURL in candidates where fm.fileExists(atPath: asarURL.path) {
            if let data = readWasmFromAsar(at: asarURL, prefix: "libzproto_backup_wasm_bg.") { return data }
        }
        return nil
    }

    @discardableResult
    static func cacheWasmIfPresent(inZaloApp appURL: URL) -> Bool {
        let asarURL = appURL.appendingPathComponent("Contents/Resources/app.asar")
        guard FileManager.default.fileExists(atPath: asarURL.path),
              let data = readWasmFromAsar(at: asarURL) else {
            return false
        }
        cacheToDisk(data)
        cachedWasm.withLock { $0 = data }
        return true
    }

    private static func cacheToDisk(_ data: Data) {
        let dst = cachedFileURL
        try? FileManager.default.createDirectory(at: dst.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? data.write(to: dst, options: .atomic)
    }

    private static func isValidWasm(_ data: Data) -> Bool {
        data.count >= 8 && data.prefix(4) == Data([0x00, 0x61, 0x73, 0x6D])
    }

    /// Reads `pc-dist/libs/libzproto_wasm_bg.*.wasm` directly from an Electron ASAR archive without extraction.
    static func readWasmFromAsar(at asarURL: URL, prefix: String = "libzproto_wasm_bg.") -> Data? {
        guard let handle = try? FileHandle(forReadingFrom: asarURL) else { return nil }
        defer { try? handle.close() }

        guard let head = try? handle.read(upToCount: 16), head.count == 16 else { return nil }
        let headerSize = readUInt32LE(head, at: 4)
        let jsonLen = readUInt32LE(head, at: 12)
        guard jsonLen > 0, jsonLen < 32_000_000, headerSize >= jsonLen else { return nil }

        guard let jsonBuf = try? handle.read(upToCount: Int(jsonLen)), jsonBuf.count == Int(jsonLen),
              let manifest = JSONLossless.parseObject(jsonBuf),
              let rootFiles = manifest["files"] as? [String: Any],
              let pcDist = rootFiles["pc-dist"] as? [String: Any],
              let pcDistFiles = pcDist["files"] as? [String: Any],
              let libs = pcDistFiles["libs"] as? [String: Any],
              let libFiles = libs["files"] as? [String: Any] else {
            return nil
        }

        guard let matchName = libFiles.keys.sorted().first(where: {
            $0.hasPrefix(prefix) && $0.hasSuffix(".wasm")
        }),
              let entry = libFiles[matchName] as? [String: Any] else {
            return nil
        }
        if JSONLossless.bool(entry["unpacked"]) == true {
            return nil
        }
        guard let size = JSONLossless.int64(entry["size"]).map(Int.init),
              size > 8, size < 32_000_000,
              let offsetVal = JSONLossless.int64(entry["offset"]),
              offsetVal >= 0 else {
            return nil
        }

        let fileOffset = UInt64(8) + UInt64(headerSize) + UInt64(offsetVal)
        do {
            try handle.seek(toOffset: fileOffset)
            guard let wasm = try handle.read(upToCount: size), wasm.count == size, isValidWasm(wasm) else {
                return nil
            }
            return wasm
        } catch {
            return nil
        }
    }

    private static func readUInt32LE(_ data: Data, at index: Int) -> UInt32 {
        let base = data.startIndex + index
        return UInt32(data[base])
            | (UInt32(data[base + 1]) << 8)
            | (UInt32(data[base + 2]) << 16)
            | (UInt32(data[base + 3]) << 24)
    }
}

// MARK: - Zstandard Decompression

enum ZstdDecompressor {
    private static let zstdMagic: [UInt8] = [0x28, 0xB5, 0x2F, 0xFD]

    private struct ZstdOutBuffer {
        var dst: UnsafeMutableRawPointer?
        var size: Int
        var pos: Int
    }

    private struct ZstdInBuffer {
        var src: UnsafeRawPointer?
        var size: Int
        var pos: Int
    }

    private struct API: @unchecked Sendable {
        let createDStream: @convention(c) () -> OpaquePointer?
        let freeDStream: @convention(c) (OpaquePointer) -> Int
        let initDStream: @convention(c) (OpaquePointer) -> Int
        let decompressStream: @convention(c) (OpaquePointer, UnsafeMutableRawPointer, UnsafeMutableRawPointer) -> Int
        let isError: @convention(c) (Int) -> UInt32
    }

    private static let loadedAPI = OSAllocatedUnfairLock<API?>(initialState: nil)
    private static let attemptedLoad = OSAllocatedUnfairLock<Bool>(initialState: false)
    private static let loggedFailure = OSAllocatedUnfairLock<Bool>(initialState: false)

    static var isAvailable: Bool {
        availableBackend() != nil
    }

    static func availableBackend() -> String? {
        if resolveAPI() != nil { return "libzstd" }
        if cliExecutablePath() != nil { return "zstd-cli" }
        return nil
    }

    static func hasZstdMagic(_ data: Data) -> Bool {
        data.count >= 4 && data.prefix(4).elementsEqual(zstdMagic)
    }

    static func decompressIfNeeded(_ data: Data) -> Data {
        guard hasZstdMagic(data) else { return data }
        if let out = decompressZstd(data) {
            return out
        }
        let firstFailure = loggedFailure.withLock { flag -> Bool in
            let prev = flag
            flag = true
            return !prev
        }
        if firstFailure {
            let available = isAvailable
            Task { @MainActor in
                EngineLog.shared.write("sync-v2: zstd decompression failed bytes=\(data.count) zstd_available=\(available)")
            }
        }
        return data
    }

    static func decompressZstd(_ data: Data) -> Data? {
        guard !data.isEmpty else { return data }
        if let api = resolveAPI() {
            if let out = decompressWithAPI(api, data: data) {
                return out
            }
        }
        return decompressWithCLI(data)
    }

    private static func resolveAPI() -> API? {
        if let cached = loadedAPI.withLock({ $0 }) { return cached }
        let alreadyTried = attemptedLoad.withLock { val in
            let prev = val
            val = true
            return prev
        }
        if alreadyTried { return nil }

        let candidates = [
            "/opt/homebrew/lib/libzstd.dylib",
            "/opt/homebrew/opt/zstd/lib/libzstd.dylib",
            "/usr/local/lib/libzstd.dylib",
            "/usr/local/opt/zstd/lib/libzstd.dylib",
            "libzstd.dylib",
            "libzstd.1.dylib",
        ]
        for path in candidates {
            guard let handle = dlopen(path, RTLD_LAZY | RTLD_LOCAL) else { continue }
            guard let sCreate = dlsym(handle, "ZSTD_createDStream"),
                  let sFree = dlsym(handle, "ZSTD_freeDStream"),
                  let sInit = dlsym(handle, "ZSTD_initDStream"),
                  let sDecompress = dlsym(handle, "ZSTD_decompressStream"),
                  let sIsError = dlsym(handle, "ZSTD_isError") else {
                continue
            }
            let api = API(
                createDStream: unsafeBitCast(sCreate, to: (@convention(c) () -> OpaquePointer?).self),
                freeDStream: unsafeBitCast(sFree, to: (@convention(c) (OpaquePointer) -> Int).self),
                initDStream: unsafeBitCast(sInit, to: (@convention(c) (OpaquePointer) -> Int).self),
                decompressStream: unsafeBitCast(sDecompress, to: (@convention(c) (OpaquePointer, UnsafeMutableRawPointer, UnsafeMutableRawPointer) -> Int).self),
                isError: unsafeBitCast(sIsError, to: (@convention(c) (Int) -> UInt32).self)
            )
            loadedAPI.withLock { $0 = api }
            return api
        }
        return nil
    }

    private static func decompressWithAPI(_ api: API, data: Data) -> Data? {
        guard let dstream = api.createDStream() else { return nil }
        defer { _ = api.freeDStream(dstream) }
        guard api.isError(api.initDStream(dstream)) == 0 else { return nil }

        var output = Data()
        let chunkCap = 65_536
        var chunk = [UInt8](repeating: 0, count: chunkCap)
        let maxDecompressedBytes = 64 * 1024 * 1024

        let ok = data.withUnsafeBytes { rawBuf -> Bool in
            guard let base = rawBuf.baseAddress else { return false }
            var inBuf = ZstdInBuffer(src: base, size: rawBuf.count, pos: 0)
            while inBuf.pos < inBuf.size {
                let prevPos = inBuf.pos
                var produced = 0
                let ret = chunk.withUnsafeMutableBytes { outRaw -> Int in
                    var outBuf = ZstdOutBuffer(dst: outRaw.baseAddress, size: outRaw.count, pos: 0)
                    let code = withUnsafeMutablePointer(to: &outBuf) { outPtr in
                        withUnsafeMutablePointer(to: &inBuf) { inPtr in
                            api.decompressStream(dstream, UnsafeMutableRawPointer(outPtr), UnsafeMutableRawPointer(inPtr))
                        }
                    }
                    produced = outBuf.pos
                    return code
                }
                if api.isError(ret) != 0 {
                    return false
                }
                if produced > 0 {
                    guard output.count + produced <= maxDecompressedBytes else { return false }
                    output.append(contentsOf: chunk.prefix(produced))
                } else if inBuf.pos == inBuf.size {
                    break
                } else if inBuf.pos == prevPos {
                    return false
                }
            }
            return true
        }
        return ok ? output : nil
    }

    private static func cliExecutablePath() -> String? {
        let candidates = ["/opt/homebrew/bin/zstd", "/usr/local/bin/zstd", "/usr/bin/zstd"]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    private static func decompressWithCLI(_ data: Data) -> Data? {
        guard let tool = cliExecutablePath() else {
            return nil
        }
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: tool)
        proc.arguments = ["-d", "-c", "-q"]
        let inPipe = Pipe()
        let outPipe = Pipe()
        let errPipe = Pipe()
        proc.standardInput = inPipe
        proc.standardOutput = outPipe
        proc.standardError = errPipe
        do {
            try proc.run()
        } catch {
            return nil
        }
        inPipe.fileHandleForWriting.write(data)
        try? inPipe.fileHandleForWriting.close()
        let outData = outPipe.fileHandleForReading.readDataToEndOfFile()
        proc.waitUntilExit()
        return proc.terminationStatus == 0 ? outData : nil
    }
}

// MARK: - Protobuf Parser for Phone Sync Chunks (`proto.Sync2.Conversation` & `proto.Sync2.Message`)

enum ZaloSyncProtobufParser {
    struct ProtoConversation: Sendable, Equatable {
        /// Global ID (`convId` field 1): group globalId when `convType == 2`, user globalId when `convType == 1`.
        var globalId: String = ""
        /// `1` = 1-1 (`CONV_TYPE_ONEONE`), `2` = group (`CONV_TYPE_GROUP`).
        var convType: Int32 = 0
        var respondedByMe: Bool = false
        var lastTs: UInt64 = 0
        var lastGlobalId: String = ""
        var lastClientId: UInt64 = 0

        var isGroup: Bool { convType == 2 }
    }

    struct ProtoAttach: Sendable, Equatable {
        var type: Int32 = 0
        var typeName: String = ""
        var extInfo: String = ""
        var action: String = ""
        var params: String = ""
        var title: String = ""
        var href: String = ""
        var thumb: String = ""
        var description: String = ""
        var catId: Int32 = 0
        var id: Int32 = 0
        var childNumber: Int32 = 0
    }

    struct ProtoMention: Sendable, Equatable {
        var uid: String = ""
        var pos: Int32 = 0
        var len: Int32 = 0
        var type: Int32 = 0
    }

    struct ProtoQuote: Sendable, Equatable {
        var attach: String = ""
        var ownerId: String = ""
        var ts: Int64 = 0
        var fromD: String = ""
        var cliMsgId: Int64 = 0
        var globalMsgId: String = ""
        var msg: String = ""
        var cliMsgType: Int32 = 0
    }

    struct ProtoMetaData: Sendable, Equatable {
        var attaches: [ProtoAttach] = []
        var mentions: [ProtoMention] = []
        var quote: ProtoQuote?
        var ttl: Int32 = 0
    }

    struct ProtoMsg: Sendable, Equatable {
        var senderId: String = ""
        var clientId: UInt64 = 0
        var msgStatus: Int32 = 0
        var msgType: Int32 = 0
        var timestamp: UInt64 = 0
        var globalId: String = ""
        var content: String = ""
        var metaData: ProtoMetaData?
    }

    struct ProtoPartition: Sendable, Equatable {
        var id: String = ""
        var messages: [ProtoMsg] = []
    }

    // MARK: Conversation SyncChunk

    static func parseConversationSyncChunk(_ data: Data) -> [ProtoConversation] {
        let bytes = [UInt8](data)
        return parseConversationSyncChunk(bytes[bytes.startIndex..<bytes.endIndex]) ?? []
    }

    private static func parseConversationSyncChunk(_ slice: ArraySlice<UInt8>) -> [ProtoConversation]? {
        var items: [ProtoConversation] = []
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (2, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                if let c = parseConversation(sub), !c.globalId.isEmpty {
                    items.append(c)
                }
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return items
    }

    private static func parseConversation(_ slice: ArraySlice<UInt8>) -> ProtoConversation? {
        var c = ProtoConversation()
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (1, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                c.globalId = String(decoding: sub, as: UTF8.self)
                offset = after
            case (2, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                c.convType = Int32(truncatingIfNeeded: v)
                offset = after
            case (3, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                c.respondedByMe = (v != 0)
                offset = after
            case (4, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                c.lastTs = v
                offset = after
            case (5, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                c.lastGlobalId = v > 0 ? String(v) : ""
                offset = after
            case (5, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                c.lastGlobalId = String(decoding: sub, as: UTF8.self)
                offset = after
            case (6, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                c.lastClientId = v
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return c
    }

    // MARK: Message SyncChunk

    static func parseSyncChunk(_ data: Data) -> [ProtoPartition] {
        let bytes = [UInt8](data)
        return parseSyncChunk(bytes[bytes.startIndex..<bytes.endIndex]) ?? []
    }

    private static func parseSyncChunk(_ slice: ArraySlice<UInt8>) -> [ProtoPartition]? {
        var parts: [ProtoPartition] = []
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (2, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                if let p = parsePartition(sub) {
                    parts.append(p)
                }
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return parts
    }

    private static func parsePartition(_ slice: ArraySlice<UInt8>) -> ProtoPartition? {
        var part = ProtoPartition()
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (1, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                part.id = String(decoding: sub, as: UTF8.self)
                offset = after
            case (2, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                if let m = parseMessage(sub) {
                    part.messages.append(m)
                }
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return part
    }

    private static func parseMessage(_ slice: ArraySlice<UInt8>) -> ProtoMsg? {
        var msg = ProtoMsg()
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (1, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                msg.senderId = String(decoding: sub, as: UTF8.self)
                offset = after
            case (2, 0):
                guard let (val, after) = parseVarint(slice, offset: offset) else { return nil }
                msg.clientId = val
                offset = after
            case (3, 0):
                guard let (val, after) = parseVarint(slice, offset: offset) else { return nil }
                msg.msgStatus = Int32(truncatingIfNeeded: val)
                offset = after
            case (4, 0):
                guard let (val, after) = parseVarint(slice, offset: offset) else { return nil }
                msg.msgType = Int32(truncatingIfNeeded: val)
                offset = after
            case (5, 0):
                guard let (val, after) = parseVarint(slice, offset: offset) else { return nil }
                msg.timestamp = val
                offset = after
            case (6, 0):
                // Official `proto.Sync2.Message.globalId` is `int64` varint (`wireType == 0`).
                guard let (val, after) = parseVarint(slice, offset: offset) else { return nil }
                if val > 0 {
                    let signed = Int64(bitPattern: val)
                    msg.globalId = signed >= 0 ? String(signed) : String(val)
                }
                offset = after
            case (6, 2):
                // Legacy string fallback for synthetic unit test fixtures.
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                msg.globalId = String(decoding: sub, as: UTF8.self)
                offset = after
            case (7, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                msg.content = String(decoding: sub, as: UTF8.self)
                offset = after
            case (8, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                msg.metaData = parseMetaData(sub)
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return msg
    }

    private static func parseMetaData(_ slice: ArraySlice<UInt8>) -> ProtoMetaData? {
        var meta = ProtoMetaData()
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (1, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                if let att = parseAttach(sub) { meta.attaches.append(att) }
                offset = after
            case (2, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                if let m = parseMention(sub) { meta.mentions.append(m) }
                offset = after
            case (4, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                meta.quote = parseQuote(sub)
                offset = after
            case (6, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                meta.ttl = Int32(truncatingIfNeeded: v)
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return meta
    }

    private static func parseAttach(_ slice: ArraySlice<UInt8>) -> ProtoAttach? {
        var att = ProtoAttach()
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (1, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                att.type = Int32(truncatingIfNeeded: v)
                offset = after
            case (1, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                att.typeName = String(decoding: sub, as: UTF8.self)
                offset = after
            case (2, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                att.extInfo = String(decoding: sub, as: UTF8.self)
                offset = after
            case (3, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                att.action = String(decoding: sub, as: UTF8.self)
                offset = after
            case (4, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                att.params = String(decoding: sub, as: UTF8.self)
                offset = after
            case (5, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                att.title = String(decoding: sub, as: UTF8.self)
                offset = after
            case (6, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                att.href = String(decoding: sub, as: UTF8.self)
                offset = after
            case (7, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                att.thumb = String(decoding: sub, as: UTF8.self)
                offset = after
            case (8, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                att.description = String(decoding: sub, as: UTF8.self)
                offset = after
            case (9, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                att.catId = Int32(truncatingIfNeeded: v)
                offset = after
            case (10, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                att.id = Int32(truncatingIfNeeded: v)
                offset = after
            case (11, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                att.childNumber = Int32(truncatingIfNeeded: v)
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return att
    }

    private static func parseMention(_ slice: ArraySlice<UInt8>) -> ProtoMention? {
        var m = ProtoMention()
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (1, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                m.uid = String(decoding: sub, as: UTF8.self)
                offset = after
            case (2, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                m.pos = Int32(truncatingIfNeeded: v)
                offset = after
            case (3, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                m.len = Int32(truncatingIfNeeded: v)
                offset = after
            case (4, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                m.type = Int32(truncatingIfNeeded: v)
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return m
    }

    private static func parseQuote(_ slice: ArraySlice<UInt8>) -> ProtoQuote? {
        var q = ProtoQuote()
        var offset = slice.startIndex
        while offset < slice.endIndex {
            guard let (tag, next) = parseVarint(slice, offset: offset) else { return nil }
            offset = next
            let fieldNum = tag >> 3
            let wireType = tag & 0x07
            switch (fieldNum, wireType) {
            case (1, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                q.attach = String(decoding: sub, as: UTF8.self)
                offset = after
            case (2, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                q.ownerId = String(decoding: sub, as: UTF8.self)
                offset = after
            case (3, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                q.ts = Int64(bitPattern: v)
                offset = after
            case (4, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                q.fromD = String(decoding: sub, as: UTF8.self)
                offset = after
            case (5, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                q.cliMsgId = Int64(bitPattern: v)
                offset = after
            case (6, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                q.globalMsgId = v > 0 ? String(v) : ""
                offset = after
            case (6, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                q.globalMsgId = String(decoding: sub, as: UTF8.self)
                offset = after
            case (7, 2):
                guard let (sub, after) = parseLengthDelimited(slice, offset: offset) else { return nil }
                q.msg = String(decoding: sub, as: UTF8.self)
                offset = after
            case (8, 0):
                guard let (v, after) = parseVarint(slice, offset: offset) else { return nil }
                q.cliMsgType = Int32(truncatingIfNeeded: v)
                offset = after
            default:
                guard let after = skipField(slice, offset: offset, wireType: wireType) else { return nil }
                offset = after
            }
        }
        return q
    }

    private static func parseLengthDelimited(_ slice: ArraySlice<UInt8>, offset: Int) -> (ArraySlice<UInt8>, Int)? {
        guard let (len, afterLen) = parseVarint(slice, offset: offset),
              let intLen = Int(exactly: len),
              intLen >= 0,
              afterLen + intLen <= slice.endIndex else {
            return nil
        }
        return (slice[afterLen..<(afterLen + intLen)], afterLen + intLen)
    }

    private static func skipField(_ slice: ArraySlice<UInt8>, offset: Int, wireType: UInt64) -> Int? {
        switch wireType {
        case 0:
            return parseVarint(slice, offset: offset)?.1
        case 1:
            return (offset + 8 <= slice.endIndex) ? (offset + 8) : nil
        case 2:
            return parseLengthDelimited(slice, offset: offset)?.1
        case 5:
            return (offset + 4 <= slice.endIndex) ? (offset + 4) : nil
        default:
            return nil
        }
    }

    private static func parseVarint(_ slice: ArraySlice<UInt8>, offset: Int) -> (UInt64, Int)? {
        var result: UInt64 = 0
        var shift: UInt64 = 0
        var cur = offset
        while cur < slice.endIndex {
            let b = slice[cur]
            cur += 1
            result |= UInt64(b & 0x7F) << shift
            if (b & 0x80) == 0 {
                return (result, cur)
            }
            shift += 7
            if shift >= 64 { return nil }
        }
        return nil
    }

    /// `proto.Sync2.Message.msgType` `ChatInfo` (shared-worker `sync2-data-encoder` enum: zdb `MSG_INFO_CHAT`
    /// -1909 encodes to it). Group / community events (a member left, joined, …) arrive with this type.
    static let chatInfoMsgType: Int32 = 20

    /// Maps `proto.Sync2.Message.msgType` (`shared-worker.js` `je`) to Zalo wire `msgType`.
    /// `ChatInfo` (20) becomes a system line rather than `webchat`; the official importer
    /// (`syncMessage2SVMessage`) drops it, but the phone shows these events, so Olaz keeps them as info lines.
    static func wireMsgType(for syncMsgType: Int32) -> String {
        knownWireMsgType(for: syncMsgType) ?? "webchat"
    }

    /// `wireMsgType`, or nil for a `msgType` missing from the official enum (it then imports as `webchat`).
    static func knownWireMsgType(for syncMsgType: Int32) -> String? {
        switch syncMsgType {
        case chatInfoMsgType: return "chat.sys"
        case 0: return "webchat"
        case 2: return "chat.doodle"
        case 3, 4, 31: return "chat.photo"
        case 6: return "chat.voice"
        case 10: return "chat.sticker"
        case 12: return "chat.recommended"
        case 15: return "chat.list.action"
        case 18: return "chat.location.new"
        case 19: return "chat.video.msg"
        case 21: return "chat.ecard"
        case 22: return "share.file"
        case 23: return "chat.gif"
        case 24: return "chat.webcontent"
        case 25: return "chat.video.live.msg"
        case 26: return "group.poll"
        case 33: return "chat.delete"
        case 36: return "chat.undo"
        case 53: return "chat.webcontent.v2"
        default: return nil
        }
    }

    /// Text of a `ChatInfo` message, in the official order (`sync2-data-encoder` `$i` / `qi`): the content string,
    /// then `params.msg.vi` (or `en`) with each `%N$s` filled from `highLightsV2[N-1].dpn`, then title, then
    /// description. Empty lets the wire parser fall back to "Thông báo hệ thống".
    static func chatInfoText(content: String, attach: ProtoAttach?) -> String {
        infoLineText(content: content, template: attach.flatMap { jsonObject($0.params) }, attach: attach)
    }

    /// An object, or a JSON string holding one.
    static func jsonObject(_ value: Any?) -> [String: Any]? {
        if let dict = value as? [String: Any] { return dict }
        guard let text = (value as? String)?.trimmingCharacters(in: .whitespacesAndNewlines), text.hasPrefix("{"),
              let data = text.data(using: .utf8) else { return nil }
        return JSONLossless.parseObject(data)
    }

    /// Text of an info line, in the official order (`sync2-data-encoder` `$i`): the content string, then the template
    /// (`infoTemplate`), then title, then description. A template that still has a `%N$s` after filling gives way to
    /// title / description, else shows with the placeholder stripped. Empty lets the wire parser fall back to
    /// "Thông báo hệ thống".
    static func infoLineText(content: String, template: [String: Any]?, attach: ProtoAttach?) -> String {
        if !content.isEmpty && !content.hasPrefix("{") { return content }
        let filled = infoTemplate(template)
        if let filled, !filled.unresolved { return filled.text }
        let fallback = attach.map { $0.title.isEmpty ? $0.description : $0.title } ?? ""
        if !fallback.isEmpty { return fallback }
        guard let filled else { return "" }
        return filled.text
            .replacingOccurrences(of: #"%\d+\$s"#, with: "", options: .regularExpression)
            .replacingOccurrences(of: #"\s{2,}"#, with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// `msg.vi` (or `en`; `msg` may be a JSON string) with every `%N$s` filled from highlight N: its `dpn`, or for an
    /// empty `dpn` with a `ts`, that date as the official info line shows it (`infoLineDate`). Highlights come from
    /// `highLightsV2`, or `highLights` when that is missing or empty. Official: sync text `qi` (shared-worker byte
    /// 211735) and the message-info renderer `renderMsg` / `_renderItemReplace` (compact-app-pc byte 144445).
    /// `unresolved` = a `%N$s` is left. Nil without a template.
    static func infoTemplate(_ template: [String: Any]?) -> (text: String, unresolved: Bool)? {
        guard let msg = jsonObject(template?["msg"]) else { return nil }
        let vi = (msg["vi"] as? String) ?? ""
        var text = vi.isEmpty ? ((msg["en"] as? String) ?? "") : vi
        guard !text.isEmpty else { return nil }
        let v2 = template?["highLightsV2"] as? [Any] ?? []
        let highlights = v2.isEmpty ? (template?["highLights"] as? [Any] ?? []) : v2
        for (index, item) in highlights.enumerated() {
            guard let entry = item as? [String: Any] else { continue }
            let value: String? = {
                if let dpn = entry["dpn"] as? String, !dpn.isEmpty { return dpn }
                if let ts = entry["ts"] as? NSNumber, CFGetTypeID(ts) != CFBooleanGetTypeID(), ts.int64Value > 0 {
                    return infoLineDate(ms: ts.int64Value)
                }
                return nil
            }()
            if let value { text = text.replacingOccurrences(of: "%\(index + 1)$s", with: value) }
        }
        return (text, text.range(of: #"%\d+\$s"#, options: .regularExpression) != nil)
    }

    /// A highlight date as the official message-info line renders it (`_renderItemReplace`, compact-app-pc byte 144445:
    /// `toLocaleStringWithFormat(ts, "<weekday>, <day> Tháng <month><year> lúc <hour>:<minute>", "vi-VI",
    /// {weekday: long, day / month / hour / minute: 2-digit}, {isAutoReplaceYear})`, byte 4599649). On Zalo PC's
    /// Electron 22 (ICU 71.1): "Thứ Sáu, 27 Tháng 11 lúc 07:25"; the year (", 2025") only when it is not this year.
    static func infoLineDate(ms: Int64, now: Date = Date(), timeZone: TimeZone = .current) -> String {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
        let c = calendar.dateComponents([.year, .month, .day, .hour, .minute, .weekday], from: date)
        let weekdays = ["Chủ Nhật", "Thứ Hai", "Thứ Ba", "Thứ Tư", "Thứ Năm", "Thứ Sáu", "Thứ Bảy"]
        let weekday = weekdays[((c.weekday ?? 1) - 1 + 7) % 7]
        let year = (c.year ?? 0) == calendar.component(.year, from: now) ? "" : ", \(c.year ?? 0)"
        func two(_ n: Int?) -> String { String(format: "%02d", n ?? 0) }
        return "\(weekday), \(two(c.day)) Tháng \(two(c.month))\(year) lúc \(two(c.hour)):\(two(c.minute))"
    }

    /// Official `!pcItem`: a missing, null or empty `pcItem` is none.
    static func hasPcItem(_ params: [String: Any]) -> Bool {
        switch params["pcItem"] {
        case nil, is NSNull: return false
        case let s as String: return !s.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        default: return true
        }
    }

    /// `proto.Sync2.Message.msgType` `Webcontent` (24) and `WebcontentV2` (53): zinstant messages.
    static let webcontentMsgTypes: Set<Int32> = [24, 53]

    /// The `customMsg` of a synced zinstant that has no `pcItem`, when it holds a `msg` template; nil otherwise.
    /// Phone sync carries reminder lines and new-friend cards this way. The official importer drops a zinstant without
    /// `pcItem` (shared-worker.cfeba43a9a8e4e40dda3.js byte 361572 in `syncMessage2SVMessage`, byte 67417: "Skip invalid
    /// zinstant"); its renderer draws a zinstant as a message-info line built from `customMsg`
    /// (compact-app-pc.cfeba43a9a8e4e40dda3.js byte 150354 `zt`, collapse rule in module g7V2 at byte 15491109). Olaz keeps these
    /// messages as such info lines, since the phone shows them.
    /// A bank card that still has the phone's `item` link is drawn from that one instead.
    static func zinstantInfoTemplate(_ attach: ProtoAttach?) -> [String: Any]? {
        guard let params = jsonObject(attach?.params), !hasPcItem(params),
              attach?.action != "zinstant.bankcard" || (jsonObject(params["item"])?["data_url"] as? String ?? "").isEmpty,
              let custom = jsonObject(params["customMsg"]), jsonObject(custom["msg"]) != nil else { return nil }
        return custom
    }

    /// `customMsg.actions[].actionType` values that make an info line a reminder line (official `_isReminderMsgInfo`,
    /// compact-app-pc.cfeba43a9a8e4e40dda3.js byte 145796; `buildReminderMsgInfoParams`, byte 20495230, puts `eventId` (group) or
    /// `topicId` (1-1) in its `actionData`).
    static let reminderInfoActionTypes: Set<String> = ["action.open.calendar.event", "action.open.grouptopic.detail"]

    /// The reminder id of a zinstant info line's reminder action, for its "Xem"; nil when it has none.
    static func zinstantReminderId(_ template: [String: Any]) -> String? {
        for case let action as [String: Any] in template["actions"] as? [Any] ?? [] {
            guard let type = action["actionType"] as? String, reminderInfoActionTypes.contains(type) else { continue }
            let data = jsonObject(action["actionData"])
            for key in ["eventId", "topicId"] {
                let id = JSONLossless.string(data?[key])
                if !id.isEmpty, id != "0" { return id }
            }
        }
        return nil
    }

    /// Text of such a zinstant info line, in the official order (`sync2-data-encoder` `$i`, Webcontent case): the
    /// content string, then the `customMsg` template (`Wi` / `qi`), then title, then description.
    static func zinstantInfoText(content: String, attach: ProtoAttach?, template: [String: Any]) -> String {
        infoLineText(content: content, template: template, attach: attach)
    }

    static func buildChatMessage(
        from proto: ProtoMsg,
        convId: String,
        senderUid: String,
        senderName: String,
        senderAvatar: URL?,
        isMine: Bool,
        myUid: String = "",
        selfConvId: String? = nil,
        globalIdToUserId: [String: String] = [:],
        nameLookup: ((String) -> (name: String, avatar: String)?)? = nil
    ) -> (ChatMessage, StoredMessage)? {
        guard proto.timestamp > 0 else { return nil }
        let rawMapped = wireMsgType(for: proto.msgType)
        let zinstantInfo = webcontentMsgTypes.contains(proto.msgType)
            ? zinstantInfoTemplate(proto.metaData?.attaches.first) : nil
        let mappedType: String = {
            if zinstantInfo != nil { return "chat.sys" }
            if proto.msgType == 0, let attType = proto.metaData?.attaches.first?.typeName, !attType.isEmpty {
                return ZaloWireParser.normalizedMsgType(attType)
            }
            return rawMapped
        }()
        if mappedType == "chat.delete" || mappedType == "chat.undo" {
            return nil
        }

        let trimmedContent = proto.content.trimmingCharacters(in: .whitespacesAndNewlines)
        let contentValue: Any = {
            if proto.msgType == chatInfoMsgType {
                return ["title": chatInfoText(content: trimmedContent, attach: proto.metaData?.attaches.first)]
            }
            if let zinstantInfo {
                return ["title": zinstantInfoText(content: trimmedContent, attach: proto.metaData?.attaches.first, template: zinstantInfo)]
            }
            if let att = proto.metaData?.attaches.first {
                var dict: [String: Any] = [:]
                if !att.action.isEmpty { dict["action"] = att.action }
                if !att.params.isEmpty { dict["params"] = att.params }
                if !att.title.isEmpty {
                    dict["title"] = att.title
                } else if !trimmedContent.isEmpty && !trimmedContent.hasPrefix("{") {
                    dict["title"] = trimmedContent
                }
                if !att.href.isEmpty {
                    dict["href"] = att.href
                    if mappedType == "chat.photo" {
                        dict["normalUrl"] = att.href
                    } else if mappedType == "share.file" || mappedType == "chat.video.msg" {
                        dict["fileUrl"] = att.href
                    }
                }
                if !att.thumb.isEmpty {
                    dict["thumb"] = att.thumb
                    dict["thumbUrl"] = att.thumb
                }
                if !att.description.isEmpty { dict["description"] = att.description }
                if att.catId != 0 { dict["catId"] = Int(att.catId); dict["cateId"] = Int(att.catId) }
                if att.id != 0 { dict["id"] = Int(att.id); dict["stickerId"] = Int(att.id) }
                if mappedType == "chat.recommended" && att.action.isEmpty && !att.href.isEmpty {
                    dict["action"] = "recommened.link"
                }
                return dict
            }
            if trimmedContent.hasPrefix("{"),
               let d = trimmedContent.data(using: .utf8),
               let parsed = JSONLossless.parseObject(d) {
                return parsed
            }
            return trimmedContent
        }()

        var rawWire: [String: Any] = [
            "msgId": (!proto.globalId.isEmpty && proto.globalId != "0") ? proto.globalId : "",
            "cliMsgId": proto.clientId > 0 ? String(proto.clientId) : "",
            "uidFrom": isMine ? (myUid.isEmpty ? "0" : myUid) : senderUid,
            "idTo": ZaloWireParser.isGroupId(convId) ? ZaloWireParser.cleanGroupId(convId) : (isMine ? convId : myUid),
            "msgType": mappedType,
            "ts": Int64(proto.timestamp),
            "content": contentValue,
            "isMine": isMine,
            "isGroup": ZaloWireParser.isGroupId(convId),
        ]
        if !senderName.isEmpty { rawWire["dName"] = senderName }
        if let avt = senderAvatar?.absoluteString, !avt.isEmpty { rawWire["avt"] = avt }

        if let mentions = proto.metaData?.mentions, !mentions.isEmpty {
            rawWire["mentions"] = mentions.map { m -> [String: Any] in
                let mappedUid = (m.type == 1 || m.uid == "-1") ? "-1" : (globalIdToUserId[m.uid] ?? m.uid)
                return [
                    "uid": mappedUid,
                    "pos": Int(m.pos),
                    "len": Int(m.len),
                    "type": Int(m.type),
                ]
            }
        }
        if let q = proto.metaData?.quote, (!q.msg.isEmpty || !q.attach.isEmpty) {
            let mappedOwner = globalIdToUserId[q.ownerId] ?? q.ownerId
            rawWire["quote"] = [
                "ownerId": mappedOwner,
                "fromD": q.fromD,
                "msg": q.msg.isEmpty ? "[Đính kèm]" : q.msg,
                "ts": q.ts,
                "cliMsgId": q.cliMsgId,
                "globalMsgId": q.globalMsgId,
            ]
        }

        let parsedEvent = ZaloWireParser.parseWireMessage(
            rawWire,
            myUid: myUid,
            fallbackConvId: convId,
            isGroupHint: ZaloWireParser.isGroupId(convId),
            selfConvId: selfConvId,
            nameLookup: nameLookup
        )
        if case .message(var chatMsg, var stored) = parsedEvent {
            // A group reminder info line gets the official "Xem" (opens that reminder), drawn as a notice line with an
            // alarm icon. Group only: the official client fetches a reminder by id (`getDetailReminder`,
            // `/api/board/topic/getReminder`, compact-app-pc byte 15175521) only for groups (byte 236769, 17604521); a 1-1
            // reminder opens from its local board (`getGroupTopicV2`, byte 11979772, filled from `/api/board/oneone/list`).
            if let zinstantInfo, ZaloWireParser.isGroupId(convId), let reminderId = zinstantReminderId(zinstantInfo) {
                chatMsg.kind = .notice(symbol: "alarm", text: chatMsg.text)
                chatMsg.cardButtons = [CardButton(ref: CardButton.reminderOpenRef(reminderId), label: "Xem")]
                stored = ZaloWireParser.encodeChatMessage(chatMsg, clientId: stored.clientId) ?? stored
            }
            return (chatMsg, stored)
        }
        return nil
    }
}

/// Shape-only statistics of one phone → PC transfer, written to engine.log when stage 2 ends: how many messages of
/// each `proto.Sync2.Message.msgType` became which kind (`dropped` = not imported), and for messages that end up as
/// text / unsupported / e-card or whose type is not in `wireMsgType`, the attach shape: action name, `params` keys,
/// `params.actions[].actionId`, keys of each action's `data`. Never values, ids or message text: tokens outside
/// `[A-Za-z0-9._-]` (or with a run of 5+ digits) are masked. `reminder` / `friend` only count messages whose text uses
/// the phone's reminder ("Nhắc hẹn:", "tạo nhắc hẹn mới") or new-friend ("vừa kết bạn", "Hãy gửi lời chào") wording.
struct SyncShapeStats: Sendable {
    private struct ShapeKey: Hashable, Sendable {
        let msgType: Int32
        let kindTag: String
        let shape: String
    }

    private struct ShapeCount: Sendable {
        var total = 0
        var reminder = 0
        var friend = 0
    }

    private struct TypeKind: Hashable, Sendable {
        let msgType: Int32
        let kindTag: String
    }

    private var typeKinds: [TypeKind: Int] = [:]
    private var shapes: [ShapeKey: ShapeCount] = [:]
    /// Webcontent (24) / WebcontentV2 (53), one level deeper: see `zinstantShape(of:)`.
    private var zinstants: [ShapeKey: ShapeCount] = [:]

    /// `kindTag` nil = the message was not imported (delete / undo / no timestamp).
    mutating func record(_ proto: ZaloSyncProtobufParser.ProtoMsg, kindTag: String?, text: String) {
        typeKinds[TypeKind(msgType: proto.msgType, kindTag: kindTag ?? "dropped"), default: 0] += 1
        guard let kindTag else { return }
        if proto.msgType == 24 || proto.msgType == 53 {
            Self.bump(&zinstants, ShapeKey(msgType: proto.msgType, kindTag: kindTag, shape: Self.zinstantShape(of: proto)), text: text)
        }
        let unmapped = ZaloSyncProtobufParser.knownWireMsgType(for: proto.msgType) == nil
        guard unmapped || ["text", "unsupported", "ecard"].contains(kindTag) else { return }
        Self.bump(&shapes, ShapeKey(msgType: proto.msgType, kindTag: kindTag, shape: Self.shape(of: proto)), text: text)
    }

    private static func bump(_ table: inout [ShapeKey: ShapeCount], _ key: ShapeKey, text: String) {
        var count = table[key] ?? ShapeCount()
        count.total += 1
        if text.hasPrefix("Nhắc hẹn:") || text.contains("tạo nhắc hẹn mới") { count.reminder += 1 }
        if text.contains("vừa kết bạn") || text.contains("Hãy gửi lời chào") { count.friend += 1 }
        table[key] = count
    }

    mutating func merge(_ other: SyncShapeStats) {
        for (key, n) in other.typeKinds { typeKinds[key, default: 0] += n }
        for (table, theirs) in [(\SyncShapeStats.shapes, other.shapes), (\SyncShapeStats.zinstants, other.zinstants)] {
            for (key, count) in theirs {
                var merged = self[keyPath: table][key] ?? ShapeCount()
                merged.total += count.total
                merged.reminder += count.reminder
                merged.friend += count.friend
                self[keyPath: table][key] = merged
            }
        }
    }

    /// One `msg types` line, then up to `maxShapes` `msg shape` lines and up to `maxShapes` `msg zinstant` lines,
    /// most frequent first.
    func logLines(maxShapes: Int = 40) -> [String] {
        guard !typeKinds.isEmpty else { return [] }
        let types = typeKinds
            .sorted { ($0.key.msgType, $0.key.kindTag) < ($1.key.msgType, $1.key.kindTag) }
            .map { "\($0.key.msgType)>\($0.key.kindTag)=\($0.value)" }
        var lines = ["sync-v2: msg types " + types.joined(separator: " ")]
        for (label, table) in [("shape", shapes), ("zinstant", zinstants)] {
            let ranked = table.sorted { lhs, rhs in
                if lhs.value.total != rhs.value.total { return lhs.value.total > rhs.value.total }
                if lhs.key.msgType != rhs.key.msgType { return lhs.key.msgType < rhs.key.msgType }
                return (lhs.key.kindTag, lhs.key.shape) < (rhs.key.kindTag, rhs.key.shape)
            }
            for (key, count) in ranked.prefix(maxShapes) {
                lines.append("sync-v2: msg \(label) type=\(key.msgType) kind=\(key.kindTag) n=\(count.total) reminder=\(count.reminder) friend=\(count.friend) \(key.shape)")
            }
            if ranked.count > maxShapes {
                lines.append("sync-v2: msg \(label)s shown=\(maxShapes) total=\(ranked.count)")
            }
        }
        return lines
    }

    /// A scalar as a masked token: numbers and booleans as written, strings through `token`, else `<obj>` / `<arr>`.
    private static func scalar(_ value: Any?) -> String {
        switch value {
        case nil, is NSNull: return "-"
        case let n as NSNumber: return CFGetTypeID(n) == CFBooleanGetTypeID() ? (n.boolValue ? "true" : "false") : token(n.stringValue)
        case let s as String: return token(s)
        case is [Any]: return "<arr>"
        default: return "<obj>"
        }
    }

    /// An object, or a JSON string holding one.
    private static func objectValue(_ value: Any?) -> [String: Any]? { ZaloSyncProtobufParser.jsonObject(value) }

    /// `none` / `json` / `text`: the shape of the content string.
    private static func contentKind(_ content: String) -> String {
        let trimmed = content.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return "none" }
        return trimmed.hasPrefix("{") || trimmed.hasPrefix("[") ? "json" : "text"
    }

    /// Webcontent params one level down: whether `pcItem` is there (the official importer needs it), the `type` /
    /// `layoutType` / `collapse` / `forceShowMsgInfo` values, the keys of `customMsg`, `customMsg.msg`, the
    /// `customMsg.highLightsV2` entries and `item`, `customMsg.actions[].actionType` with its `actionData` keys, the
    /// content shape and whether the attach has a title.
    private static func zinstantShape(of proto: ZaloSyncProtobufParser.ProtoMsg) -> String {
        guard let attach = proto.metaData?.attaches.first,
              let params = object(attach.params.trimmingCharacters(in: .whitespacesAndNewlines)) else {
            return "params=-"
        }
        func keys(_ dict: [String: Any]?) -> [String] { dict.map { Array($0.keys) } ?? [] }
        let custom = objectValue(params["customMsg"])
        let highlights = (custom?["highLightsV2"] ?? custom?["highLights"]) as? [Any] ?? []
        let actions = (custom?["actions"] as? [Any] ?? []).compactMap { $0 as? [String: Any] }
        return [
            "pc=\(ZaloSyncProtobufParser.hasPcItem(params) ? 1 : 0)",
            "ztype=\(scalar(params["type"]))",
            "layout=\(scalar(params["layoutType"]))",
            "collapse=\(scalar(params["collapse"]))",
            "force=\(scalar(params["forceShowMsgInfo"]))",
            "cmsg=\(keyList(keys(custom)))",
            "msg=\(keyList(keys(objectValue(custom?["msg"]))))",
            "hl=\(keyList(highlights.flatMap { keys($0 as? [String: Any]) }))",
            "act=\(keyList(actions.compactMap { ($0["actionType"] ?? $0["actionId"]) as? String }))",
            "actdata=\(keyList(actions.flatMap { keys(objectValue($0["actionData"] ?? $0["data"])) }))",
            "item=\(keyList(keys(objectValue(params["item"]))))",
            "content=\(contentKind(proto.content))",
            "title=\(attach.title.isEmpty ? 0 : 1)",
        ].joined(separator: " ")
    }

    private static func token(_ raw: String) -> String {
        let allowed = !raw.isEmpty && raw.count <= 48 && raw.unicodeScalars.allSatisfy { scalar in
            (scalar.isASCII && CharacterSet.alphanumerics.contains(scalar)) || "._-".unicodeScalars.contains(scalar)
        }
        guard allowed, raw.range(of: "[0-9]{5,}", options: .regularExpression) == nil else { return "?" }
        return raw
    }

    private static func keyList(_ keys: some Sequence<String>) -> String {
        let cleaned = Array(Set(keys.map(token))).sorted()
        guard !cleaned.isEmpty else { return "-" }
        return cleaned.count > 12 ? cleaned.prefix(12).joined(separator: ",") + ",…" : cleaned.joined(separator: ",")
    }

    private static func object(_ text: String) -> [String: Any]? {
        guard text.hasPrefix("{"), let data = text.data(using: .utf8) else { return nil }
        return JSONLossless.parseObject(data)
    }

    private static func shape(of proto: ZaloSyncProtobufParser.ProtoMsg) -> String {
        let attaches = proto.metaData?.attaches ?? []
        let content = contentKind(proto.content)
        guard let attach = attaches.first else {
            return "attach=0 action=- keys=- ids=- data=- content=\(content)"
        }
        let action = attach.action.isEmpty ? "-" : token(attach.action)
        var keys = "-", ids = "-", dataKeys = "-"
        if !attach.params.isEmpty {
            if let params = object(attach.params.trimmingCharacters(in: .whitespacesAndNewlines)) {
                keys = keyList(params.keys)
                let actions = (params["actions"] as? [Any] ?? []).compactMap { $0 as? [String: Any] }
                ids = keyList(actions.compactMap { $0["actionId"] as? String })
                dataKeys = keyList(actions.flatMap { entry -> [String] in
                    if let dict = entry["data"] as? [String: Any] { return Array(dict.keys) }
                    return (entry["data"] as? String).flatMap(object).map { Array($0.keys) } ?? []
                })
            } else {
                keys = "<nonjson>"
            }
        }
        return "attach=\(attaches.count) action=\(action) keys=\(keys) ids=\(ids) data=\(dataKeys) content=\(content)"
    }
}

// MARK: - Sync v2 Control Event Extraction & Request Planning

enum ZaloMobileSyncEvent: Sendable, Equatable {
    case transferAfterLogin(tempKey: String)
    case waitingConfirmOnPhone(syncId: String)
    case userConfirmed
    case userRejected
    case mobileBusy
    case uploadBatch(syncId: String, url: String, batchType: Int, idx: Int, isLast: Bool)
}

struct PlannedSyncPartition: Sendable, Equatable {
    let partition: String
    let convId: String
    let isGroup: Bool
    let globalId: String
}

struct ParsedPhoneMessage: Sendable {
    let convId: String
    let isGroup: Bool
    let isMine: Bool
    let senderGlobalId: String
    let senderUid: String
    let proto: ZaloSyncProtobufParser.ProtoMsg
}

struct DecryptedSyncBatchResult: Sendable {
    var databaseType: String
    var metaRecords: Int
    var messageRecords: Int
    var failedRecords: Int
    var deferred: Bool
    var parsedConversations: [ZaloSyncProtobufParser.ProtoConversation]
    var parsedMessages: [ParsedPhoneMessage]
    var syncedConvIds: Set<String>
    var replayedBatches: [(url: String, batchType: Int, idx: Int, isLast: Bool)]
}

struct SyncRequestSnapshot: Sendable {
    var batchesCount: Int
    var importedCount: Int
    var syncedConversationsCount: Int
    var syncedConvIds: Set<String> = []
    var lastActivity: Date?
    var lastSeen: Bool
    var inFlightCount: Int
    var isFulfilled: Bool
    var expectedDataBatches: Int? = nil
    var completedDataBatchesCount: Int = 0
}

enum ZaloPhoneSync {
    struct Diagnostics: Sendable, Equatable {
        let wasmAvailable: Bool
        let wasmBytes: Int
        let zstdAvailable: Bool
        let zstdBackend: String?
    }

    static func diagnostics() -> Diagnostics {
        let wasm = AsarWasmReader.loadZprotoWasm()
        let zstdBackend = ZstdDecompressor.availableBackend()
        return Diagnostics(
            wasmAvailable: wasm != nil,
            wasmBytes: wasm?.count ?? 0,
            zstdAvailable: zstdBackend != nil,
            zstdBackend: zstdBackend
        )
    }

    static let noLimit: Int64 = 2_147_483_647
    static let maxTimestamp: Int64 = 9_007_199_254_740_991
    static let transferBatchSize: Int = 2000
    /// Official `shared-worker.js` `buildPrepareQuery` enforces `e.getQueryCount() < 30` (at most 30 partitions per `cmd 590` request).
    static let partitionsPerRequest: Int = 30

    static func partitionName(globalId: String, isGroup: Bool) -> String {
        "\(isGroup ? "group" : "oneone")/\(globalId)"
    }

    static func extractMobileSyncEvents(_ root: [String: Any]) -> [ZaloMobileSyncEvent] {
        let dataNode = (root["data"] as? [String: Any]) ?? root
        var candidates: [[String: Any]] = []

        if let controls = dataNode["controls"] as? [[String: Any]] {
            candidates.append(contentsOf: controls)
        }
        if let actions = dataNode["actions"] as? [[String: Any]] {
            candidates.append(contentsOf: actions)
        }
        if let dataArr = root["data"] as? [[String: Any]] {
            for item in dataArr {
                if let sub = item["controls"] as? [[String: Any]] {
                    candidates.append(contentsOf: sub)
                } else {
                    candidates.append(item)
                }
            }
        }
        if candidates.isEmpty {
            candidates.append(dataNode)
        }

        var events: [ZaloMobileSyncEvent] = []
        for item in candidates {
            let contentObj: [String: Any] = {
                if let c = item["content"] as? [String: Any] { return c }
                if let s = item["content"] as? String,
                   let d = s.data(using: .utf8),
                   let p = JSONLossless.parseObject(d) {
                    return p
                }
                return item
            }()

            let actType = JSONLossless.string(contentObj["act_type"] ?? item["act_type"])
            guard actType == "transfer_msg" || actType == "syncmsgmb" || actType == "transfer_sync2" else {
                continue
            }

            let act = JSONLossless.string(contentObj["act"] ?? item["act"] ?? item["action"])
            let parsedData: [String: Any] = {
                if let d = contentObj["data"] as? [String: Any] { return d }
                if let s = contentObj["data"] as? String {
                    let trimmed = s.trimmingCharacters(in: .whitespacesAndNewlines)
                    let wrapped = trimmed.hasPrefix("{") ? trimmed : "{\(trimmed)}"
                    if let d = wrapped.data(using: .utf8), let p = JSONLossless.parseObject(d) {
                        return p
                    }
                }
                return [:]
            }()

            switch act {
            case "transfer_after_login":
                let tk = JSONLossless.string(parsedData["temp_key"]).trimmingCharacters(in: .whitespacesAndNewlines)
                if !tk.isEmpty {
                    events.append(.transferAfterLogin(tempKey: tk))
                }
            case "user_confirm":
                let ua = JSONLossless.int64(parsedData["user_action"]) ?? -1
                if ua == 1 || ua == 3 {
                    events.append(.userConfirmed)
                } else if ua == 2 {
                    events.append(.mobileBusy)
                } else if ua == 0 {
                    events.append(.userRejected)
                }
            case "transfer_status":
                let st = JSONLossless.int64(parsedData["status"]) ?? -1
                let sid = JSONLossless.string(parsedData["syncId"])
                switch st {
                case 3: events.append(.waitingConfirmOnPhone(syncId: sid))
                case 4, 5: events.append(.userConfirmed)
                case 6, 7: events.append(.userRejected)
                case 8: events.append(.mobileBusy)
                default: break
                }
            case "upload_batch":
                let url = JSONLossless.string(parsedData["msgUrl"] ?? parsedData["url"]).trimmingCharacters(in: .whitespacesAndNewlines)
                let sid = JSONLossless.string(parsedData["syncId"]).trimmingCharacters(in: .whitespacesAndNewlines)
                guard !url.isEmpty, !sid.isEmpty else { continue }
                let batchType = Int(JSONLossless.int64(parsedData["batchType"]) ?? 0)
                let idx = Int(JSONLossless.int64(parsedData["idx"]) ?? -1)
                let isLast = JSONLossless.int64(parsedData["isLast"]) == 1 || (parsedData["isLast"] as? Bool == true)
                events.append(.uploadBatch(syncId: sid, url: url, batchType: batchType, idx: idx, isLast: isLast))
            default:
                break
            }
        }
        return events
    }

    static func buildPlan(
        conversations: [(id: String, isGroup: Bool)],
        userGlobalIds: [String: String],
        groupGlobalIds: [String: String],
        send2MeId: String?,
        phoneTimestamps: [String: UInt64] = [:]
    ) -> (partitions: [PlannedSyncPartition], globalIdToUserId: [String: String], skipped: Int) {
        var globalIdToUserId: [String: String] = [:]
        globalIdToUserId.reserveCapacity(userGlobalIds.count)
        for (uid, gid) in userGlobalIds where !uid.isEmpty && !gid.isEmpty {
            globalIdToUserId[gid] = uid
        }

        var indexed: [(order: Int, ts: UInt64, part: PlannedSyncPartition)] = []
        var seen = Set<String>()
        var skipped = 0
        let filterByPhone = !phoneTimestamps.isEmpty

        for (idx, item) in conversations.enumerated() {
            guard !item.id.isEmpty, item.id != send2MeId else { continue }
            let key = "\(item.isGroup ? "g" : "u"):\(item.id)"
            guard seen.insert(key).inserted else { continue }

            if item.isGroup {
                let cleanGrid = ZaloWireParser.cleanGroupId(item.id)
                if let gid = groupGlobalIds[cleanGrid], !gid.isEmpty {
                    if filterByPhone && phoneTimestamps[gid] == nil {
                        continue
                    }
                    indexed.append((
                        order: idx,
                        ts: phoneTimestamps[gid] ?? 0,
                        part: PlannedSyncPartition(
                            partition: partitionName(globalId: gid, isGroup: true),
                            convId: ZaloWireParser.groupConvId(cleanGrid),
                            isGroup: true,
                            globalId: gid
                        )
                    ))
                } else {
                    skipped += 1
                }
            } else {
                let cleanUid = ZaloWireParser.stripUserPrefix(item.id)
                if let gid = userGlobalIds[cleanUid], !gid.isEmpty {
                    if filterByPhone && phoneTimestamps[gid] == nil {
                        continue
                    }
                    indexed.append((
                        order: idx,
                        ts: phoneTimestamps[gid] ?? 0,
                        part: PlannedSyncPartition(
                            partition: partitionName(globalId: gid, isGroup: false),
                            convId: cleanUid,
                            isGroup: false,
                            globalId: gid
                        )
                    ))
                } else {
                    skipped += 1
                }
            }
        }

        if filterByPhone {
            indexed.sort { a, b in
                if a.ts != b.ts { return a.ts > b.ts }
                return a.order < b.order
            }
        }

        return (indexed.map(\.part), globalIdToUserId, skipped)
    }

    static func buildConversationSyncPayload(
        syncId: String,
        ikPubB64: String,
        ekPubB64: String,
        tempKey: String,
        deviceName: String,
        ussidx: Int
    ) -> [String: Any] {
        [
            "syncId": syncId,
            "syncType": 0,
            "ek": ekPubB64,
            "ik": ikPubB64,
            "toDevice": 0,
            "tempKey": tempKey,
            "deviceName": deviceName.isEmpty ? "Mac" : deviceName,
            "req": [
                "type": "conversation",
                "priority": 1,
                "queries": [[
                    "partition": "",
                    "from": 0,
                    "to": maxTimestamp,
                    "limit": noLimit,
                ]],
                "batchSize": transferBatchSize,
            ],
            "ver": 1,
            "ussidx": ussidx,
        ]
    }

    static func buildSyncRequestPayload(
        syncId: String,
        ikPubB64: String,
        ekPubB64: String,
        tempKey: String,
        deviceName: String,
        partitions: [PlannedSyncPartition],
        ussidx: Int,
        batchSize: Int = transferBatchSize
    ) -> [String: Any] {
        let queries: [[String: Any]] = partitions.map {
            [
                "partition": $0.partition,
                "from": 0,
                "to": maxTimestamp,
                "limit": noLimit,
            ]
        }
        return [
            "syncId": syncId,
            "syncType": 0,
            "ek": ekPubB64,
            "ik": ikPubB64,
            "toDevice": 0,
            "tempKey": tempKey,
            "deviceName": deviceName.isEmpty ? "Mac" : deviceName,
            "req": [
                "type": "message",
                "priority": 1,
                "queries": queries,
                "batchSize": batchSize,
            ],
            "ver": 1,
            "ussidx": ussidx,
        ]
    }
}

// MARK: - Sync Coordinator Actor

actor ZaloPhoneSyncCoordinator {
    enum CoordinatorError: Error, LocalizedError {
        case wasmUnavailable
        case keyGenerationFailed
        case unknownSyncRequest
        case decryptFailed(String)

        var errorDescription: String? {
            switch self {
            case .wasmUnavailable: "Không tìm thấy mô-đun giải mã đồng bộ (libzproto)."
            case .keyGenerationFailed: "Không tạo được khoá đồng bộ."
            case .unknownSyncRequest: "Gói đồng bộ không thuộc yêu cầu nào đang chạy."
            case .decryptFailed(let msg): "Không giải mã được gói đồng bộ: \(msg)"
            }
        }
    }

    struct PersistedIdentityKey: Codable, Sendable {
        var ikPubB64: String
        var ikPub: Data
        var ikPriv: Data
    }

    private struct ActiveSyncRequest {
        let syncId: String
        let databaseType: String
        let createdAt: Date
        let ikPub: Data
        let ikPriv: Data
        let ekPriv: Data
        var sessionBytes: Data?
        let partitionsById: [String: PlannedSyncPartition]
        var globalIdToUserId: [String: String]
        var seenBatchKeys: Set<String> = []
        var pendingURLs: [(url: String, batchType: Int, idx: Int, isLast: Bool)] = []
        var batchesCount: Int = 0
        var importedCount: Int = 0
        var syncedConvIds: Set<String> = []
        var lastActivity: Date?
        var lastSeen: Bool = false
        var metaReceived: Bool = false
        var expectedDataBatches: Int?
        var completedDataBatches: Set<Int> = []
        var inFlightCount: Int = 0
    }

    private var jsRuntime: JSRuntime?
    private var wasmReady = false
    private(set) var latestTempKey: String = ""
    private var ownGlobalId: String = ""
    private var identityKey: PersistedIdentityKey?
    private var activeRequests: [String: ActiveSyncRequest] = [:]

    func setLatestTempKey(_ key: String) {
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            latestTempKey = trimmed
        }
    }

    func setOwnGlobalId(_ gid: String) {
        if !gid.isEmpty {
            ownGlobalId = gid
        }
    }

    func loadIdentityKey(_ key: PersistedIdentityKey?) {
        if let key, !key.ikPubB64.isEmpty, !key.ikPub.isEmpty, !key.ikPriv.isEmpty {
            identityKey = key
        }
    }

    func currentIdentityKey() -> PersistedIdentityKey? {
        identityKey
    }

    func resetAll() async {
        activeRequests.removeAll()
        wasmReady = false
        let oldRuntime = jsRuntime
        jsRuntime = nil
        await oldRuntime?.close()
    }

    func activeSyncIds() -> [String] {
        Array(activeRequests.keys)
    }

    func removeRequest(syncId: String) {
        activeRequests.removeValue(forKey: syncId)
    }

    func hasActiveRequest(syncId: String) -> Bool {
        activeRequests[syncId] != nil
    }

    func prepareWasm() async -> Bool {
        if wasmReady, jsRuntime != nil { return true }
        guard let wasmData = AsarWasmReader.loadZprotoWasm() else {
            Task { @MainActor in
                EngineLog.shared.write("sync-v2: libzproto_wasm_bg not found")
            }
            return false
        }
        do {
            let rt: JSRuntime
            if let existing = jsRuntime {
                rt = existing
            } else {
                rt = try JSRuntime(name: "zproto-sync")
                try await rt.loadModule("zalo-zproto-sync.js")
                jsRuntime = rt
            }
            let ok = try await rt.callAsync("ZaloZprotoSync.init", [.bytes(wasmData)])
            wasmReady = (ok.boolValue == true)
            return wasmReady
        } catch {
            Task { @MainActor in
                EngineLog.shared.write("sync-v2: wasm init failed \(error.localizedDescription)")
            }
            return false
        }
    }

    private func ensureIdentityAndNewEphemeral() async throws -> (ik: PersistedIdentityKey, ekPubB64: String, ekPriv: Data) {
        guard await prepareWasm(), let rt = jsRuntime else {
            throw CoordinatorError.wasmUnavailable
        }
        let keysVal = try await rt.callAsync("ZaloZprotoSync.generateKeys")
        guard let genIkPubB64 = keysVal["ikPubB64"]?.stringValue, !genIkPubB64.isEmpty,
              let ekPubB64 = keysVal["ekPubB64"]?.stringValue, !ekPubB64.isEmpty,
              let genIkPub = keysVal["ikPub"]?.dataValue, !genIkPub.isEmpty,
              let genIkPriv = keysVal["ikPriv"]?.dataValue, !genIkPriv.isEmpty,
              let ekPriv = keysVal["ekPriv"]?.dataValue, !ekPriv.isEmpty else {
            throw CoordinatorError.keyGenerationFailed
        }
        let ik: PersistedIdentityKey
        if let existing = identityKey {
            ik = existing
        } else {
            let created = PersistedIdentityKey(ikPubB64: genIkPubB64, ikPub: genIkPub, ikPriv: genIkPriv)
            identityKey = created
            ik = created
        }
        return (ik, ekPubB64, ekPriv)
    }

    private static func makeSyncId() -> String {
        var rngBytes = [UInt8](repeating: 0, count: 16)
        _ = SecRandomCopyBytes(kSecRandomDefault, 16, &rngBytes)
        return rngBytes.map { String(format: "%02x", $0) }.joined()
    }

    func registerConversationRequest(
        deviceName: String,
        ussidx: Int
    ) async throws -> (syncId: String, innerData: ZaloJSONBox) {
        let (ik, ekPubB64, ekPriv) = try await ensureIdentityAndNewEphemeral()
        let syncId = Self.makeSyncId()

        activeRequests[syncId] = ActiveSyncRequest(
            syncId: syncId,
            databaseType: "conversation",
            createdAt: Date(),
            ikPub: ik.ikPub,
            ikPriv: ik.ikPriv,
            ekPriv: ekPriv,
            sessionBytes: nil,
            partitionsById: [:],
            globalIdToUserId: [:]
        )

        let oneTimeKey = ussidx == 0 ? latestTempKey : ""
        if ussidx == 0 { latestTempKey = "" }

        let payload = ZaloPhoneSync.buildConversationSyncPayload(
            syncId: syncId,
            ikPubB64: ik.ikPubB64,
            ekPubB64: ekPubB64,
            tempKey: oneTimeKey,
            deviceName: deviceName,
            ussidx: ussidx
        )
        return (syncId, ZaloJSONBox(payload))
    }

    func registerChunkRequest(
        chunk: [PlannedSyncPartition],
        globalIdToUserId: [String: String],
        deviceName: String,
        ussidx: Int,
        batchSize: Int = ZaloPhoneSync.transferBatchSize
    ) async throws -> (syncId: String, innerData: ZaloJSONBox) {
        let (ik, ekPubB64, ekPriv) = try await ensureIdentityAndNewEphemeral()
        let syncId = Self.makeSyncId()

        let partMap = Dictionary(uniqueKeysWithValues: chunk.map { ($0.partition, $0) })
        activeRequests[syncId] = ActiveSyncRequest(
            syncId: syncId,
            databaseType: "message",
            createdAt: Date(),
            ikPub: ik.ikPub,
            ikPriv: ik.ikPriv,
            ekPriv: ekPriv,
            sessionBytes: nil,
            partitionsById: partMap,
            globalIdToUserId: globalIdToUserId
        )

        let oneTimeKey = ussidx == 0 ? latestTempKey : ""
        if ussidx == 0 { latestTempKey = "" }

        let payload = ZaloPhoneSync.buildSyncRequestPayload(
            syncId: syncId,
            ikPubB64: ik.ikPubB64,
            ekPubB64: ekPubB64,
            tempKey: oneTimeKey,
            deviceName: deviceName,
            partitions: chunk,
            ussidx: ussidx,
            batchSize: batchSize
        )
        return (syncId, ZaloJSONBox(payload))
    }

    func generateKeyPairForTesting() async throws -> (ikPubB64: String, ikPub: Data, ikPriv: Data, ekPubB64: String, ekPriv: Data) {
        let (ik, ekPubB64, ekPriv) = try await ensureIdentityAndNewEphemeral()
        return (ik.ikPubB64, ik.ikPub, ik.ikPriv, ekPubB64, ekPriv)
    }

    func noteBatchStarted(syncId: String) {
        guard var req = activeRequests[syncId] else { return }
        req.inFlightCount += 1
        req.lastActivity = Date()
        activeRequests[syncId] = req
    }

    func noteBatchFinished(syncId: String) {
        guard var req = activeRequests[syncId] else { return }
        req.inFlightCount = max(0, req.inFlightCount - 1)
        req.lastActivity = Date()
        activeRequests[syncId] = req
    }

    func decryptAndParseBatch(
        syncId: String,
        rawBytes: Data,
        url: String,
        batchType: Int = 0,
        idx: Int = -1,
        isLast: Bool,
        myUid: String
    ) async throws -> DecryptedSyncBatchResult {
        guard var req = activeRequests[syncId] else {
            throw CoordinatorError.unknownSyncRequest
        }
        let dedupKey = idx >= 0 ? "\(batchType):\(idx)" : url
        if idx >= 0 {
            if req.seenBatchKeys.contains(dedupKey) {
                return DecryptedSyncBatchResult(
                    databaseType: req.databaseType,
                    metaRecords: 0,
                    messageRecords: 0,
                    failedRecords: 0,
                    deferred: false,
                    parsedConversations: [],
                    parsedMessages: [],
                    syncedConvIds: [],
                    replayedBatches: []
                )
            }
            req.seenBatchKeys.insert(dedupKey)
            activeRequests[syncId] = req
        }
        guard await prepareWasm(), let rt = jsRuntime else {
            throw CoordinatorError.wasmUnavailable
        }

        let hadSession = (req.sessionBytes != nil)
        let resultVal = try await rt.callAsync("ZaloZprotoSync.decryptBatch", [
            .bytes(rawBytes),
            .bytes(req.ikPub),
            .bytes(req.ikPriv),
            .bytes(req.ekPriv),
            req.sessionBytes.map { .bytes($0) } ?? .null,
        ])

        let nextSession = resultVal["session"]?.dataValue
        let metaCount = resultVal["metaCount"]?.intValue ?? 0
        let msgCount = resultVal["msgCount"]?.intValue ?? 0
        let failedCount = resultVal["failedCount"]?.intValue ?? 0
        let recordsArr = resultVal["records"]?.arrayValue ?? []

        if recordsArr.isEmpty && failedCount > 0 && !hadSession {
            if var mut = activeRequests[syncId] {
                if idx >= 0 { mut.seenBatchKeys.remove(dedupKey) }
                mut.pendingURLs.append((url: url, batchType: batchType, idx: idx, isLast: isLast))
                activeRequests[syncId] = mut
            }
            let shortId = String(syncId.prefix(8))
            Task { @MainActor in
                EngineLog.shared.write("sync-v2: deferred batch sync=\(shortId) bytes=\(rawBytes.count)")
            }
            return DecryptedSyncBatchResult(
                databaseType: req.databaseType,
                metaRecords: metaCount,
                messageRecords: msgCount,
                failedRecords: failedCount,
                deferred: true,
                parsedConversations: [],
                parsedMessages: [],
                syncedConvIds: [],
                replayedBatches: []
            )
        }

        var parsedConversations: [ZaloSyncProtobufParser.ProtoConversation] = []
        var parsedMessages: [ParsedPhoneMessage] = []
        var touchedConvs = Set<String>()
        var unknownPartitions = 0
        var zstdFailedCount = 0

        func decompressRecord(_ plainData: Data) -> Data? {
            guard ZstdDecompressor.hasZstdMagic(plainData) else { return plainData }
            if let out = ZstdDecompressor.decompressZstd(plainData) { return out }
            zstdFailedCount += 1
            return nil
        }

        if req.databaseType == "conversation" {
            for entry in recordsArr {
                guard let plainData = entry["plain"]?.dataValue,
                      let decompressed = decompressRecord(plainData) else { continue }
                let convs = ZaloSyncProtobufParser.parseConversationSyncChunk(decompressed)
                parsedConversations.append(contentsOf: convs)
            }
        } else {
            for entry in recordsArr {
                guard let plainData = entry["plain"]?.dataValue,
                      let decompressed = decompressRecord(plainData) else { continue }
                let partitions = ZaloSyncProtobufParser.parseSyncChunk(decompressed)
                for part in partitions {
                    guard let target = req.partitionsById[part.id] else {
                        if !part.messages.isEmpty { unknownPartitions += 1 }
                        continue
                    }
                    if !target.isGroup && ownGlobalId.isEmpty {
                        if let discovered = part.messages.map(\.senderId).first(where: { !$0.isEmpty && $0 != target.globalId }) {
                            ownGlobalId = discovered
                        }
                    }
                    for m in part.messages where m.timestamp > 0 {
                        let isMine: Bool = target.isGroup
                            ? (!ownGlobalId.isEmpty && m.senderId == ownGlobalId)
                            : (m.senderId != target.globalId)
                        let senderUid: String = {
                            if isMine { return myUid }
                            if target.isGroup {
                                return req.globalIdToUserId[m.senderId] ?? m.senderId
                            }
                            return target.convId
                        }()
                        parsedMessages.append(ParsedPhoneMessage(
                            convId: target.convId,
                            isGroup: target.isGroup,
                            isMine: isMine,
                            senderGlobalId: m.senderId,
                            senderUid: senderUid,
                            proto: m
                        ))
                        touchedConvs.insert(target.convId)
                    }
                }
            }
        }

        var toReplay: [(url: String, batchType: Int, idx: Int, isLast: Bool)] = []
        let recordItemCount = req.databaseType == "conversation" ? parsedConversations.count : parsedMessages.count
        let isDataBatch = (batchType == 1) || (msgCount > 0 && metaCount == 0)
        if var mut = activeRequests[syncId] {
            if let nextSession, !nextSession.isEmpty {
                mut.sessionBytes = nextSession
            }
            if !hadSession && mut.sessionBytes != nil && !mut.pendingURLs.isEmpty {
                toReplay = mut.pendingURLs
                mut.pendingURLs.removeAll()
            }
            mut.batchesCount += 1
            mut.importedCount += recordItemCount
            mut.syncedConvIds.formUnion(touchedConvs)
            mut.lastActivity = Date()
            if metaCount > 0 || batchType == 2 {
                mut.metaReceived = true
            }
            if isDataBatch {
                if idx >= 0 {
                    mut.completedDataBatches.insert(idx)
                }
                if isLast {
                    mut.lastSeen = true
                    if idx >= 0 {
                        mut.expectedDataBatches = idx + 1
                    }
                }
            }
            activeRequests[syncId] = mut
        }

        let shortId = String(syncId.prefix(8))
        let dbLabel = req.databaseType
        let zstdFailed = zstdFailedCount
        let totalFailed = failedCount + zstdFailed
        Task { @MainActor in
            EngineLog.shared.write("sync-v2: batch db=\(dbLabel) sync=\(shortId) bytes=\(rawBytes.count) meta=\(metaCount) msg=\(msgCount) failed=\(totalFailed) zstd_fail=\(zstdFailed) parsed=\(recordItemCount) unknown_part=\(unknownPartitions)")
        }

        return DecryptedSyncBatchResult(
            databaseType: req.databaseType,
            metaRecords: metaCount,
            messageRecords: msgCount,
            failedRecords: totalFailed,
            deferred: false,
            parsedConversations: parsedConversations,
            parsedMessages: parsedMessages,
            syncedConvIds: touchedConvs,
            replayedBatches: toReplay
        )
    }

    func requestSnapshot(syncId: String) -> SyncRequestSnapshot? {
        guard let req = activeRequests[syncId] else { return nil }
        let fulfilled: Bool = {
            guard req.inFlightCount == 0, req.pendingURLs.isEmpty else { return false }
            if let expected = req.expectedDataBatches {
                return req.completedDataBatches.count >= expected
            }
            return false
        }()
        return SyncRequestSnapshot(
            batchesCount: req.batchesCount,
            importedCount: req.importedCount,
            syncedConversationsCount: req.syncedConvIds.count,
            syncedConvIds: req.syncedConvIds,
            lastActivity: req.lastActivity,
            lastSeen: req.lastSeen,
            inFlightCount: req.inFlightCount,
            isFulfilled: fulfilled,
            expectedDataBatches: req.expectedDataBatches,
            completedDataBatchesCount: req.completedDataBatches.count
        )
    }
}
