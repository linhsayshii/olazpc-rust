import CryptoKit
import Foundation

/// Result of uploading and sending a native video message.
struct UploadedVideoResult: Sendable, Equatable {
    var url: String
    var thumbUrl: String
    var msgId: String
    var cliMsgId: String
    var width: Int
    var height: Int
    var durationMs: Int
}

/// Pure specification for a multipart video or thumbnail chunk upload request.
struct VideoUploadRequestSpec: @unchecked Sendable {
    let service: String
    let path: String
    let queryParams: [String: String]
    let encryptedPayload: [String: Any]
    let fieldName: String
    let fileName: String
    let mimeType: String
}

/// Pure specification for a video forward or asyncfile message send request.
struct VideoForwardRequestSpec: @unchecked Sendable {
    let service: String
    let path: String
    let encryptedPayload: [String: Any]
}

extension ZaloSessionClient {
    /// Resolves the MIME type for common video file extensions.
    static func videoMimeType(forFileName fileName: String) -> String {
        switch URL(fileURLWithPath: fileName).pathExtension.lowercased() {
        case "mp4": return "video/mp4"
        case "mov": return "video/quicktime"
        case "m4v": return "video/x-m4v"
        case "webm": return "video/webm"
        case "mkv": return "video/x-matroska"
        case "avi": return "video/x-msvideo"
        case "3gp": return "video/3gpp"
        default: return "application/octet-stream"
        }
    }

    /// Builds the endpoint, query parameters, and encrypted payload for one 1MB video chunk upload.
    static func buildVideoChunkUploadSpec(
        convId: String,
        fileName: String,
        totalChunk: Int,
        chunkId: Int,
        totalSize: Int,
        clientId: Int64,
        imei: String,
        isE2EE: Bool = false
    ) -> VideoUploadRequestSpec {
        buildMultipartSpec(
            convId: convId,
            groupPath: "/api/group/video/file/upload",
            directPath: "/api/message/video/file/upload",
            fileName: fileName,
            mimeType: videoMimeType(forFileName: fileName),
            totalChunk: totalChunk,
            chunkId: chunkId,
            totalSize: totalSize,
            clientId: clientId,
            imei: imei,
            isE2EE: isE2EE
        )
    }

    /// Builds the endpoint, query parameters, and encrypted payload for a video JPEG thumbnail upload.
    static func buildVideoThumbUploadSpec(
        convId: String,
        totalChunk: Int = 1,
        chunkId: Int = 1,
        totalSize: Int,
        clientId: Int64,
        imei: String,
        isE2EE: Bool = false
    ) -> VideoUploadRequestSpec {
        buildMultipartSpec(
            convId: convId,
            groupPath: "/api/group/video/thumb/upload",
            directPath: "/api/message/video/thumb/upload",
            fileName: "thumb.jpg",
            mimeType: "image/jpeg",
            totalChunk: totalChunk,
            chunkId: chunkId,
            totalSize: totalSize,
            clientId: clientId,
            imei: imei,
            isE2EE: isE2EE
        )
    }

    private static func buildMultipartSpec(
        convId: String,
        groupPath: String,
        directPath: String,
        fileName: String,
        mimeType: String,
        totalChunk: Int,
        chunkId: Int,
        totalSize: Int,
        clientId: Int64,
        imei: String,
        isE2EE: Bool = false
    ) -> VideoUploadRequestSpec {
        let isGroup = ZaloWireParser.isGroupId(convId)
        let cleanId = isGroup ? ZaloWireParser.cleanGroupId(convId) : ZaloWireParser.stripUserPrefix(convId)
        var payload: [String: Any] = [
            "totalChunk": totalChunk,
            "fileName": fileName,
            "clientId": clientId,
            "totalSize": totalSize,
            "imei": imei,
            "isE2EE": isE2EE ? 1 : 0,
            "chunkId": chunkId,
        ]
        if isGroup {
            payload["grid"] = cleanId
        } else {
            payload["toid"] = cleanId
        }
        return VideoUploadRequestSpec(
            service: "file",
            path: isGroup ? groupPath : directPath,
            queryParams: ["type": isGroup ? "11" : "2"],
            encryptedPayload: payload,
            fieldName: "chunkContent",
            fileName: fileName,
            mimeType: mimeType
        )
    }

