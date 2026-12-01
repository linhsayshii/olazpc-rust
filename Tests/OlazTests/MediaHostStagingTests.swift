import Foundation
import OlazCore
import Testing

@testable import Olaz

/// U15 host staging: the core stages one outgoing file per `op_id`. An upload whose bytes are not
/// staged must fail instead of sending a 0-byte file under the real size (PR #49 review).
@MainActor @Suite struct MediaHostStagingTests {
    /// An engine over its own temp data directory (the default one is the user's real data).
    private func isolatedEngine() throws -> (ZaloEngine, URL) {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-media-host-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return (ZaloEngine(dataDirectory: dir, useKeychain: false), dir)
    }

    @Test func uploadsWithoutAStagedFileFail() async throws {
        let (engine, dir) = try isolatedEngine()
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = await engine.hostMediaUploadFile(
            opId: 9_001, convId: "3001005", fileName: "notes.pdf", size: 3, clientId: "5001", isE2ee: false
        )
        guard case .otherError = file else {
            Issue.record("file upload without staged bytes: \(file)")
            return
        }
        let photo = await engine.hostMediaUploadPhoto(
            opId: 9_002, convId: "3001005", fileName: "a.jpg", size: 3, width: 1, height: 1, isE2ee: false
        )
        guard case .otherError = photo else {
            Issue.record("photo upload without staged bytes: \(photo)")
            return
        }
        let video = await engine.hostMediaUploadVideo(
            opId: 9_003, convId: "3001005", fileName: "b.mp4", size: 3, durationMs: 1000,
            width: 1, height: 1, hasThumb: false, isE2ee: false
        )
        guard case .otherError = video else {
            Issue.record("video upload without staged bytes: \(video)")
            return
        }
    }

    @Test func readingTheNextFileReplacesTheStagedEntry() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-staging-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let first = dir.appendingPathComponent("first.pdf")
        let second = dir.appendingPathComponent("second.pdf")
        try Data("one".utf8).write(to: first)
        try Data("second file".utf8).write(to: second)

