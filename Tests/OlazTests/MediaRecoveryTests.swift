import Testing
import Foundation
@testable import Olaz

@Suite struct MediaDiagnosticsTests {
    @Test func classifiesFailures() {
        #expect(MediaDiagnostics.classify(MediaLoader.LoadError.http(404)) == "http-404")
        #expect(MediaDiagnostics.classify(MediaLoader.LoadError.hostNotFound) == "dns")
        #expect(MediaDiagnostics.classify(URLError(.cannotFindHost)) == "dns")
        #expect(MediaDiagnostics.classify(URLError(.timedOut)) == "timeout")
        #expect(MediaDiagnostics.classify(URLError(.notConnectedToInternet)) == "offline")
        #expect(MediaDiagnostics.classify(URLError(.serverCertificateUntrusted)) == "tls")
        #expect(MediaDiagnostics.classify(MediaLoader.LoadError.undecodable) == "undecodable")
        #expect(MediaDiagnostics.classify(DoHResolver.ResolveError.notFound("x")) == "dns")
        #expect(MediaDiagnostics.classify(CancellationError()) == nil)
        #expect(MediaDiagnostics.classify(URLError(.cancelled)) == nil)
    }

    @Test func limiterDropsRepeatsAndCountsThem() {
        var limiter = MediaDiagnostics.Limiter(window: 60, maxPerMinute: 3)
        let t0 = Date(timeIntervalSince1970: 1_000)
        #expect(limiter.admit("a", now: t0) == 0)
        #expect(limiter.admit("a", now: t0.addingTimeInterval(1)) == nil)
        #expect(limiter.admit("a", now: t0.addingTimeInterval(2)) == nil)
        #expect(limiter.admit("a", now: t0.addingTimeInterval(61)) == 2)       // reports how many were dropped
        #expect(limiter.admit("b", now: t0.addingTimeInterval(62)) == 0)
        #expect(limiter.admit("c", now: t0.addingTimeInterval(63)) == 0)
        #expect(limiter.admit("d", now: t0.addingTimeInterval(64)) == nil)     // per-minute cap (3 since t0+0) reached
        #expect(limiter.admit("d", now: t0.addingTimeInterval(130)) == 1)      // new minute; one drop reported
    }

    @Test func lineCarriesHostAndClassOnly() {
        let line = MediaDiagnostics.line(kind: "image", host: "f28-zpc.zdn.vn", failureClass: "dns", suppressed: 4)
        #expect(line == "media fail kind=image host=f28-zpc.zdn.vn class=dns suppressed=4")
    }
}

@Suite struct MediaResolutionTests {
    @MainActor private final class ResolutionGate {
        var finish: CheckedContinuation<MediaResolution, Never>?
        var cancelled = false

        func wait() async -> MediaResolution {
            await withTaskCancellationHandler {
                await withCheckedContinuation { finish = $0 }
            } onCancel: {
                Task { @MainActor in self.cancelled = true }
            }
        }
    }

    @Test func parsesEngineJSON() {
        #expect(MediaResolution(json: ["state": "ok", "path": "/a/b.jpg"]) == .file(URL(fileURLWithPath: "/a/b.jpg")))
        #expect(MediaResolution(json: ["state": "ok"]) == .unavailable)
        #expect(MediaResolution(json: ["state": "expired"]) == .expired)
        #expect(MediaResolution(json: ["state": "unavailable", "reason": "x"]) == .unavailable)
        #expect(MediaResolution(json: nil) == .unavailable)
    }

    @MainActor @Test func resolverDedupesCachesAndForcesRetry() async {
        let resolver = MediaResolver(maxConcurrent: 2)
        var calls = 0
        let unavailable: @MainActor () async -> MediaResolution = { calls += 1; try? await Task.sleep(for: .milliseconds(30)); return .unavailable }
        async let a = resolver.resolve(key: "k", run: unavailable)
        async let b = resolver.resolve(key: "k", run: unavailable)
        _ = await (a, b)
        #expect(calls == 1)                                        // concurrent callers share one run
        _ = await resolver.resolve(key: "k", run: unavailable)
        #expect(calls == 1)                                        // "unavailable" is remembered briefly
        _ = await resolver.resolve(key: "k", force: true, run: unavailable)
        #expect(calls == 2)                                        // retry button bypasses it
        let expired = await resolver.resolve(key: "e") { .expired }
        let again = await resolver.resolve(key: "e") { .unavailable }
        #expect(expired == .expired && again == .expired)          // expired is final
    }

