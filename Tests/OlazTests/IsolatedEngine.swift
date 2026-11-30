import Foundation
import Testing
@testable import Olaz

/// The folder holding every `ZaloEngine.isolated()` data directory of this test process.
private func isolatedEnginesFolder() -> URL {
    FileManager.default.temporaryDirectory.appendingPathComponent("olaz-test-engines-\(getpid())", isDirectory: true)
}

/// Created once per process; deleted when the process exits, so test runs leave no data directories behind.
private let isolatedEnginesRoot: URL = {
    let root = isolatedEnginesFolder()
    try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    atexit { try? FileManager.default.removeItem(at: isolatedEnginesFolder()) }
    return root
}()

extension ZaloEngine {
    /// An engine on its own throwaway data directory with the Keychain off: never the real profile of a running Olaz.
    /// Use this instead of `ZaloEngine()` in tests (which `TestEnvironment` also redirects, as a safety net). The
    /// directory is deleted with the rest of this process's engines when the test process exits.
    @MainActor static func isolated() -> ZaloEngine {
        let root = isolatedEnginesRoot.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        return ZaloEngine(dataDirectory: root, useKeychain: false)
    }

    /// `isolated()` with its core started. The calling test fails if the core does not start.
    @MainActor static func isolatedWithCore() async throws -> ZaloEngine {
        let engine = isolated()
        _ = try #require(await engine.ensureCoreEngine())
        return engine
    }
}