        let (engine, engineDir) = try isolatedEngine()
        defer { try? FileManager.default.removeItem(at: engineDir) }
        _ = await engine.hostMediaReadOutgoingFile(opId: 9_010, path: first.path, name: "first.pdf", mode: "file")
        let probe = await engine.hostMediaReadOutgoingFile(opId: 9_010, path: second.path, name: "second.pdf", mode: "file")
        #expect(probe.size == Int64("second file".utf8.count))
        #expect(probe.readable)
        // ADR-035: a file is staged by path (Rust reads it at upload time), never read into memory.
        #expect(engine.mediaHostIO.entry(for: 9_010)?.url.path == second.path)
        #expect(engine.mediaHostIO.entry(for: 9_010)?.data.isEmpty == true)
        await engine.hostMediaReleaseOutgoingFile(opId: 9_010)
        #expect(engine.mediaHostIO.entry(for: 9_010) == nil)
    }

    /// ADR-035 review #12: a plain file picked with "Ảnh hoặc Video" is staged by path and its
    /// bytes are not read into memory; images still are.
    @Test func mediaModeStagesAPlainFileByPathWithoutReadingIt() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-staging-media-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("archive.zip")
        try Data(repeating: 0x5A, count: 4_096).write(to: file)

        let (engine, engineDir) = try isolatedEngine()
        defer { try? FileManager.default.removeItem(at: engineDir) }
        let probe = await engine.hostMediaReadOutgoingFile(opId: 9_020, path: file.path, name: "archive.zip", mode: "media")
        #expect(probe.mediaType == "file")
        #expect(probe.size == 4_096)
        #expect(probe.readable)
        #expect(engine.mediaHostIO.entry(for: 9_020)?.data.isEmpty == true)
        await engine.hostMediaReleaseOutgoingFile(opId: 9_020)
    }

    /// Live 01/12: a `.mov` over 1 GB dropped on a chat was read into memory before the core could
    /// refuse it. A photo or video is measured, not read; its bytes load when they are used.
    @Test func mediaModeMeasuresAPhotoOrVideoWithoutReadingIt() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-staging-video-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let clip = dir.appendingPathComponent("clip.mov")
        try Data(repeating: 0x2A, count: 4_096).write(to: clip)
        let photo = dir.appendingPathComponent("dot.png")
        try MediaRecorderTests.onePixelPNG.write(to: photo)

        let (engine, engineDir) = try isolatedEngine()
        defer { try? FileManager.default.removeItem(at: engineDir) }
        let clipProbe = await engine.hostMediaReadOutgoingFile(opId: 9_025, path: clip.path, name: "clip.mov", mode: "media")
        #expect(clipProbe.mediaType == "video")
        #expect(clipProbe.size == 4_096)
        #expect(clipProbe.exists && clipProbe.readable && !clipProbe.isDir)
        #expect(engine.mediaHostIO.entry(for: 9_025)?.data.isEmpty == true)

        let photoProbe = await engine.hostMediaReadOutgoingFile(opId: 9_026, path: photo.path, name: "dot.png", mode: "media")
        #expect(photoProbe.mediaType == "image")
        #expect(photoProbe.size == Int64(MediaRecorderTests.onePixelPNG.count))
        #expect(engine.mediaHostIO.entry(for: 9_026)?.data.isEmpty == true)
        // The bytes load when they are used.
        let dims = await engine.hostMediaImageDimensions(opId: 9_026, path: photo.path, name: "dot.png", size: photoProbe.size)
        #expect(dims.width == 1 && dims.height == 1)

        let missing = await engine.hostMediaReadOutgoingFile(
            opId: 9_027, path: dir.appendingPathComponent("gone.mp4").path, name: "gone.mp4", mode: "media"
        )
        #expect(!missing.exists && !missing.readable)
        for opId: UInt64 in [9_025, 9_026, 9_027] {
            await engine.hostMediaReleaseOutgoingFile(opId: opId)
        }
    }

    /// Live report 01/12 (a ~400 MB drop refused at "1 GB"): the host reports a 400 MB file's exact
    /// byte size in both read modes (sparse file, nothing is written to disk).
    @Test func fourHundredMegabyteFileReportsItsByteSize() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-staging-400-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let file = dir.appendingPathComponent("big.zip")
        FileManager.default.createFile(atPath: file.path, contents: nil)
        let handle = try FileHandle(forWritingTo: file)
        try handle.truncate(atOffset: 400 * 1_048_576)
        try handle.close()

        let (engine, engineDir) = try isolatedEngine()
        defer { try? FileManager.default.removeItem(at: engineDir) }
        let fileProbe = await engine.hostMediaReadOutgoingFile(opId: 9_030, path: file.path, name: "big.zip", mode: "file")
        #expect(fileProbe.size == 400 * 1_048_576)
        #expect(fileProbe.readable && fileProbe.exists && !fileProbe.isDir)
        let mediaProbe = await engine.hostMediaReadOutgoingFile(opId: 9_031, path: file.path, name: "big.zip", mode: "media")
        #expect(mediaProbe.size == 400 * 1_048_576)
        await engine.hostMediaReleaseOutgoingFile(opId: 9_030)
        await engine.hostMediaReleaseOutgoingFile(opId: 9_031)
    }

    /// Cold-start E2EE thread load with no store and no readable uid returns nil, so the core
    /// fails the send closed instead of treating the chat as plain (PR #49 review).
    @Test func persistedE2EEThreadsWithoutUidAreUnreadable() async throws {
        let (engine, dir) = try isolatedEngine()
        defer { try? FileManager.default.removeItem(at: dir) }
        #expect(await engine.hostMediaLoadPersistedE2eeThreads(myUid: "") == nil)
        #expect(await engine.hostMediaLoadPersistedE2eeThreads(myUid: "../3001008") == nil)
        // A known account without a history database has nothing persisted.
        #expect(await engine.hostMediaLoadPersistedE2eeThreads(myUid: "2001008") == [])
    }
}
