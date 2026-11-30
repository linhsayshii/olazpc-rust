import Foundation
import Testing
@testable import Olaz

/// The test suite never reaches the real profile or the Keychain of a running Olaz, even through `ZaloEngine()` /
/// `ZaloSessionClient()` defaults (`TestEnvironment`).
@Suite struct TestIsolationTests {
    private static let realProfile = ZaloPlatform.defaultUserData.standardizedFileURL.path
    private static let temp = FileManager.default.temporaryDirectory.standardizedFileURL.path

    @Test func thisProcessIsDetectedAsATestProcess() {
        #expect(TestEnvironment.isTestProcess)
    }

    @Test @MainActor func defaultEngineUsesATempDirectoryWithoutKeychain() async {
        let engine = ZaloEngine()
        let dir = engine.dataDirectory.standardizedFileURL.path
        #expect(dir != Self.realProfile)
        #expect(dir.hasPrefix(Self.temp))
        #expect(await engine.sessionClient.useKeychain == false)
        #expect(await engine.sessionClient.dataDirectory.standardizedFileURL.path == dir)
    }

    @Test @MainActor func explicitRealProfileAndKeychainAreRefused() async {
        let engine = ZaloEngine(dataDirectory: ZaloPlatform.defaultUserData, useKeychain: true)
        #expect(engine.dataDirectory.standardizedFileURL.path != Self.realProfile)
        #expect(await engine.sessionClient.useKeychain == false)

        let client = ZaloSessionClient(dataDirectory: ZaloPlatform.defaultUserData, useKeychain: true)
        #expect(await client.dataDirectory.standardizedFileURL.path != Self.realProfile)
        #expect(await client.useKeychain == false)
    }

    @Test func explicitTempDirectoryIsKeptWithKeychainOff() {
        let dir = URL(fileURLWithPath: Self.temp).appendingPathComponent("olaz-isolation-\(UUID().uuidString)")
        let storage = TestEnvironment.storage(dataDirectory: dir, useKeychain: true)
        #expect(storage == TestEnvironment.Storage(dataDirectory: dir, useKeychain: false, redirected: false))
    }

    /// Production (not a test process) keeps the caller's values and the old defaults.
    @Test func productionDefaultsAreUnchanged() {
        let defaults = TestEnvironment.storage(dataDirectory: nil, useKeychain: nil, isTest: false)
        #expect(defaults == TestEnvironment.Storage(dataDirectory: ZaloPlatform.defaultUserData, useKeychain: true, redirected: false))
        let explicit = TestEnvironment.storage(dataDirectory: ZaloPlatform.defaultUserData, useKeychain: false, isTest: false)
        #expect(explicit.dataDirectory == ZaloPlatform.defaultUserData && !explicit.useKeychain && !explicit.redirected)
    }

    @Test func redirectedDefaultIsAFreshTempDirectory() {
        let a = TestEnvironment.storage(dataDirectory: nil, useKeychain: nil)
        let b = TestEnvironment.storage(dataDirectory: nil, useKeychain: nil)
        #expect(a.redirected && b.redirected)
        #expect(a.dataDirectory != b.dataDirectory)
        #expect(!a.useKeychain && !b.useKeychain)
    }

    /// `ZaloEngine.isolated()` directories sit under one folder per test process, which is deleted when it exits.
    @Test @MainActor func isolatedEnginesShareOneFolderPerProcess() {
        let a = ZaloEngine.isolated().dataDirectory
        let b = ZaloEngine.isolated().dataDirectory
        #expect(a != b)
        #expect(a.deletingLastPathComponent() == b.deletingLastPathComponent())
        #expect(a.deletingLastPathComponent().lastPathComponent == "olaz-test-engines-\(getpid())")
    }
}