    /// Serializes the `msgInfo` JSON payload expected by `/api/*/forward` for video messages.
    static func buildVideoMsgInfoJSON(
        videoUrl: String,
        thumbUrl: String,
        durationMs: Int,
        width: Int,
        height: Int,
        fileSize: Int,
        title: String = ""
    ) -> String {
        let info: [String: Any] = [
            "videoUrl": videoUrl,
            "thumbUrl": thumbUrl,
            "duration": max(0, durationMs),
            "width": max(0, width),
            "height": max(0, height),
            "fileSize": max(0, fileSize),
            "title": title,
        ]
        guard let data = try? JSONSerialization.data(
            withJSONObject: info,
            options: [.sortedKeys, .withoutEscapingSlashes]
        ) else {
            return "{}"
        }
        return String(decoding: data, as: UTF8.self)
    }

    /// Builds the `/api/group/forward` or `/api/message/forward` request specification for sending an uploaded video.
    static func buildVideoForwardSpec(
        convId: String,
        videoUrl: String,
        thumbUrl: String,
        durationMs: Int,
        width: Int,
        height: Int,
        fileSize: Int,
        clientId: Int64,
        imei: String,
        title: String = "",
        ttl: Int64 = 0
    ) -> VideoForwardRequestSpec {
        let isGroup = ZaloWireParser.isGroupId(convId)
        let cleanId = isGroup ? ZaloWireParser.cleanGroupId(convId) : ZaloWireParser.stripUserPrefix(convId)
        let msgInfo = buildVideoMsgInfoJSON(
            videoUrl: videoUrl,
            thumbUrl: thumbUrl,
            durationMs: durationMs,
            width: width,
            height: height,
            fileSize: fileSize,
            title: title
        )
        var payload: [String: Any] = [
            "msgType": 5,
            "msgInfo": msgInfo,
            "clientId": clientId,
            "ttl": ttl,
            "imei": imei,
        ]
        if isGroup {
            payload["grid"] = cleanId
            payload["visibility"] = 0
        } else {
            payload["toId"] = cleanId
        }
        return VideoForwardRequestSpec(
            service: "file",
            path: isGroup ? "/api/group/forward" : "/api/message/forward",
            encryptedPayload: payload
        )
    }

    /// Builds the fallback `/api/*/asyncfile/msg` request specification matching `uploadAndSendFile` conventions.
    static func buildVideoAsyncFileMsgSpec(
        convId: String,
        fileId: String,
        fileUrl: String,
        fileName: String,
        checksum: String,
        totalSize: Int,
        clientId: Int64,
        imei: String,
        ttl: Int64 = 0
    ) -> VideoForwardRequestSpec {
        let isGroup = ZaloWireParser.isGroupId(convId)
        let cleanId = isGroup ? ZaloWireParser.cleanGroupId(convId) : ZaloWireParser.stripUserPrefix(convId)
        let ext = URL(fileURLWithPath: fileName).pathExtension.lowercased()
        let fidVal: Any = Int64(fileId) ?? fileId
        var payload: [String: Any] = [
            "fileId": fidVal,
            "checksum": checksum,
            "checksumSha": "",
            "extension": ext,
            "totalSize": totalSize,
            "fileName": fileName,
            "clientId": clientId,
            "fType": 1, // 2 is a folder to Zalo PC
            "fileCount": 0,
            "fdata": "{}",
            "ttl": ttl,
            "imei": imei,
        ]
        if !fileUrl.isEmpty {
            payload["fileUrl"] = fileUrl
        }
        if isGroup {
            payload["grid"] = cleanId
        } else {
            payload["toid"] = cleanId
        }
        return VideoForwardRequestSpec(
            service: "file",
            path: isGroup ? "/api/group/asyncfile/msg" : "/api/message/asyncfile/msg",
            encryptedPayload: payload
        )
    }

