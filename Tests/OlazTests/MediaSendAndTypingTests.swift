import AppKit
import AVFoundation
import CoreVideo
import CryptoKit
import Foundation
import OlazCore
import os
import SwiftUI
import Testing
import UniformTypeIdentifiers
@testable import Olaz

private func makeTinyVideoClip(
    at url: URL,
    fileType: AVFileType,
    width: Int = 160,
    height: Int = 90,
    frameCount: Int = 6,
    fps: Int32 = 12
) async -> Bool {
    try? FileManager.default.removeItem(at: url)
    guard let writer = try? AVAssetWriter(outputURL: url, fileType: fileType) else {
        return false
    }
    let settings: [String: Any] = [
        AVVideoCodecKey: AVVideoCodecType.h264,
        AVVideoWidthKey: width,
        AVVideoHeightKey: height,
    ]
    guard writer.canApply(outputSettings: settings, forMediaType: .video) else {
        return false
    }
    let input = AVAssetWriterInput(mediaType: .video, outputSettings: settings)
    input.expectsMediaDataInRealTime = false
    let attrs: [String: Any] = [
        kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
        kCVPixelBufferWidthKey as String: width,
        kCVPixelBufferHeightKey as String: height,
    ]
    let adaptor = AVAssetWriterInputPixelBufferAdaptor(
        assetWriterInput: input,
        sourcePixelBufferAttributes: attrs
    )
    guard writer.canAdd(input) else { return false }
    writer.add(input)
    guard writer.startWriting() else { return false }
    writer.startSession(atSourceTime: .zero)

    for frameIdx in 0..<frameCount {
        var waits = 0
        while !input.isReadyForMoreMediaData && waits < 200 {
            try? await Task.sleep(for: .milliseconds(5))
            waits += 1
        }
        guard input.isReadyForMoreMediaData else {
            writer.cancelWriting()
            return false
        }
        var pixelBuffer: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_32BGRA,
            attrs as CFDictionary,
            &pixelBuffer
        )
        guard status == kCVReturnSuccess, let buffer = pixelBuffer else {
            writer.cancelWriting()
            return false
        }
        CVPixelBufferLockBaseAddress(buffer, [])
        if let base = CVPixelBufferGetBaseAddress(buffer) {
            let bytesPerRow = CVPixelBufferGetBytesPerRow(buffer)
            memset(base, Int32(40 + frameIdx * 20), bytesPerRow * height)
        }
        CVPixelBufferUnlockBaseAddress(buffer, [])
        let pts = CMTime(value: CMTimeValue(frameIdx), timescale: fps)
        if !adaptor.append(buffer, withPresentationTime: pts) {
            writer.cancelWriting()
            return false
        }
    }

    input.markAsFinished()
    await writer.finishWriting()
    return writer.status == .completed && FileManager.default.fileExists(atPath: url.path)
}

