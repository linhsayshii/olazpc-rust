import Foundation

/// Keeps the test suite away from the real profile. A `ZaloEngine()` or `ZaloSessionClient()` built with defaults
/// would otherwise open `~/Library/Application Support/Olaz/ZaloData` and the Keychain session of the user's running
/// Olaz (one PC session per account: a second live session kicks theirs).
enum TestEnvironment {
    /// Whether this process runs tests (XCTest or swift-testing). Never true in the app or the CLI probes.
    static let isTestProcess: Bool = {
        let process = ProcessInfo.processInfo
        return process.environment["XCTestConfigurationFilePath"] != nil
            || ["xctest", "swiftpm-testing-helper"].contains(process.processName)
            || Bundle.main.bundlePath.hasSuffix(".xctest")
            || NSClassFromString("XCTestCase") != nil
    }()

    struct Storage: Equatable {
        var dataDirectory: URL
        var useKeychain: Bool
        /// The caller asked for the real profile under tests and got a throwaway directory instead.
        var redirected: Bool
    }

    /// Where an engine or session client keeps its data and whether it may use the Keychain. Outside tests the caller's
    /// values win (defaults: the real profile, Keychain on). Under tests the Keychain is always off and the real profile
    /// is replaced by a fresh temporary directory, whatever the caller passed.
    static func storage(dataDirectory: URL?, useKeychain: Bool?, isTest: Bool = isTestProcess) -> Storage {
        let requested = dataDirectory ?? ZaloPlatform.defaultUserData
        guard isTest else {
            return Storage(dataDirectory: requested, useKeychain: useKeychain ?? true, redirected: false)
        }
        guard requested.standardizedFileURL.path == ZaloPlatform.defaultUserData.standardizedFileURL.path else {
            return Storage(dataDirectory: requested, useKeychain: false, redirected: false)
        }
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-test-profile-\(UUID().uuidString)", isDirectory: true)
        try? FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        return Storage(dataDirectory: temp, useKeychain: false, redirected: true)
    }
}