    /// Chunk retry delays: an `in2_112` answer once after 10 s (official `ie40`), and a lost
    /// connection once after 20 s (a deliberate bound: the official client waits for the network
    /// without a limit). Tests set them to zero.
    @TaskLocal static var uploadRetryDelays: (server: Duration, network: Duration) = (.seconds(10), .seconds(20))

    /// Uploads `data` in chunks. A chunk error the official `ie40` queue does not retry ends the
    /// whole upload at once and is thrown (live 01/12: the earlier loop swallowed every error and
    /// went on POSTing the next chunk, hundreds of failing requests for one big video).
    func uploadChunkedMultipart(
        data: Data,
        chunkSize: Int = 1024 * 1024,
        makeSpec: (_ totalChunk: Int, _ chunkId: Int) -> VideoUploadRequestSpec,
        onData: ([String: Any]) -> Void
    ) async throws {
        let totalChunk = max(1, (data.count + chunkSize - 1) / chunkSize)
        for chunkIndex in 0..<totalChunk {
            let start = chunkIndex * chunkSize
            let end = min(start + chunkSize, data.count)
            let slice = data.subdata(in: start..<end)
            let spec = makeSpec(totalChunk, chunkIndex + 1)
            var serverRetried = false
            var networkRetried = false
            while true {
                do {
                    let resp = try await postMultipart(
                        service: spec.service,
                        path: spec.path,
                        queryParams: spec.queryParams,
                        encryptedPayload: spec.encryptedPayload,
                        fieldName: spec.fieldName,
                        fileName: spec.fileName,
                        mimeType: spec.mimeType,
                        chunkData: slice
                    )
                    if let d = resp["data"] as? [String: Any] {
                        onData(d)
                    }
                    break
                } catch let err as ZaloSessionError where err.isAuthError {
                    throw err
                } catch let err as ZaloSessionError where err.code == 112 && !serverRetried {
                    serverRetried = true
                    try await Task.sleep(for: Self.uploadRetryDelays.server)
                } catch let err as URLError where err.code != .timedOut && !networkRetried {
                    networkRetried = true
                    try await Task.sleep(for: Self.uploadRetryDelays.network)
                } catch is CancellationError {
                    throw CancellationError()
                } catch {
                    // One shape-only line per stopped upload: chunk position, error kind and code.
                    let kind: String
                    switch error {
                    case let err as ZaloSessionError: kind = "server code=\(err.code)"
                    case let err as URLError: kind = err.code == .timedOut ? "timeout" : "network code=\(err.code.rawValue)"
                    default: kind = "other"
                    }
                    await EngineLog.shared.write(
                        "upload: chunked media stopped chunk=\(chunkIndex + 1)/\(totalChunk) error=\(kind) retried=\(serverRetried || networkRetried)"
                    )
                    throw error
                }
            }
        }
    }

    /// Whether a failed send may be tried again another way. After a timeout, a lost connection or an
    /// HTTP 5xx the server may already have posted the message, and a second send would post it twice.
    static func serverRefusedSend(_ error: Error) -> Bool {
        if let err = error as? ZaloSessionError { return !err.isAuthError }
        if case ZaloTransportError.httpError(let status, _) = error { return (400..<500).contains(status) }
        return false
    }

    /// Runs a chunk upload whose failure the caller handles by its own fallback: a video goes as a
    /// file (`asyncfile`, the Rust loop), which is how the official client sends every local video
    /// (`video/file/upload` is only reached from a forward re-upload, `uploadVideoMessage`
    /// char@3563711); a plain photo goes as one single-shot `/api/message/photo`. Only an expired
    /// session and a cancel propagate.
    func uploadChunkedMultipartOrFallBack(
        data: Data,
        makeSpec: (_ totalChunk: Int, _ chunkId: Int) -> VideoUploadRequestSpec,
        onData: ([String: Any]) -> Void
    ) async throws {
        do {
            try await uploadChunkedMultipart(data: data, makeSpec: makeSpec, onData: onData)
        } catch let err as ZaloSessionError where err.isAuthError {
            throw err
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            // The caller sees no file id / URL and takes its fallback.
        }
    }