@Suite struct MediaSendAndTypingTests {
    @Test func videoPayloadAndEndpointBuildersForOneOneAndGroup() throws {
        // 1-1 chunk upload spec
        let dmChunk = ZaloSessionClient.buildVideoChunkUploadSpec(
            convId: "123456789",
            fileName: "clip.mp4",
            totalChunk: 3,
            chunkId: 2,
            totalSize: 2_500_000,
            clientId: 777_001,
            imei: "IMEI-1"
        )
        #expect(dmChunk.service == "file")
        #expect(dmChunk.path == "/api/message/video/file/upload")
        #expect(dmChunk.queryParams == ["type": "2"])
        #expect(dmChunk.fieldName == "chunkContent")
        #expect(dmChunk.fileName == "clip.mp4")
        #expect(dmChunk.mimeType == "video/mp4")
        #expect(dmChunk.encryptedPayload["toid"] as? String == "123456789")
        #expect(dmChunk.encryptedPayload["grid"] == nil)
        #expect(dmChunk.encryptedPayload["totalChunk"] as? Int == 3)
        #expect(dmChunk.encryptedPayload["chunkId"] as? Int == 2)
        #expect(dmChunk.encryptedPayload["totalSize"] as? Int == 2_500_000)
        #expect(dmChunk.encryptedPayload["clientId"] as? Int64 == 777_001)
        #expect(dmChunk.encryptedPayload["imei"] as? String == "IMEI-1")
        #expect(dmChunk.encryptedPayload["isE2EE"] as? Int == 0)

        // Group chunk upload spec (`g...` and `group_...`)
        let grpChunk = ZaloSessionClient.buildVideoChunkUploadSpec(
            convId: "g998877",
            fileName: "demo.MOV",
            totalChunk: 1,
            chunkId: 1,
            totalSize: 512_000,
            clientId: 777_002,
            imei: "IMEI-1"
        )
        #expect(grpChunk.service == "file")
        #expect(grpChunk.path == "/api/group/video/file/upload")
        #expect(grpChunk.queryParams == ["type": "11"])
        #expect(grpChunk.fieldName == "chunkContent")
        #expect(grpChunk.mimeType == "video/quicktime")
        #expect(grpChunk.encryptedPayload["grid"] as? String == "998877")
        #expect(grpChunk.encryptedPayload["toid"] == nil)

        // Thumb upload specs (1-1 & group)
        let dmThumb = ZaloSessionClient.buildVideoThumbUploadSpec(
            convId: "123456789",
            totalSize: 12_345,
            clientId: 777_003,
            imei: "IMEI-1"
        )
        #expect(dmThumb.service == "file")
        #expect(dmThumb.path == "/api/message/video/thumb/upload")
        #expect(dmThumb.queryParams == ["type": "2"])
        #expect(dmThumb.fieldName == "chunkContent")
        #expect(dmThumb.fileName == "thumb.jpg")
        #expect(dmThumb.mimeType == "image/jpeg")
        #expect(dmThumb.encryptedPayload["toid"] as? String == "123456789")

        let grpThumb = ZaloSessionClient.buildVideoThumbUploadSpec(
            convId: "group_554433",
            totalSize: 12_345,
            clientId: 777_004,
            imei: "IMEI-1"
        )
        #expect(grpThumb.path == "/api/group/video/thumb/upload")
        #expect(grpThumb.queryParams == ["type": "11"])
        #expect(grpThumb.encryptedPayload["grid"] as? String == "554433")

        // Forward specs (1-1 & group)
        let dmForward = ZaloSessionClient.buildVideoForwardSpec(
            convId: "123456789",
            videoUrl: "https://cdn.example/v.mp4",
            thumbUrl: "https://cdn.example/t.jpg",
            durationMs: 4200,
            width: 1280,
            height: 720,
            fileSize: 987_654,
            clientId: 777_005,
            imei: "IMEI-1",
            ttl: 3_600_000
        )
        #expect(dmForward.service == "file")
        #expect(dmForward.path == "/api/message/forward")
        #expect(dmForward.encryptedPayload["msgType"] as? Int == 5)
        #expect(dmForward.encryptedPayload["ttl"] as? Int64 == 3_600_000)
        #expect(dmForward.encryptedPayload["clientId"] as? Int64 == 777_005)
        #expect(dmForward.encryptedPayload["toId"] as? String == "123456789")
        #expect(dmForward.encryptedPayload["grid"] == nil)
        #expect(dmForward.encryptedPayload["visibility"] == nil)
        let dmMsgInfoStr = try #require(dmForward.encryptedPayload["msgInfo"] as? String)
        let dmMsgInfo = try #require(JSONLossless.parseObject(Data(dmMsgInfoStr.utf8)))
        #expect(dmMsgInfo["videoUrl"] as? String == "https://cdn.example/v.mp4")
        #expect(dmMsgInfo["thumbUrl"] as? String == "https://cdn.example/t.jpg")
        #expect(JSONLossless.int64(dmMsgInfo["duration"]) == 4200)
        #expect(JSONLossless.int64(dmMsgInfo["width"]) == 1280)
        #expect(JSONLossless.int64(dmMsgInfo["height"]) == 720)
        #expect(JSONLossless.int64(dmMsgInfo["fileSize"]) == 987_654)
        #expect(dmMsgInfo["title"] as? String == "")

        let grpForward = ZaloSessionClient.buildVideoForwardSpec(
            convId: "g998877",
            videoUrl: "https://cdn.example/gv.mp4",
            thumbUrl: "https://cdn.example/gt.jpg",
            durationMs: 1500,
            width: 640,
            height: 480,
            fileSize: 100_000,
            clientId: 777_006,
            imei: "IMEI-1"
        )
        #expect(grpForward.service == "file")
        #expect(grpForward.path == "/api/group/forward")
        #expect(grpForward.encryptedPayload["grid"] as? String == "998877")
        #expect(grpForward.encryptedPayload["visibility"] as? Int == 0)
        #expect(grpForward.encryptedPayload["toId"] == nil)

        // asyncfile/msg fallback spec
        let asyncSpec = ZaloSessionClient.buildVideoAsyncFileMsgSpec(
            convId: "g998877",
            fileId: "445566",
            fileUrl: "https://cdn.example/gv.mp4",
            fileName: "clip.mp4",
            checksum: "deadbeef",
            totalSize: 100_000,
            clientId: 777_006,
            imei: "IMEI-1"
        )
        #expect(asyncSpec.service == "file")
        #expect(asyncSpec.path == "/api/group/asyncfile/msg")
        #expect(asyncSpec.encryptedPayload["fType"] as? Int == 1)
        #expect(asyncSpec.encryptedPayload["fileId"] as? Int64 == 445_566)
        #expect(asyncSpec.encryptedPayload["fileUrl"] as? String == "https://cdn.example/gv.mp4")
        #expect(asyncSpec.encryptedPayload["grid"] as? String == "998877")
    }

    @Test func uploadAndSendVideoMultiChunkHappyPathAndForwardFallback() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-video-http-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let key = Data("0123456789abcdef".utf8)
        let shouldFailForward = OSAllocatedUnfairLock<Bool>(initialState: false)
        let captured = OSAllocatedUnfairLock<[(path: String, query: String, payload: ZaloJSONBox)]>(initialState: [])

