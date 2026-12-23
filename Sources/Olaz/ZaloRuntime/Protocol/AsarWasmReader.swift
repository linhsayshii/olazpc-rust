import Foundation

/// Reads Zalo's backup module out of the official `app.asar`.
enum AsarWasmReader {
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
            if let data = readWasmFromAsar(at: asarURL) { return data }
        }
        return nil
    }

    private static func isValidWasm(_ data: Data) -> Bool {
        data.count >= 8 && data.prefix(4) == Data([0x00, 0x61, 0x73, 0x6D])
    }

    /// Reads the module directly from an Electron ASAR archive without extraction.
    private static func readWasmFromAsar(at asarURL: URL) -> Data? {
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
            $0.hasPrefix("libzproto_backup_wasm_bg.") && $0.hasSuffix(".wasm")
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