    /// Official `_extractForwardContent(MSGTYPE_FORWARD_VIDEO)` `prmE2EE` JSON payload for cmd `16012`.
    static func buildE2EEVideoParamsJSON(
        durationMs: Int,
        fileSize: Int,
        width: Int,
        height: Int,
        rotation: Int = 0
    ) -> String {
        let obj: [String: Any] = [
            "duration": max(0, durationMs),
            "fileSize": max(0, fileSize),
            "video_height": max(0, height),
            "video_rotation": rotation,
            "video_width": max(0, width),
        ]
        guard let data = try? JSONSerialization.data(
            withJSONObject: obj,
            options: [.sortedKeys, .withoutEscapingSlashes]
        ) else {
            return "{}"
        }
        return String(decoding: data, as: UTF8.self)
    }

    /// Official `forwardMessage(..., MSGTYPE_FORWARD_VIDEO)` `listParams` entry for `/api/e2ee/pc/message/forward` (cmd `16012`, `msgType: 5`).
    static func buildE2EEVideoForwardListParamEntry(
        toId: String,
        platform: Int,
        clientId: Int64,
        imei: String,
        registrationId: Int,
        senderIid: Int,
        rawVideoUrl: String,
        rawThumbUrl: String,
        durationMs: Int,
        width: Int,
        height: Int,
        fileSize: Int,
        cipherTitle: String,
        cipherVideoKey: String,
        cipherThumbKey: String,
        cipherParams: String,
        ttl: Int = 0
    ) -> E2EEListParamEntry? {
        let info: [String: Any] = [
            "videoUrl": appendE2EESession(rawVideoUrl, session: cipherVideoKey),
            "thumbUrl": rawThumbUrl.isEmpty ? "" : appendE2EESession(rawThumbUrl, session: cipherThumbKey),
            "prmE2EE": cipherParams,
            "title": cipherTitle,
            "duration": max(0, durationMs),
            "width": max(0, width),
            "height": max(0, height),
            "fileSize": max(0, fileSize),
        ]
        let msgInfoJSON: String
        if let data = try? JSONSerialization.data(
            withJSONObject: info,
            options: [.sortedKeys, .withoutEscapingSlashes]
        ) {
            msgInfoJSON = String(decoding: data, as: UTF8.self)
        } else {
            msgInfoJSON = "{}"
        }
        return buildE2EEListParamEntry(
            toId: toId,
            platform: platform,
            clientId: clientId,
            imei: imei,
            registrationId: registrationId,
            senderIid: senderIid,
            ttl: ttl,
            version: 0,
            compatVersion: 0,
            extraFields: [
                "msgInfo": msgInfoJSON,
            ]
        )
    }