        let server = try FakeZaloServer { req in
            let box = ZaloJSONBox(req.decodeEncryptedParams(key: key) ?? [:])
            captured.withLock { $0.append((path: req.path, query: req.query, payload: box)) }

            if req.path == "/api/message/video/file/upload" || req.path == "/api/group/video/file/upload" {
                let chunkId = JSONLossless.int64(box.dict["chunkId"]) ?? 1
                let totalChunk = JSONLossless.int64(box.dict["totalChunk"]) ?? 1
                if chunkId == totalChunk {
                    return .json(200, ["error_code": 0, "data": ["fileId": "901234", "fileUrl": "https://cdn.example/video_901234.mp4"]])
                }
                return .json(200, ["error_code": 0, "data": [:]])
            }
            if req.path == "/api/message/video/thumb/upload" || req.path == "/api/group/video/thumb/upload" {
                return .json(200, ["error_code": 0, "data": ["url": "https://cdn.example/thumb_901234.jpg"]])
            }
            if req.path == "/api/message/forward" || req.path == "/api/group/forward" {
                if shouldFailForward.withLock({ $0 }) {
                    return .json(200, ["error_code": 114, "error_message": "Forward unavailable"])
                }
                return .json(200, ["error_code": 0, "data": ["msgId": "55001122"]])
            }
            if req.path == "/api/message/asyncfile/msg" || req.path == "/api/group/asyncfile/msg" {
                return .json(200, ["error_code": 0, "data": ["msgId": "55009999"]])
            }
            return .json(404, ["error_code": -1])
        }
        try await server.start()
        defer { server.stop() }

        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        let domains = server.domains(for: ["file"])
        var account = ZaloLoginAccount()
        account.userId = "100"
        await client.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: domains)

        // 1) 1-1 multi-chunk (>1MB) happy path
        let videoBytes = Data(repeating: 0x2A, count: (1024 * 1024) + 256)
        let thumbBytes = Data([0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10])
        let dmRes = try await client.uploadAndSendVideo(
            convId: "222333",
            fileName: "sample.mp4",
            sourceURL: root.appendingPathComponent("unused.mp4"),
            data: videoBytes,
            thumbnailData: thumbBytes,
            durationMs: 3250,
            width: 1920,
            height: 1080
        )
        #expect(dmRes.url == "https://cdn.example/video_901234.mp4")
        #expect(dmRes.thumbUrl == "https://cdn.example/thumb_901234.jpg")
        #expect(dmRes.msgId == "55001122")
        #expect(dmRes.width == 1920)
        #expect(dmRes.height == 1080)
        #expect(dmRes.durationMs == 3250)

        let dmCalls = captured.withLock { $0 }
        let videoChunks = dmCalls.filter { $0.path == "/api/message/video/file/upload" }
        #expect(videoChunks.count == 2)
        #expect(videoChunks[0].query.contains("type=2"))
        #expect(JSONLossless.int64(videoChunks[0].payload.dict["chunkId"]) == 1)
        #expect(JSONLossless.int64(videoChunks[1].payload.dict["chunkId"]) == 2)
        #expect(dmCalls.contains(where: { $0.path == "/api/message/video/thumb/upload" && $0.query.contains("type=2") }))
        let fwdCall = try #require(dmCalls.first(where: { $0.path == "/api/message/forward" }))
        #expect(JSONLossless.int64(fwdCall.payload.dict["msgType"]) == 5)
        #expect(JSONLossless.string(fwdCall.payload.dict["toId"]) == "222333")

        // 2) Group happy path (`type=11`, `grid`, `visibility=0`)
        captured.withLock { $0.removeAll() }
        let grpRes = try await client.uploadAndSendVideo(
            convId: "g888999",
            fileName: "group.mov",
            sourceURL: root.appendingPathComponent("unused.mp4"),
            data: Data(repeating: 0x3B, count: 4096),
            thumbnailData: thumbBytes,
            durationMs: 1200,
            width: 720,
            height: 1280
        )
        #expect(grpRes.msgId == "55001122")
        let grpCalls = captured.withLock { $0 }
        #expect(grpCalls.contains(where: { $0.path == "/api/group/video/file/upload" && $0.query.contains("type=11") }))
        #expect(grpCalls.contains(where: { $0.path == "/api/group/video/thumb/upload" && $0.query.contains("type=11") }))
        let grpFwd = try #require(grpCalls.first(where: { $0.path == "/api/group/forward" }))
        #expect(JSONLossless.string(grpFwd.payload.dict["grid"]) == "888999")
        #expect(JSONLossless.int64(grpFwd.payload.dict["visibility"]) == 0)

        // 3) `/forward` failure falls back gracefully to `/asyncfile/msg`
        captured.withLock { $0.removeAll() }
        shouldFailForward.withLock { $0 = true }
        let smallVideo = Data(repeating: 0x4C, count: 2048)
        let expectedMD5 = Insecure.MD5.hash(data: smallVideo).map { String(format: "%02x", $0) }.joined()
        let fallbackRes = try await client.uploadAndSendVideo(
            convId: "222333",
            fileName: "fallback.mp4",
            sourceURL: root.appendingPathComponent("unused.mp4"),
            data: smallVideo,
            thumbnailData: thumbBytes,
            durationMs: 2000,
            width: 640,
            height: 360
        )
        #expect(fallbackRes.msgId == "55009999")
        #expect(fallbackRes.url == "https://cdn.example/video_901234.mp4")
        let fbCalls = captured.withLock { $0 }
        #expect(fbCalls.contains(where: { $0.path == "/api/message/forward" }))
        let asyncCall = try #require(fbCalls.first(where: { $0.path == "/api/message/asyncfile/msg" }))
        #expect(JSONLossless.int64(asyncCall.payload.dict["fType"]) == 1)
        #expect(JSONLossless.string(asyncCall.payload.dict["checksum"]) == expectedMD5)
        #expect(JSONLossless.string(asyncCall.payload.dict["fileUrl"]) == "https://cdn.example/video_901234.mp4")
    }

    /// Live 01/12 (7d9483c): every `video/file/upload` chunk answered `error_code` 200 / 114 and the
    /// video loop kept POSTing the next chunk (~590 requests in 3 min). A non-retryable chunk error
    /// now ends the video upload at once (official `ie40`: only `in2_112` is retried, once), and the
    /// send goes on to its existing file fallback.
    @Test func videoChunkErrorsStopTheVideoUploadAtOnce() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-video-abort-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let key = Data("0123456789abcdef".utf8)
        let videoCode = OSAllocatedUnfairLock<Int>(initialState: 200)
        let paths = OSAllocatedUnfairLock<[String]>(initialState: [])
        let server = try FakeZaloServer { req in
            paths.withLock { $0.append(req.path) }
            if req.path == "/api/message/video/file/upload" {
                return .json(200, ["error_code": videoCode.withLock { $0 }, "error_message": "rejected"])
            }
            if req.path == "/api/message/asyncfile/upload" {
                return .json(200, ["error_code": 0, "data": ["fileId": "80001", "finished": 1, "url": "https://cdn.example/v_as_file.mp4"]])
            }
            if req.path == "/api/message/asyncfile/msg" {
                return .json(200, ["error_code": 0, "data": ["msgId": "55008888"]])
            }
            return .json(404, ["error_code": -1])
        }
        try await server.start()
        defer { server.stop() }
        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        var account = ZaloLoginAccount()
        account.userId = "100"
        await client.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: server.domains(for: ["file"]))

        let video = Data(repeating: 0x2A, count: 3 * 1024 * 1024)
        let source = root.appendingPathComponent("clip.mp4")
        try video.write(to: source)
        for (code, expectedPosts) in [(200, 1), (114, 1), (112, 2)] {
            videoCode.withLock { $0 = code }
            paths.withLock { $0.removeAll() }
            let res = try await ZaloSessionClient.$uploadRetryDelays.withValue((server: .zero, network: .zero)) {
                try await client.uploadAndSendVideo(
                    convId: "222333",
                    fileName: "clip.mp4",
                    sourceURL: source,
                    data: video,
                    thumbnailData: Data(),
                    durationMs: 1000,
                    width: 640,
                    height: 360
                )
            }
            let seen = paths.withLock { $0 }
            #expect(seen.filter { $0 == "/api/message/video/file/upload" }.count == expectedPosts, "code \(code)")
            // The existing fallback still sends it, as a file.
            #expect(res.msgId == "55008888", "code \(code)")
        }
    }

    /// Same bug as the video loop: the plain photo loop (`try?` per chunk) POSTed every chunk after
    /// a refusal. A non-retryable chunk error now ends the chunk upload at once (only `in2_112` is
    /// retried, once), and the existing single-shot `/api/message/photo` fallback sends it.
    @Test func photoChunkErrorsStopThePhotoUploadAtOnce() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-photo-abort-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let key = Data("0123456789abcdef".utf8)
        let photoCode = OSAllocatedUnfairLock<Int>(initialState: 200)
        let paths = OSAllocatedUnfairLock<[String]>(initialState: [])
        let server = try FakeZaloServer { req in
            paths.withLock { $0.append(req.path) }
            if req.path == "/api/message/photo_original/upload" {
                return .json(200, ["error_code": photoCode.withLock { $0 }, "error_message": "rejected"])
            }
            if req.path == "/api/message/photo" {
                return .json(200, ["error_code": 0, "data": ["msgId": "55009999"]])
            }
            return .json(404, ["error_code": -1])
        }
        try await server.start()
        defer { server.stop() }
        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        var account = ZaloLoginAccount()
        account.userId = "100"
        await client.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: server.domains(for: ["file"]))

        let photo = Data(repeating: 0x2A, count: 3 * 1024 * 1024)
        for (code, expectedPosts) in [(200, 1), (114, 1), (112, 2)] {
            photoCode.withLock { $0 = code }
            paths.withLock { $0.removeAll() }
            let res = try await ZaloSessionClient.$uploadRetryDelays.withValue((server: .zero, network: .zero)) {
                try await client.uploadAndSendPhoto(convId: "222333", fileName: "scan.png", data: photo, width: 10, height: 10)
            }
            let seen = paths.withLock { $0 }
            #expect(seen.filter { $0 == "/api/message/photo_original/upload" }.count == expectedPosts, "code \(code)")
            #expect(seen.filter { $0 == "/api/message/photo" }.count == 1, "code \(code)")
            #expect(res.msgId == "55009999", "code \(code)")
        }
    }

    /// A send answered with an HTTP 5xx may have been posted, so no second send follows it.
    @Test func lostMediaSendIsNotSentAgainAnotherWay() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-media-lost-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let sends = OSAllocatedUnfairLock<[String]>(initialState: [])
        let server = try FakeZaloServer { req in
            switch req.path {
            case "/api/message/photo_original/upload":
                return .json(200, ["error_code": 0, "data": [
                    "photoId": "701", "normalUrl": "https://cdn.example/n.jpg", "hdUrl": "https://cdn.example/h.jpg",
                ]])
            case "/api/message/video/file/upload":
                return .json(200, ["error_code": 0, "data": ["fileId": "702", "fileUrl": "https://cdn.example/v.mp4"]])
            default:
                sends.withLock { $0.append(req.path) }
                return .json(500, [:])
            }
        }
        try await server.start()
        defer { server.stop() }
        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        var account = ZaloLoginAccount()
        account.userId = "100"
        await client.updateCredentials(
            account: account, secretKey: Data("0123456789abcdef".utf8), zpwSek: "sek.1.2", domains: server.domains(for: ["file"]))

        let bytes = Data(repeating: 0x2A, count: 64)
        await #expect(throws: (any Error).self) {
            _ = try await client.uploadAndSendPhoto(convId: "222333", fileName: "scan.png", data: bytes, width: 10, height: 10)
        }
        #expect(sends.withLock { $0 } == ["/api/message/photo_original/send"])

        sends.withLock { $0.removeAll() }
        await #expect(throws: (any Error).self) {
            _ = try await client.uploadAndSendVideo(
                convId: "222333", fileName: "clip.mp4", sourceURL: root.appendingPathComponent("unused.mp4"), data: bytes,
                thumbnailData: Data(), durationMs: 1000, width: 640, height: 360)
        }
        #expect(sends.withLock { $0 } == ["/api/message/forward"])
    }

    /// ADR-035: a file send runs the official `asyncfile` chunk loop in Rust (read from disk, parts,
    /// `finished`), then `asyncfile/msg` with the MD5 of the plaintext.
    @Test func fileSendUploadsChunksFromDiskThroughRustThenAsyncFileMsg() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-file-http-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let key = Data("0123456789abcdef".utf8)
        struct Seen: @unchecked Sendable { let path: String; let query: String; let payload: ZaloJSONBox; let body: Data }
        let captured = OSAllocatedUnfairLock<[Seen]>(initialState: [])
        let server = try FakeZaloServer { req in
            let box = ZaloJSONBox(req.decodeEncryptedParams(key: key) ?? [:])
            captured.withLock { $0.append(Seen(path: req.path, query: req.query, payload: box, body: req.body)) }
            if req.path == "/api/message/asyncfile/upload" {
                let chunkId = JSONLossless.int64(box.dict["chunkId"]) ?? 0
                let total = JSONLossless.int64(box.dict["totalChunk"]) ?? 0
                if chunkId == total {
                    return .json(200, ["error_code": 0, "data": [
                        "fileId": "70001", "finished": 1, "url": "https://cdn.example/f_70001.bin",
                    ]])
                }
                return .json(200, ["error_code": 0, "data": ["fileId": "70001"]])
            }
            if req.path == "/api/message/asyncfile/msg" {
                return .json(200, ["error_code": 0, "data": ["msgId": "55007777"]])
            }
            return .json(404, ["error_code": -1])
        }
        try await server.start()
        defer { server.stop() }

        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        var account = ZaloLoginAccount()
        account.userId = "100"
        await client.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: server.domains(for: ["file"]))

        let bytes = Data((0..<2_500).map { UInt8(($0 * 7) & 0xFF) })
        let fileURL = root.appendingPathComponent("report.pdf")
        try bytes.write(to: fileURL)
        let res = try await client.uploadAndSendFile(
            convId: "222333",
            fileURL: fileURL,
            fileName: "report.pdf",
            size: Int64(bytes.count),
            clientId: 5_000_000_000_123,
            chunkSize: 1_000
        )
        #expect(res.msgId == "55007777")
        #expect(res.url == "https://cdn.example/f_70001.bin")

        let calls = captured.withLock { $0 }
        let chunks = calls.filter { $0.path == "/api/message/asyncfile/upload" }
        #expect(chunks.count == 3)
        #expect(chunks.allSatisfy { $0.query.contains("type=2") })
        #expect(Set(chunks.compactMap { JSONLossless.int64($0.payload.dict["chunkId"]) }) == [1, 2, 3])
        #expect(chunks.allSatisfy { JSONLossless.int64($0.payload.dict["totalChunk"]) == 3 })
        #expect(chunks.allSatisfy { JSONLossless.int64($0.payload.dict["totalSize"]) == 2_500 })
        #expect(chunks.allSatisfy { $0.payload.dict["isE2EE"] == nil })
        #expect(chunks.allSatisfy { JSONLossless.string($0.payload.dict["toid"]) == "222333" })
        let msg = try #require(calls.first(where: { $0.path == "/api/message/asyncfile/msg" }))
        let expectedMD5 = Insecure.MD5.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        #expect(JSONLossless.string(msg.payload.dict["checksum"]) == expectedMD5)
        #expect(JSONLossless.int64(msg.payload.dict["fileId"]) == 70001)
        #expect(JSONLossless.string(msg.payload.dict["fileUrl"]) == "https://cdn.example/f_70001.bin")
        #expect(JSONLossless.int64(msg.payload.dict["totalSize"]) == 2_500)
    }

    /// A folder is measured, zipped without compression, uploaded as "<name>.zip" and sent with the
    /// official folder fields; the zip on disk is removed afterwards.
    @MainActor @Test func folderSendZipsUploadsAndRemovesTheZip() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-folder-\(UUID().uuidString)", isDirectory: true)
        let folder = root.appendingPathComponent("Báo cáo", isDirectory: true)
        try FileManager.default.createDirectory(at: folder.appendingPathComponent("Đơn hàng"), withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        try Data("ảnh giả".utf8).write(to: folder.appendingPathComponent("a.png"))
        try Data("ghi chú".utf8).write(to: folder.appendingPathComponent("Đơn hàng/b.txt"))

        let key = Data("0123456789abcdef".utf8)
        struct Seen: @unchecked Sendable { let path: String; let payload: ZaloJSONBox; let body: Data }
        let captured = OSAllocatedUnfairLock<[Seen]>(initialState: [])
        let server = try FakeZaloServer { req in
            captured.withLock { $0.append(Seen(path: req.path, payload: ZaloJSONBox(req.decodeEncryptedParams(key: key) ?? [:]), body: req.body)) }
            if req.path == "/api/message/asyncfile/upload" {
                return .json(200, ["error_code": 0, "data": ["fileId": "70002", "finished": 1, "url": "https://cdn.example/f_70002.bin"]])
            }
            return .json(200, ["error_code": 0, "data": ["msgId": "55008888"]])
        }
        try await server.start()
        defer { server.stop() }

        let engine = ZaloEngine(dataDirectory: root.appendingPathComponent("data"), useKeychain: false)
        var account = ZaloLoginAccount()
        account.userId = "100"
        await engine.sessionClient.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: server.domains(for: ["file"]))
        func staged() -> Set<String> {
            Set((try? FileManager.default.contentsOfDirectory(atPath: ChatDropLoader.defaultStagingRoot.path)) ?? [])
        }
        let before = staged()

        let probe = await engine.hostMediaReadOutgoingFile(opId: 9_100, path: folder.path, name: "Báo cáo", mode: "file")
        #expect(probe.isDir && probe.readable)
        #expect(probe.size == Int64("ảnh giả".utf8.count + "ghi chú".utf8.count))
        let outcome = await engine.hostMediaUploadFile(
            opId: 9_100, convId: "222333", fileName: "Báo cáo.zip", size: probe.size, clientId: "5000000000124", isE2ee: false
        )
        guard case .ok(_, let msgId, _) = outcome else {
            Issue.record("folder send: \(outcome)")
            return
        }
        #expect(msgId == "55008888")
        #expect(staged() == before)

        let calls = captured.withLock { $0 }
        let chunk = try #require(calls.first { $0.path == "/api/message/asyncfile/upload" })
        #expect(chunk.body.range(of: Data("Báo cáo/Đơn hàng/b.txt".precomposedStringWithCanonicalMapping.utf8)) != nil)
        #expect(chunk.body.range(of: Data("ghi chú".utf8)) != nil)
        let msg = try #require(calls.first { $0.path == "/api/message/asyncfile/msg" }).payload.dict
        #expect(JSONLossless.string(msg["fileName"]) == "Báo cáo.zip")
        #expect(JSONLossless.string(msg["extension"]) == "zip")
        #expect(JSONLossless.int64(msg["fType"]) == 2)
        #expect(JSONLossless.int64(msg["fileCount"]) == 2)
        #expect(JSONLossless.string(msg["fdata"]) == #"{"type":1,"cntImg":1,"total":2,"ver":2,"suffix":"[ZaloPC_Folder]"}"#)
        #expect((JSONLossless.int64(msg["totalSize"]) ?? 0) > probe.size)
        await engine.hostMediaReleaseOutgoingFile(opId: 9_100)
    }

    @Test func aFolderMessageIsToldFromAZipFileByItsText() {
        func name(_ file: String, text: String) -> String? {
            ChatMessage(id: "1", conversationId: "2", senderId: "3", senderName: "", senderAvatar: nil, isMine: false,
                        kind: .file(name: file, size: 9, url: nil), text: text, date: Date(), status: .sent,
                        quote: nil, reactions: [], isE2EE: false).folderName
        }
        #expect(name("Báo cáo.zip", text: "[Thư mục] Báo cáo") == "Báo cáo")
        #expect(name("Báo cáo.zip", text: "Báo cáo.zip") == nil)
        #expect(name("[Thư mục] a.zip", text: "[Thư mục] a.zip") == nil)
    }

    @Test func videoUTTypeDetectionMetadataExtractionAndOptimisticMessage() async throws {
        // UTType detection
        #expect(ZaloEngine.isVideoURL(URL(fileURLWithPath: "/tmp/clip.mp4")))
        #expect(ZaloEngine.isVideoURL(URL(fileURLWithPath: "/tmp/clip.MOV")))
        #expect(ZaloEngine.isVideoURL(URL(fileURLWithPath: "/tmp/clip.m4v")))
        #expect(ZaloEngine.isVideoUTType(.movie))
        #expect(ZaloEngine.isVideoUTType(.video))
        #expect(ZaloEngine.isVideoUTType(.mpeg4Movie))
        #expect(ZaloEngine.isVideoUTType(.quickTimeMovie))
        #expect(!ZaloEngine.isVideoURL(URL(fileURLWithPath: "/tmp/photo.png")))
        #expect(!ZaloEngine.isVideoURL(URL(fileURLWithPath: "/tmp/photo.jpg")))
        #expect(!ZaloEngine.isVideoURL(URL(fileURLWithPath: "/tmp/doc.pdf")))

        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-av-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        // Generate tiny real .mp4 and .mov clips via AVAssetWriter and verify duration, dimensions, and JPEG thumbnail
        let clipURL = dir.appendingPathComponent("tiny.mp4")
        let wroteClip = await makeTinyVideoClip(at: clipURL, fileType: .mp4, width: 160, height: 90, frameCount: 6, fps: 12)
        if wroteClip {
            let meta = await ZaloEngine.extractVideoMetadata(from: clipURL)
            #expect(meta.width == 160)
            #expect(meta.height == 90)
            #expect(meta.durationMs >= 300)
            #expect(meta.thumbnailData.starts(with: [0xFF, 0xD8, 0xFF]))
            #expect(NSImage(data: meta.thumbnailData) != nil)
        } else {
            // Fallback verification when headless encoder is unavailable
            let missingMeta = await ZaloEngine.extractVideoMetadata(from: dir.appendingPathComponent("missing.mp4"))
            #expect(missingMeta == VideoMetadata(durationMs: 0, width: 0, height: 0, thumbnailData: Data()))
        }

        let movURL = dir.appendingPathComponent("tiny.mov")
        let wroteMOV = await makeTinyVideoClip(at: movURL, fileType: .mov, width: 120, height: 120, frameCount: 6, fps: 12)
        if wroteMOV {
            let movMeta = await ZaloEngine.extractVideoMetadata(from: movURL)
            #expect(movMeta.width == 120)
            #expect(movMeta.height == 120)
            #expect(movMeta.durationMs >= 300)
            #expect(movMeta.thumbnailData.starts(with: [0xFF, 0xD8, 0xFF]))
        }

        // Non-video / corrupt file fails gracefully without crashing
        let corruptURL = dir.appendingPathComponent("broken.mp4")
        try Data("not a video".utf8).write(to: corruptURL)
        let corruptMeta = await ZaloEngine.extractVideoMetadata(from: corruptURL)
        #expect(corruptMeta.durationMs == 0)
        #expect(corruptMeta.thumbnailData.isEmpty)

        // Verify optimistic `.video(...)` recording + SQLite persistence on MainActor
        let engine = await MainActor.run { ZaloEngine(dataDirectory: dir, useKeychain: false) }
        let store = try ZaloSQLiteStore(path: dir.appendingPathComponent("history.sqlite3").path)
        await MainActor.run {
            engine.sqliteStore = store
        }
        await engine.recordUploadedMessage(
            convId: "333444",
            msgId: "srv_vid_1",
            cliId: "cli_vid_1",
            kind: .video(
                thumbnail: URL(string: "https://cdn.example/thumb.jpg"),
                duration: 4,
                url: URL(string: "https://cdn.example/vid.mp4")
            ),
            text: ""
        )
        let recorded = await MainActor.run { engine.messages["333444"]?.first }
        #expect(recorded?.id == "srv_vid_1")
        #expect(recorded?.kind == .video(
            thumbnail: URL(string: "https://cdn.example/thumb.jpg"),
            duration: 4,
            url: URL(string: "https://cdn.example/vid.mp4")
        ))
        let preview = await MainActor.run { engine.conversations.first(where: { $0.id == "333444" })?.preview?.text }
        #expect(preview == "[Video]")
        let persisted = try await store.message(convId: "333444", idOrClientId: "srv_vid_1")
        #expect(persisted?.kindTag == "video")
    }

    @MainActor
    @Test func typingGatingAndEditGuards() {
        // Engine gating: unauthenticated / non-ready or empty convId skips cleanly
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-typing-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        #expect(engine.phase == .starting)
        engine.notifyTyping(in: "")
        engine.notifyTyping(in: "123456")
        engine.resetOutgoingTyping(in: "")
        engine.resetOutgoingTyping(in: "123456")

        // ComposerTextView edit callback fires ONLY on real user edits (`textDidChange`), NOT on `setContent` or deferred `pending` replay
        var textStorage = "initial"
        var mentionsStorage: [Mention] = []
        var heightStorage: CGFloat = 20
        var recordedEdits: [String] = []

        let view = ComposerTextView(
            text: Binding(get: { textStorage }, set: { textStorage = $0 }),
            mentions: Binding(get: { mentionsStorage }, set: { mentionsStorage = $0 }),
            height: Binding(get: { heightStorage }, set: { heightStorage = $0 }),
            focusTick: 0,
            onUserTextEdit: { recordedEdits.append($0) },
            onSend: {}
        )
        let coordinator = view.makeCoordinator()
        let tv = NSTextView()

        // 1) Programmatic draft restore / conversation switch / clear via `setContent` must NOT fire `onUserTextEdit`
        ComposerTextView.setContent(tv, text: "restored draft", mentions: [])
        #expect(recordedEdits.isEmpty)
        ComposerTextView.setContent(tv, text: "", mentions: [])
        #expect(recordedEdits.isEmpty)

        // 2) Deferred external draft (`pending != nil`) in `textDidChange` must NOT fire `onUserTextEdit`
        coordinator.deferExternal(base: "a", text: "a restored", mentions: [])
        tv.string = "a"
        coordinator.textDidChange(Notification(name: NSText.didChangeNotification, object: tv))
        #expect(recordedEdits.isEmpty)

        // 3) Real user edit in `textDidChange` fires `onUserTextEdit`
        tv.string = "xin chao"
        coordinator.textDidChange(Notification(name: NSText.didChangeNotification, object: tv))
        #expect(recordedEdits == ["xin chao"])

        // 4) Deleting to empty fires `onUserTextEdit` with `""` (which ChatComposer turns into `resetOutgoingTyping`, not `notifyTyping`)
        tv.string = ""
        coordinator.textDidChange(Notification(name: NSText.didChangeNotification, object: tv))
        #expect(recordedEdits == ["xin chao", ""])
    }

    @MainActor
    @Test("sendFiles detects persisted e2eeThreadsV1 on cold start before start()")
    func sendFilesDetectsPersistedE2EEOnColdStartBeforeStart() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-cold-e2ee-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        // Persist native-session.json + accounts/<uid>/history.sqlite3 with e2eeThreadsV1, without calling start().
        let uid = "2009901"
        let peerId = "3009901"
        let sessionObj: [String: Any] = [
            "plainAccount": [
                "userId": uid,
                "displayName": "Cold User",
            ]
        ]
        let sessionData = try JSONSerialization.data(withJSONObject: sessionObj)
        try sessionData.write(to: dir.appendingPathComponent("native-session.json"))

        let dbURL = dir
            .appendingPathComponent("accounts", isDirectory: true)
            .appendingPathComponent(uid, isDirectory: true)
            .appendingPathComponent("history.sqlite3")
        let seedStore = try ZaloSQLiteStore(path: dbURL.path)
        try await seedStore.setPreferenceStrings(key: "e2eeThreadsV1", value: [peerId])

        let fileURL = dir.appendingPathComponent("cold.pdf")
        try Data("hello e2ee".utf8).write(to: fileURL)

        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        var observedIsE2EE: Bool?
        engine.uploadFileHostHandler = { args in
            observedIsE2EE = args["is_e2ee"] as? Bool
            return UploadedMediaResult(
                url: "https://cdn.example.invalid/cold.pdf?e2esession=abc",
                msgId: "99001",
                cliMsgId: (args["client_id"] as? String) ?? "1",
                width: 0,
                height: 0
            )
        }

        let outcome = await engine.sendFiles([fileURL], to: peerId)
        #expect(outcome == .done)
        #expect(observedIsE2EE == true)
        let msg = engine.messages[peerId]?.first(where: { $0.id == "99001" })
        #expect(msg?.isE2EE == true)

        engine.stopCoreEngine()
    }

    @MainActor
    @Test("sendMedia detects persisted e2eeThreadsV1 on cold start before start()")
    func sendMediaDetectsPersistedE2EEOnColdStartBeforeStart() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-cold-media-e2ee-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let uid = "2009902"
        let peerId = "3009902"
        let sessionObj: [String: Any] = [
            "plainAccount": [
                "userId": uid,
                "displayName": "Cold Media User",
            ]
        ]
        try JSONSerialization.data(withJSONObject: sessionObj)
            .write(to: dir.appendingPathComponent("native-session.json"))

        let dbURL = dir
            .appendingPathComponent("accounts", isDirectory: true)
            .appendingPathComponent(uid, isDirectory: true)
            .appendingPathComponent("history.sqlite3")
        let seedStore = try ZaloSQLiteStore(path: dbURL.path)
        try await seedStore.setPreferenceStrings(key: "e2eeThreadsV1", value: [peerId])

        let photoURL = dir.appendingPathComponent("cold.png")
        try MediaRecorderTests.onePixelPNG.write(to: photoURL)

        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        var observedPhotoIsE2EE: Bool?
        engine.uploadPhotoHostHandler = { args in
            observedPhotoIsE2EE = args["is_e2ee"] as? Bool
            return UploadedMediaResult(
                url: "https://cdn.example.invalid/cold.png?e2esession=abc",
                msgId: "99002",
                cliMsgId: "5009902",
                width: 1,
                height: 1
            )
        }

        let outcome = await engine.sendMedia([photoURL], to: peerId)
        #expect(outcome == .done)
        #expect(observedPhotoIsE2EE == true)
        let msg = engine.messages[peerId]?.first(where: { $0.id == "99002" })
        #expect(msg?.isE2EE == true)

        engine.stopCoreEngine()
    }

    /// Live 01/12: a `.mov` over 1 GB dropped on a chat went to `video/file/upload` with no message.
    /// The official `_checkValidFile(e, !0)` refuses it before any upload with the size text; so
    /// does `sendMedia`: nothing is measured or uploaded (sparse file, nothing written to disk).
    @MainActor
    @Test func sendMediaRefusesAnOverLimitVideoBeforeAnyUpload() async throws {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-media-too-big-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let uid = "2009903"
        let peerId = "3009903"
        try JSONSerialization.data(withJSONObject: ["plainAccount": ["userId": uid, "displayName": "Big Video User"]])
            .write(to: dir.appendingPathComponent("native-session.json"))
        let dbURL = dir
            .appendingPathComponent("accounts", isDirectory: true)
            .appendingPathComponent(uid, isDirectory: true)
            .appendingPathComponent("history.sqlite3")
        let seedStore = try ZaloSQLiteStore(path: dbURL.path)
        try await seedStore.setPreferenceStrings(key: "e2eeThreadsV1", value: ["3009999"])

        let clip = dir.appendingPathComponent("clip.mov")
        FileManager.default.createFile(atPath: clip.path, contents: nil)
        let handle = try FileHandle(forWritingTo: clip)
        try handle.truncate(atOffset: 1536 * 1_048_576)
        try handle.close()

        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false)
        var hostCalls: [String] = []
        engine.videoMetadataHostHandler = { _ in
            hostCalls.append("metadata")
            return VideoMetadata(durationMs: 1000, width: 1, height: 1, thumbnailData: Data())
        }
        engine.uploadVideoHostHandler = { _ in
            hostCalls.append("video")
            throw URLError(.cannotConnectToHost)
        }
        engine.uploadFileHostHandler = { _ in
            hostCalls.append("file")
            throw URLError(.cannotConnectToHost)
        }

        let outcome = await engine.sendMedia([clip], to: peerId)
        #expect(outcome == .failed("Không thể gửi file có kích thước vượt giới hạn 300 MB."))
        #expect(hostCalls.isEmpty)

        engine.stopCoreEngine()
    }
}