    // 1: a remembered file that the view could not decode is looked up again on retry.
    @MainActor @Test func forceDropsARememberedFileVerdict() async throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("bad-\(UUID().uuidString).jpg")
        try Data("not an image".utf8).write(to: file)
        defer { try? FileManager.default.removeItem(at: file) }
        let resolver = MediaResolver()
        var calls = 0
        let first = await resolver.resolve(key: "f") { calls += 1; return .file(file) }
        #expect(first == .file(file) && resolver.known("f") == .file(file))
        _ = await resolver.resolve(key: "f") { calls += 1; return .unavailable }
        #expect(calls == 1)                                        // remembered while the file exists
        let retried = await resolver.resolve(key: "f", force: true) { calls += 1; return .expired }
        #expect(calls == 2 && retried == .expired)
    }

    @MainActor @Test func resolverLimitsConcurrency() async {
        let resolver = MediaResolver(maxConcurrent: 2)
        var running = 0, peak = 0
        var tasks: [Task<MediaResolution, Never>] = []
        for i in 0..<6 {
            tasks.append(Task { @MainActor in
                await resolver.resolve(key: "k\(i)") {
                    running += 1; peak = max(peak, running)
                    try? await Task.sleep(for: .milliseconds(20))
                    running -= 1
                    return .expired
                }
            })
        }
        for task in tasks { _ = await task.value }
        #expect(peak <= 2)
    }

    @MainActor @Test func cancelledResolutionDoesNotRequireManualRetry() async throws {
        let resolver = MediaResolver()
        let gate = ResolutionGate()
        let first = Task { @MainActor in
            await resolver.resolve(key: "new-photo") { await gate.wait() }
        }
        try #require(await pollUntil { gate.finish != nil })
        first.cancel() // The row leaves the screen while its fallback lookup is running.
        try #require(await pollUntil { gate.cancelled })
        gate.finish?.resume(returning: .unavailable)
        _ = await first.value

        #expect(resolver.known("new-photo") == nil)
        // The next visible row must resolve immediately, without force/forgetFailures or a 30 s wait.
        let next = await resolver.resolve(key: "new-photo") { .unsupported }
        #expect(next == .unsupported)
    }

    @MainActor @Test func cancelledResolutionCannotReplaceANewerFile() async throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("photo-\(UUID().uuidString).png")
        try Data("local photo".utf8).write(to: file)
        defer { try? FileManager.default.removeItem(at: file) }
        let resolver = MediaResolver()
        let gate = ResolutionGate()
        let first = Task { @MainActor in
            await resolver.resolve(key: "photo") { await gate.wait() }
        }
        try #require(await pollUntil { gate.finish != nil })
        first.cancel()
        try #require(await pollUntil { gate.cancelled })
        let ready = await resolver.resolve(key: "photo") { .file(file) }
        #expect(ready == .file(file))
        gate.finish?.resume(returning: .unavailable) // Old cancelled work completes after the replacement.
        _ = await first.value
        #expect(resolver.known("photo") == .file(file))
        let later = await resolver.resolve(key: "photo") { .unavailable }
        #expect(later == .file(file))
    }

    // 8: queued work whose views are gone is dropped, and the newest request is served first.
    // Driven by state, not sleeps: a slow runner must not let the head finish before the others queue.
    @MainActor @Test func queueIsLIFOAndDropsCancelledWork() async throws {
        let resolver = MediaResolver(maxConcurrent: 1)
        var order: [String] = []
        var openHead: CheckedContinuation<Void, Never>?
        let head = Task { @MainActor in
            await resolver.resolve(key: "head") {
                await withCheckedContinuation { openHead = $0 }      // holds the only slot until the test opens it
                order.append("head"); return .expired
            }
        }
        try #require(await pollUntil { openHead != nil })
        let stale = Task { @MainActor in await resolver.resolve(key: "stale") { order.append("stale"); return .expired } }
        try #require(await pollUntil { resolver.queuedCount == 1 })
        let older = Task { @MainActor in await resolver.resolve(key: "older") { order.append("older"); return .expired } }
        try #require(await pollUntil { resolver.queuedCount == 2 })
        let newest = Task { @MainActor in await resolver.resolve(key: "newest") { order.append("newest"); return .expired } }
        try #require(await pollUntil { resolver.queuedCount == 3 })
        stale.cancel()                                            // its view scrolled away while queued
        try #require(await pollUntil { resolver.queuedCount == 2 })
        openHead?.resume()
        _ = await head.value; _ = await older.value; _ = await newest.value; _ = await stale.value
        #expect(order == ["head", "newest", "older"])
    }
}

@Suite struct LocalMediaFileTests {
    @Test func onlyOurDirectoriesAreReadable() {
        let inside = ZaloPlatform.defaultUserData.appendingPathComponent("ZaloPC/1/ZaloDownloads/resource/c/picture/x.jpg")
        #expect(MediaLoader.isAllowedLocalFile(inside))
        #expect(!MediaLoader.isAllowedLocalFile(URL(fileURLWithPath: "/etc/hosts")))
        #expect(!MediaLoader.isAllowedLocalFile(inside.appendingPathComponent("../../../../../../../../etc/hosts")))
        #expect(!MediaLoader.isAllowedLocalFile(URL(string: "https://example.com/a.jpg")!))
    }

    @Test func hostNotFoundIsNotRetried() async {
        // `.invalid` never resolves; for a non-Zalo host no DoH is involved, so this only checks the error is surfaced.
        let loader = MediaLoader(cacheDirectory: FileManager.default.temporaryDirectory.appendingPathComponent("ml-\(UUID().uuidString)"))
        await #expect(throws: (any Error).self) { _ = try await loader.data(for: URL(string: "https://nonexistent-host.invalid/a.jpg")!, deadline: 8) }
    }
}

extension Data {
    init(hex: String) {
        var out = Data()
        var index = hex.startIndex
        while index < hex.endIndex {
            let next = hex.index(index, offsetBy: 2)
            out.append(UInt8(hex[index..<next], radix: 16)!)
            index = next
        }
        self = out
    }
}

@Suite struct VideoPosterTests {
    @Test func detectsVideoSavedAsThumbnail() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let mp4 = dir.appendingPathComponent("a_t.jpg")
        try Data([0, 0, 0, 0x1c] + Array("ftypmp42".utf8) + [0, 0, 0, 1]).write(to: mp4)
        let jpeg = dir.appendingPathComponent("b_t.jpg")
        try Data([0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10] + Array("JFIF".utf8) + [0, 1]).write(to: jpeg)
        let tiny = dir.appendingPathComponent("c_t.jpg")
        try Data([0xFF, 0xD8]).write(to: tiny)
        #expect(VideoPoster.isVideo(mp4))
        #expect(!VideoPoster.isVideo(jpeg))
        #expect(!VideoPoster.isVideo(tiny))
        #expect(!VideoPoster.isVideo(dir.appendingPathComponent("missing")))
    }
}
