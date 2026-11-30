import Foundation
@testable import Olaz

extension ZaloEngine {
    /// An engine on its own throwaway data directory with the Keychain off: never the real profile of a running Olaz.
    /// Use this instead of `ZaloEngine()` in tests (which `TestEnvironment` also redirects, as a safety net).
    @MainActor static func isolated() -> ZaloEngine {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-test-engine-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        return ZaloEngine(dataDirectory: root, useKeychain: false)
    }
}