    /// Encrypts video bytes + thumbnail with separate AES-256-GCM keys, uploads with `isE2EE: 1`,
    /// sends via `/api/e2ee/pc/message/forward` (cmd `16012`, `msgType: 5`), and falls back ONLY to
    /// `uploadAndSendE2EEFile` (cmd `16005`) — never plaintext. Fails closed when no E2EE session exists.
    ///
    /// Official Zalo PC 26.11.10 (zpw_ver 695), `pc-dist/compact-app-pc.cfeba43a9a8e4e40dda3.js` (character offsets):
    /// endpoint table `p(16012,"/api/e2ee/pc/message/forward")` @ 2976265 and
    /// `p(16005,"/api/e2ee/pc/message/file")` @ 2976188; `sendMsgE2ee("forward", ..., I ? 16112 :
    /// 16012, ...)` @ 12497902; file rebuild `sendMsgE2ee(s ? "photo" : "file", ..., s ? (o ? 16104 :
    /// 16004) : (o ? 16105 : 16005))` @ 12489262; `generateThumb` @ 12485239 (video thumb part).
    func uploadAndSendE2EEVideo(
        convId: String,
        fileName: String,
        sourceURL: URL,
        plaintextData: Data,
        thumbnailData: Data,
        durationMs: Int,
        width: Int,
        height: Int,
        ttl: Int64 = 0,
        e2eeManager: ZaloE2EEManager,
        store: ZaloSQLiteStore?,
        webSocket: ZaloWebSocket
    ) async throws -> UploadedVideoResult {
        guard !ZaloWireParser.isGroupId(convId) else {
            throw ZaloSessionError(
                code: -1,
                message: "Video nhóm không dùng mã hóa đầu cuối 1-1.",
                url: "/api/e2ee/pc/message/forward"
            )
        }
        let cleanId = ZaloWireParser.stripUserPrefix(convId)
        guard let rawMyUid = account?.userId, !rawMyUid.isEmpty else {
            throw ZaloSessionError(
                code: -108,
                message: "Chưa đăng nhập.",
                url: "/api/e2ee/pc/message/forward"
            )
        }
        let myUid = ZaloWireParser.stripUserPrefix(rawMyUid)

        // Fail closed before uploading any bytes if no Signal session exists for recipient.
        let ready = await e2eeManager.ensureSessions(
            forPeer: cleanId,
            myUid: myUid,
            webSocket: webSocket,
            store: store
        )
        guard ready else {
            throw ZaloSessionError(
                code: -1,
                message: "Chưa có phiên mã hóa đầu cuối với người nhận.",
                url: "/api/e2ee/pc/message/forward"
            )
        }

        let (encVideoData, videoSessionB64) = try SecureStream.encryptE2EEFile(plaintextData)
        let cliInt = nextClientId()
        let cliId = "\(cliInt)"
        var uploadDataDict: [String: Any] = [:]

        try await uploadChunkedMultipartOrFallBack(
            data: encVideoData,
            makeSpec: { totalChunk, chunkId in
                Self.buildVideoChunkUploadSpec(
                    convId: cleanId,
                    fileName: fileName,
                    totalChunk: totalChunk,
                    chunkId: chunkId,
                    totalSize: encVideoData.count,
                    clientId: cliInt,
                    imei: imei,
                    isE2EE: true
                )
            },
            onData: { d in
                if !JSONLossless.string(d["fileId"] ?? d["clientFileId"]).isEmpty
                    || !JSONLossless.string(d["fileUrl"] ?? d["videoUrl"] ?? d["url"]).isEmpty {
                    uploadDataDict = d
                }
            }
        )

        let fileId = JSONLossless.string(uploadDataDict["fileId"] ?? uploadDataDict["clientFileId"])
        var rawVideoUrl = JSONLossless.string(uploadDataDict["fileUrl"] ?? uploadDataDict["videoUrl"] ?? uploadDataDict["url"])
        if rawVideoUrl.isEmpty, !fileId.isEmpty {
            for _ in 0..<20 where !(await webSocket.isAuthed) {
                try? await Task.sleep(for: .milliseconds(150))
            }
            if await webSocket.isAuthed {
                rawVideoUrl = await webSocket.waitForFileDone(fileId: fileId, timeoutSeconds: 15) ?? ""
            }
        }

        var rawThumbUrl = ""
        var thumbSessionB64 = ""
        if !thumbnailData.isEmpty, !rawVideoUrl.isEmpty,
           let (encThumbData, genThumbSession) = try? SecureStream.encryptE2EEFile(thumbnailData) {
            let thumbCliInt = nextClientId()
            try await uploadChunkedMultipartOrFallBack(
                data: encThumbData,
                makeSpec: { totalChunk, chunkId in
                    Self.buildVideoThumbUploadSpec(
                        convId: cleanId,
                        totalChunk: totalChunk,
                        chunkId: chunkId,
                        totalSize: encThumbData.count,
                        clientId: thumbCliInt,
                        imei: imei,
                        isE2EE: true
                    )
                },
                onData: { td in
                    let candidate = JSONLossless.string(
                        td["thumbUrl"] ?? td["url"] ?? td["normalUrl"] ?? td["hdUrl"] ?? td["fileUrl"] ?? td["oriUrl"]
                    )
                    if !candidate.isEmpty {
                        rawThumbUrl = candidate
                        thumbSessionB64 = genThumbSession
                    }
                }
            )
        }

        let localThumbUrl = rawThumbUrl.isEmpty ? "" : Self.appendE2EESession(rawThumbUrl, session: thumbSessionB64)

        if !rawVideoUrl.isEmpty {
            let videoParamsJSON = Self.buildE2EEVideoParamsJSON(
                durationMs: durationMs,
                fileSize: plaintextData.count,
                width: width,
                height: height
            )
            let targets = await e2eeManager.encryptVideoForwardMessage(
                peerUid: cleanId,
                myUid: myUid,
                title: "",
                videoSessionB64: videoSessionB64,
                thumbSessionB64: thumbSessionB64,
                videoParamsJSON: videoParamsJSON,
                store: store
            )
            if !targets.isEmpty {
                let senderIid = await e2eeManager.localRegistrationId()
                let listParams: [E2EEListParamEntry] = targets.compactMap { target in
                    guard target.ciphers.count >= 4 else { return nil }
                    return Self.buildE2EEVideoForwardListParamEntry(
                        toId: target.toId,
                        platform: target.platform,
                        clientId: cliInt,
                        imei: imei,
                        registrationId: target.registrationId,
                        senderIid: senderIid,
                        rawVideoUrl: rawVideoUrl,
                        rawThumbUrl: rawThumbUrl,
                        durationMs: durationMs,
                        width: width,
                        height: height,
                        fileSize: plaintextData.count,
                        cipherTitle: target.ciphers[0],
                        cipherVideoKey: target.ciphers[1],
                        cipherThumbKey: target.ciphers[2],
                        cipherParams: target.ciphers[3],
                        ttl: Int(ttl)
                    )
                }
                if !listParams.isEmpty {
                    do {
                        let sendRes = try await sendE2EEMessageAPI(
                            endpoint: "forward",
                            threadId: cleanId,
                            isGroup: false,
                            clientId: cliInt,
                            listParams: listParams,
                            destType: 3,
                            msgType: 5
                        )
                        let msgId = sendRes.msgId.isEmpty ? cliId : sendRes.msgId
                        return UploadedVideoResult(
                            url: Self.appendE2EESession(rawVideoUrl, session: videoSessionB64),
                            thumbUrl: localThumbUrl,
                            msgId: msgId,
                            cliMsgId: cliId,
                            width: width,
                            height: height,
                            durationMs: durationMs
                        )
                    } catch where Self.serverRefusedSend(error) {
                        // Fall through to E2EE file fallback (`16005`) below — never plaintext.
                    }
                }
            }
        }

        // Fallback: send as E2EE file (`16005`, `/api/e2ee/pc/message/file`) — never plaintext.
        let fallback = try await uploadAndSendE2EEFile(
            convId: cleanId,
            fileURL: sourceURL,
            fileName: fileName,
            size: Int64(plaintextData.count),
            clientId: cliInt,
            ttl: ttl,
            e2eeManager: e2eeManager,
            store: store,
            webSocket: webSocket
        )
        return UploadedVideoResult(
            url: fallback.url,
            thumbUrl: localThumbUrl,
            msgId: fallback.msgId,
            cliMsgId: fallback.cliMsgId,
            width: width,
            height: height,
            durationMs: durationMs
        )
    }

