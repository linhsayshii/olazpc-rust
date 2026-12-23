import Foundation

/// Append-only diagnostics file: `~/Library/Application Support/Olaz/logs/engine.log`.
///
/// Records *shapes*, never secrets: IPC channel names with argument types,
/// request method/host/path/status (no query strings or bodies), renderer
/// console errors, and trusted-device step outcomes.
@MainActor
final class EngineLog {
    static let shared = EngineLog()

    let url: URL
    var onAppend: ((String) -> Void)?
    private var handle: FileHandle?
    private let formatter: DateFormatter = {
        let f = DateFormatter()
        f.dateFormat = "HH:mm:ss.SSS"
        return f
    }()

    /// `swift test` must not rotate the running app's log out from under it.
    private static var isTestProcess: Bool { TestEnvironment.isTestProcess }

    private init() {
        let dir = Self.isTestProcess
            ? FileManager.default.temporaryDirectory.appendingPathComponent("OlazTests-logs", isDirectory: true)
            : ZaloPlatform.defaultUserData.deletingLastPathComponent().appendingPathComponent("logs", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        url = dir.appendingPathComponent("engine.log")
        // Keep the previous run for comparison; cap size.
        let fm = FileManager.default
        if let size = (try? fm.attributesOfItem(atPath: url.path))?[.size] as? Int, size > 0 {
            let previous = dir.appendingPathComponent("engine.previous.log")
            try? fm.removeItem(at: previous)
            try? fm.moveItem(at: url, to: previous)
        }
        fm.createFile(atPath: url.path, contents: nil)
        handle = try? FileHandle(forWritingTo: url)
    }

    func write(_ line: String) {
        let text = "\(formatter.string(from: .now)) \(line.prefix(1500))\n"
        handle?.write(Data(text.utf8))
        onAppend?(String(text.dropLast()))
    }
}
