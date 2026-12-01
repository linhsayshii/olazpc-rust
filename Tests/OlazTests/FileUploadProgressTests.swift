import Foundation
import OlazCore
import Testing

@testable import Olaz

/// ADR-035 D4: the official file bubble progress text and the upload cancel path.
@MainActor @Suite struct FileUploadProgressTests {
    @Test func progressTextFollowsTheOfficialFormatter() {
        let mib: Int64 = 1_048_576
        #expect(ZaloEngine.uploadProgressText(sent: 0, total: 290 * mib) == "0.00 / 290 MB")
        #expect(ZaloEngine.uploadProgressText(sent: 12_939_428, total: 290 * mib) == "12.34 / 290 MB")
        #expect(ZaloEngine.uploadProgressText(sent: 290 * mib, total: 290 * mib) == "290.00 / 290 MB")
        #expect(ZaloEngine.uploadProgressText(sent: 500, total: 1000) == "500.00 / 1000 B")
        // A total of 289.531 MB is rounded up to 2 decimals.
        #expect(ZaloEngine.uploadProgressText(sent: 0, total: 303_594_291) == "0.00 / 289.54 MB")
        #expect(ZaloEngine.uploadProgressText(sent: 0, total: 1_073_741_824) == "0.00 / 1024 MB")
        #expect(ZaloEngine.uploadProgressText(sent: 0, total: 1_610_612_736) == "0.00 / 1.5 GB")
    }

    @Test func cancelReachesTheRegisteredUploadOnly() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-upload-cancel-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        let cancel = MediaCancel()
        engine.mediaHostIO.registerUploadCancel(cancel, clientId: "5001")
        #expect(engine.mediaHostIO.cancelUpload(clientId: "5002") == false)
        #expect(engine.mediaHostIO.cancelUpload(clientId: "5001"))
        engine.mediaHostIO.unregisterUploadCancel(clientId: "5001")
        #expect(engine.mediaHostIO.cancelUpload(clientId: "5001") == false)
    }

    /// Review #10 / #14: the reporter publishes the raw fraction (bytes are computed from it) and
    /// the X disappears once every chunk is acknowledged.
    @Test func reporterPublishesTheRawFractionAndEndsTheCancelWindow() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-upload-reporter-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        engine.cancellableUploads.insert("5001")
        let reporter = UploadProgressReporter(engine: engine, clientId: "5001")
        reporter.onProgress(fraction: 0.4237)
        for _ in 0..<50 where engine.fileUploadProgress["5001"] == nil {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(engine.fileUploadProgress["5001"] == 0.4237)
        #expect(engine.cancellableUploads.contains("5001"))
        reporter.onProgress(fraction: 1)
        for _ in 0..<50 where engine.cancellableUploads.contains("5001") {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(!engine.cancellableUploads.contains("5001"))
    }
}