    /// Uploads a video in 1MB chunks plus its JPEG thumbnail, sends via `/forward`, and falls back to `asyncfile/msg`.
    func uploadAndSendVideo(
        convId: String,
        fileName: String,
        sourceURL: URL,
        data: Data,
        thumbnailData: Data,
        durationMs: Int,
        width: Int,
        height: Int,
        ttl: Int64 = 0,
        webSocket: ZaloWebSocket? = nil
    ) async throws -> UploadedVideoResult {
        let cliInt = nextClientId()
        let cliId = "\(cliInt)"
        var uploadDataDict: [String: Any] = [:]

        try await uploadChunkedMultipartOrFallBack(
            data: data,
            makeSpec: { totalChunk, chunkId in
                Self.buildVideoChunkUploadSpec(
                    convId: convId,
                    fileName: fileName,
                    totalChunk: totalChunk,
                    chunkId: chunkId,
                    totalSize: data.count,
                    clientId: cliInt,
                    imei: imei
                )
            },
            onData: { d in
                if !JSONLossless.string(d["fileId"] ?? d["clientFileId"]).isEmpty
                    || !JSONLossless.string(d["fileUrl"] ?? d["videoUrl"] ?? d["url"]).isEmpty {
                    uploadDataDict = d
                }
            }
        )

        let fileId = JSONLossless.string(uploadDataDict["fileId"] ?? uploadDataDict["clientFileId"])
        var fileUrl = JSONLossless.string(uploadDataDict["fileUrl"] ?? uploadDataDict["videoUrl"] ?? uploadDataDict["url"])
        if fileUrl.isEmpty, !fileId.isEmpty, let webSocket {
            for _ in 0..<20 where !(await webSocket.isAuthed) {
                try? await Task.sleep(for: .milliseconds(150))
            }
            if await webSocket.isAuthed {
                fileUrl = await webSocket.waitForFileDone(fileId: fileId, timeoutSeconds: 15) ?? ""
            }
        }

        var thumbUrl = ""
        if !thumbnailData.isEmpty, !fileUrl.isEmpty {
            let thumbCliInt = nextClientId()
            try await uploadChunkedMultipartOrFallBack(
                data: thumbnailData,
                makeSpec: { totalChunk, chunkId in
                    Self.buildVideoThumbUploadSpec(
                        convId: convId,
                        totalChunk: totalChunk,
                        chunkId: chunkId,
                        totalSize: thumbnailData.count,
                        clientId: thumbCliInt,
                        imei: imei
                    )
                },
                onData: { td in
                    let candidate = JSONLossless.string(
                        td["thumbUrl"] ?? td["url"] ?? td["normalUrl"] ?? td["hdUrl"] ?? td["fileUrl"] ?? td["oriUrl"]
                    )
                    if !candidate.isEmpty { thumbUrl = candidate }
                }
            )
        }

        var sendResp: [String: Any]?
        if !fileUrl.isEmpty {
            let forwardSpec = Self.buildVideoForwardSpec(
                convId: convId,
                videoUrl: fileUrl,
                thumbUrl: thumbUrl,
                durationMs: durationMs,
                width: width,
                height: height,
                fileSize: data.count,
                clientId: cliInt,
                imei: imei,
                ttl: ttl
            )
            do {
                sendResp = try await post(
                    service: forwardSpec.service,
                    path: forwardSpec.path,
                    encryptedPayload: forwardSpec.encryptedPayload
                )
            } catch where Self.serverRefusedSend(error) {
                sendResp = nil
            }
        }

        if sendResp == nil {
            if !fileId.isEmpty && !fileUrl.isEmpty {
                let checksum = Insecure.MD5.hash(data: data).map { String(format: "%02x", $0) }.joined()
                let asyncSpec = Self.buildVideoAsyncFileMsgSpec(
                    convId: convId,
                    fileId: fileId,
                    fileUrl: fileUrl,
                    fileName: fileName,
                    checksum: checksum,
                    totalSize: data.count,
                    clientId: cliInt,
                    imei: imei,
                    ttl: ttl
                )
                do {
                    sendResp = try await post(
                        service: asyncSpec.service,
                        path: asyncSpec.path,
                        encryptedPayload: asyncSpec.encryptedPayload
                    )
                } catch where Self.serverRefusedSend(error) {
                    sendResp = nil
                }
            }
            if sendResp == nil {
                let fallback = try await uploadAndSendFile(
                    convId: convId,
                    fileURL: sourceURL,
                    fileName: fileName,
                    size: Int64(data.count),
                    ttl: ttl,
                    webSocket: webSocket
                )
                return UploadedVideoResult(
                    url: fallback.url,
                    thumbUrl: thumbUrl,
                    msgId: fallback.msgId,
                    cliMsgId: fallback.cliMsgId,
                    width: width,
                    height: height,
                    durationMs: durationMs
                )
            }
        }

        let d = sendResp?["data"] as? [String: Any] ?? [:]
        let msgId = JSONLossless.string(d["msgId"])
        let finalUrl = fileUrl.isEmpty ? JSONLossless.string(d["videoUrl"] ?? d["fileUrl"] ?? d["url"]) : fileUrl
        return UploadedVideoResult(
            url: finalUrl,
            thumbUrl: thumbUrl,
            msgId: msgId.isEmpty ? cliId : msgId,
            cliMsgId: cliId,
            width: width,
            height: height,
            durationMs: durationMs
        )
    }
}
