import CryptoKit
import Foundation
import ImageIO
import OlazCore
import os
import UniformTypeIdentifiers

/// Media uploads (photo, file, and their E2EE variants): host calls of `olaz-core` U15 (ADR-031). Swift keeps the bytes,
/// ImageIO and CryptoKit; every request goes through Rust `CoreHttp`.
extension ZaloSessionClient {
    /// `folder` is set when the file is the zip of a folder (`fType` 2).
    static func buildFileMsgParamsJSON(
        md5Hex: String, fileExt: String, fileSize: Int64, folder: FolderInfoRecord? = nil
    ) -> String {
        let obj: [String: Any] = [
            "checksum": md5Hex,
            "checksumSha": "",
            "fType": folder == nil ? 1 : 2,
            "fdata": folder?.fdata ?? "{}",
            "fileExt": fileExt,
            "fileSize": fileSize,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: obj, options: [.sortedKeys]),
              let str = String(data: data, encoding: .utf8) else {
            return "{}"
        }
        return str
    }

    static func appendE2EESession(_ url: String, session: String) -> String {
        guard !url.isEmpty, !session.isEmpty else { return url }
        let sep = url.contains("?") ? "&e2esession=" : "?e2esession="
        return "\(url)\(sep)\(session)"
    }

    static func buildE2EEFileListParamEntry(
        toId: String,
        platform: Int,
        clientId: Int64,
        imei: String,
        registrationId: Int,
        senderIid: Int,
        rawFileUrl: String,
        fileId: String,
        cipherSession: String,
        cipherParams: String,
        cipherFileName: String,
        cipherThumb: String,
        ttl: Int = 0
    ) -> E2EEListParamEntry? {
        let fidVal: Any = Int64(fileId) ?? fileId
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
                "fileId": fidVal,
                "fileUrl": appendE2EESession(rawFileUrl, session: cipherSession),
                "prmE2EE": cipherParams,
                "fileName": cipherFileName,
                "thumb": cipherThumb,
            ]
        )
    }

    /// Builds the multipart chunk upload spec for 1-1 / group photos (plaintext or E2EE with `isE2EE: 1` and `eeType` `"HD"` / `"normal"`).
    static func buildPhotoChunkUploadSpec(
        convId: String,
        fileName: String,
        totalChunk: Int,
        chunkId: Int,
        totalSize: Int,
        clientId: Int64,
        imei: String,
        isE2EE: Bool = false,
        eeType: String? = nil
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
            "jxl": 0,
            "chunkId": chunkId,
        ]
        if isE2EE, let eeType, !eeType.isEmpty {
            payload["eeType"] = eeType
        }
        if isGroup {
            payload["grid"] = cleanId
        } else {
            payload["toid"] = cleanId
        }
        return VideoUploadRequestSpec(
            service: "file",
            path: isGroup ? "/api/group/photo_original/upload" : "/api/message/photo_original/upload",
            queryParams: ["type": isGroup ? "11" : "2"],
            encryptedPayload: payload,
            fieldName: "chunkContent",
            fileName: fileName,
            mimeType: mimeType(forFileName: fileName)
        )
    }

    /// The first non-empty URL among `keys` in an upload response's `data`. Each key is checked on
    /// its own: an empty or null `normalUrl` must not hide a present `hdUrl` (official
    /// `getDataFromRes`, Zalo PC 26.11.10 compact-app-pc @ 8567200, accepts an HD upload by
    /// `photoId` + `hdUrl` alone).
    static func firstUploadURL(in data: [String: Any], keys: [String]) -> String {
        for key in keys {
            let value = JSONLossless.string(data[key])
            if !value.isEmpty { return value }
        }
        return ""
    }

    static let photoUploadURLKeys = ["normalUrl", "hdUrl", "rawUrl", "oriUrl"]

    /// engine.log shape of a photo upload response: its `data` keys and what was found, never
    /// the values.
    static func e2eePhotoUploadShape(step: String, chunks: Int, data: [String: Any]) -> String {
        let hasPhotoId = !JSONLossless.string(data["photoId"]).isEmpty
        let hasURL = !firstUploadURL(in: data, keys: photoUploadURLKeys + ["thumbUrl"]).isEmpty
        return "e2ee photo: upload step=\(step) chunks=\(chunks) keys=[\(data.keys.sorted().joined(separator: ", "))] photo_id=\(hasPhotoId) url=\(hasURL)"
    }

    /// Official `sendMsgPhotoAsync` `prmE2EE` JSON payload encrypted per device for cmd `16004`.
    static func buildPhotoMsgParamsJSON(
        width: Int,
        height: Int,
        hdUrl: String,
        rawUrl: String,
        rawThumbUrl: String
    ) -> String {
        var obj: [String: Any] = [
            "width": max(0, width),
            "height": max(0, height),
            "hd": hdUrl.isEmpty ? rawUrl : hdUrl,
        ]
        if !hdUrl.isEmpty { obj["hdUrl"] = hdUrl }
        if !rawUrl.isEmpty { obj["rawUrl"] = rawUrl }
        if !rawThumbUrl.isEmpty { obj["rawThumbUrl"] = rawThumbUrl }
        guard let data = try? JSONSerialization.data(
            withJSONObject: obj,
            options: [.sortedKeys, .withoutEscapingSlashes]
        ) else {
            return "{}"
        }
        return String(decoding: data, as: UTF8.self)
    }

    /// Official `sendFileAsync(..., isPhoto: true)` `listParams` entry for `/api/e2ee/pc/message/photo` (cmd `16004`).
    static func buildE2EEPhotoListParamEntry(
        toId: String,
        platform: Int,
        clientId: Int64,
        imei: String,
        registrationId: Int,
        senderIid: Int,
        photoId: String,
        width: Int,
        height: Int,
        hdSize: Int,
        rawThumbUrl: String,
        rawNormalUrl: String,
        rawHdUrl: String,
        rawRawUrl: String,
        rawOriUrl: String,
        cipherDesc: String,
        cipherParams: String,
        cipherThumbKey: String,
        cipherNormalKey: String,
        cipherHdKey: String,
        cipherRawKey: String,
        cipherOriKey: String,
        ttl: Int = 0
    ) -> E2EEListParamEntry? {
        let pidVal: Any = Int64(photoId) ?? photoId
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
                "photoId": pidVal,
                "desc": cipherDesc,
                "prmE2EE": cipherParams,
                "width": max(0, width),
                "height": max(0, height),
                "hdSize": max(0, hdSize),
                "thumbUrl": appendE2EESession(rawThumbUrl, session: cipherThumbKey),
                "normalUrl": appendE2EESession(rawNormalUrl, session: cipherNormalKey),
                "hdUrl": appendE2EESession(rawHdUrl, session: cipherHdKey),
                "rawUrl": appendE2EESession(rawRawUrl, session: cipherRawKey),
                "oriUrl": appendE2EESession(rawOriUrl, session: cipherOriKey),
                "zsource": -1,
                "jcp": "{\"convertible\":true}",
            ]
        )
    }

    /// Generates a bounded JPEG thumbnail for E2EE photo uploads (encrypted separately under `eeType: "normal"`).
    static func makeE2EEPhotoThumbnailJPEG(_ data: Data, maxPixelSize: Int = 360) -> Data? {
        guard !data.isEmpty,
              let src = CGImageSourceCreateWithData(data as CFData, nil) else {
            return nil
        }
        let opts: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
        ]
        guard let cgImage = CGImageSourceCreateThumbnailAtIndex(src, 0, opts as CFDictionary) else {
            return nil
        }
        let out = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(
            out,
            UTType.jpeg.identifier as CFString,
            1,
            nil
        ) else {
            return nil
        }
        let encOpts: [CFString: Any] = [kCGImageDestinationLossyCompressionQuality: 0.75]
        CGImageDestinationAddImage(dest, cgImage, encOpts as CFDictionary)
        guard CGImageDestinationFinalize(dest) else { return nil }
        return out as Data
    }

    static func buildAsyncFileMsgPayload(
        cleanConvId: String,
        isGroup: Bool,
        fileId: String,
        fileUrl: String,
        fileName: String,
        ext: String,
        fileSize: Int,
        checksum: String,
        clientId: Int64,
        imei: String,
        folder: FolderInfoRecord? = nil,
        ttl: Int64 = 0
    ) -> (path: String, payload: [String: Any]) {
        let fidVal: Any = Int64(fileId) ?? fileId
        var sendPayload: [String: Any] = [
            "fileId": fidVal,
            "checksum": checksum,
            "checksumSha": "",
            "extension": ext,
            "totalSize": fileSize,
            "fileName": fileName,
            "clientId": clientId,
            "fType": folder == nil ? 1 : 2,
            "fileCount": folder?.files ?? 0,
            "fdata": folder?.fdata ?? "{}",
            "ttl": ttl,
            "imei": imei,
        ]
        if !fileUrl.isEmpty {
            sendPayload["fileUrl"] = fileUrl
        }
        if isGroup {
            sendPayload["grid"] = cleanConvId
            return ("/api/group/asyncfile/msg", sendPayload)
        } else {
            sendPayload["toid"] = cleanConvId
            return ("/api/message/asyncfile/msg", sendPayload)
        }
    }

    // MARK: - Uploads (Photos & Files)

    private static func mimeType(forFileName fileName: String) -> String {
        switch URL(fileURLWithPath: fileName).pathExtension.lowercased() {
        case "png": return "image/png"
        case "jpg", "jpeg": return "image/jpeg"
        case "webp": return "image/webp"
        case "gif": return "image/gif"
        case "pdf": return "application/pdf"
        case "txt", "log", "md": return "text/plain"
        case "mp4": return "video/mp4"
        case "mov": return "video/quicktime"
        default: return "application/octet-stream"
        }
    }

    private static func extractUploadedMsgId(from resp: [String: Any]?) -> String {
        guard let resp else { return "" }
        let d = resp["data"] as? [String: Any]
        let nested = d?["data"] as? [String: Any]
        for dict in [d, nested, resp].compactMap({ $0 }) {
            for key in ["msgId", "globalMsgId", "minGlobalMsgId"] {
                let candidate = JSONLossless.string(dict[key]).trimmingCharacters(in: .whitespacesAndNewlines)
                if !candidate.isEmpty && candidate != "0" {
                    return candidate
                }
            }
        }
        return ""
    }

    /// Encrypts photo bytes + thumbnail with separate AES-256-GCM keys, uploads with `isE2EE: 1`
    /// (`eeType: "HD"` / `"normal"`), and sends via `/api/e2ee/pc/message/photo` (cmd `16004`).
    /// Fails closed when no E2EE Signal session is available — never falls back to plaintext.
    ///
    /// Official Zalo PC 26.11.10 (zpw_ver 695), `pc-dist/compact-app-pc.cfeba43a9a8e4e40dda3.js` (character offsets):
    /// endpoint table `p(16004,"/api/e2ee/pc/message/photo")` @ 2976150 (group `16104` @ 2976822);
    /// `buildSendChunksInfo` (per-part `isE2EE` / `eeType`) @ 3957850; `generateThumb` @ 12485239;
    /// `_rebuildFileAsync` (key bundle `[desc, params, thumbKey, normalKey, hdKey, rawKey, oriKey,
    /// ...mentions]`) @ 12486016, called per device from the `encryptSendMsg` loop @ 12488524;
    /// `sendMsgE2ee("photo", ..., t ? 16104 : 16004)` @ 12501423; `sendMsgE2ee` @ 15070225.
    func uploadAndSendE2EEPhoto(
        convId: String,
        fileName: String,
        plaintextData: Data,
        width: Int,
        height: Int,
        desc: String = "",
        ttl: Int64 = 0,
        e2eeManager: ZaloE2EEManager,
        store: ZaloSQLiteStore?,
        webSocket: ZaloWebSocket
    ) async throws -> UploadedMediaResult {
        guard !ZaloWireParser.isGroupId(convId) else {
            throw ZaloSessionError(
                code: -1,
                message: "Ảnh nhóm không dùng mã hóa đầu cuối 1-1.",
                url: "/api/e2ee/pc/message/photo"
            )
        }
        let cleanId = ZaloWireParser.stripUserPrefix(convId)
        guard let rawMyUid = account?.userId, !rawMyUid.isEmpty else {
            throw ZaloSessionError(
                code: -108,
                message: "Chưa đăng nhập.",
                url: "/api/e2ee/pc/message/photo"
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
                url: "/api/e2ee/pc/message/photo"
            )
        }

        let (encData, photoSessionB64) = try SecureStream.encryptE2EEFile(plaintextData)
        let cliInt = nextClientId()
        let cliId = "\(cliInt)"
        let w = width > 0 ? width : 800
        let h = height > 0 ? height : 600
        let chunkSize = 1024 * 1024
        let totalChunk = max(1, (encData.count + chunkSize - 1) / chunkSize)
        var uploadDataDict: [String: Any] = [:]
        var lastChunkData: [String: Any] = [:]
        var uploadedPhotoId = ""

        for chunkIndex in 0..<totalChunk {
            let start = chunkIndex * chunkSize
            let end = min(start + chunkSize, encData.count)
            let slice = encData.subdata(in: start..<end)
            let spec = Self.buildPhotoChunkUploadSpec(
                convId: cleanId,
                fileName: fileName,
                totalChunk: totalChunk,
                chunkId: chunkIndex + 1,
                totalSize: encData.count,
                clientId: cliInt,
                imei: imei,
                isE2EE: true,
                eeType: "HD"
            )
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
                lastChunkData = d
                let pid = JSONLossless.string(d["photoId"])
                if !pid.isEmpty { uploadedPhotoId = pid }
                if !Self.firstUploadURL(in: d, keys: Self.photoUploadURLKeys).isEmpty {
                    uploadDataDict = d
                }
            }
        }
        await EngineLog.shared.write(Self.e2eePhotoUploadShape(step: "main", chunks: totalChunk, data: lastChunkData))

        // Official `getUploadResp` (compact-app-pc @ 3962400) waits for the async photo info when
        // the finished upload carries a `photoId` but no URL: a `photo_success` control
        // (`_processPhotoAsyncSuccessEvent` @ 14564338) delivers it.
        if Self.firstUploadURL(in: uploadDataDict, keys: Self.photoUploadURLKeys).isEmpty, !uploadedPhotoId.isEmpty {
            for _ in 0..<20 where !(await webSocket.isAuthed) {
                try? await Task.sleep(for: .milliseconds(150))
            }
            let asyncURL = await webSocket.isAuthed
                ? (await webSocket.waitForFileDone(fileId: uploadedPhotoId, timeoutSeconds: 30) ?? "")
                : ""
            await EngineLog.shared.write("e2ee photo: async url=\(!asyncURL.isEmpty)")
            if !asyncURL.isEmpty {
                uploadDataDict = ["hdUrl": asyncURL, "normalUrl": asyncURL, "photoId": uploadedPhotoId]
            }
        }

        let rawNormalUrl = JSONLossless.string(uploadDataDict["normalUrl"])
        let rawHdUrl = JSONLossless.string(uploadDataDict["hdUrl"]).isEmpty ? rawNormalUrl : JSONLossless.string(uploadDataDict["hdUrl"])
        let rawRawUrl = JSONLossless.string(uploadDataDict["rawUrl"]).isEmpty ? rawNormalUrl : JSONLossless.string(uploadDataDict["rawUrl"])
        let rawOriUrl = JSONLossless.string(uploadDataDict["oriUrl"]).isEmpty ? rawNormalUrl : JSONLossless.string(uploadDataDict["oriUrl"])
        let serverRawThumbUrl = JSONLossless.string(uploadDataDict["thumbUrl"])
        let photoId = JSONLossless.string(uploadDataDict["photoId"]).isEmpty
            ? uploadedPhotoId : JSONLossless.string(uploadDataDict["photoId"])

        let effectiveNormalUrl = !rawNormalUrl.isEmpty ? rawNormalUrl : (!rawHdUrl.isEmpty ? rawHdUrl : rawRawUrl)
        guard !effectiveNormalUrl.isEmpty else {
            throw ZaloSessionError(
                code: -1,
                message: "Tải ảnh mã hóa lên thất bại.",
                url: "/api/message/photo_original/upload"
            )
        }

        // Encrypt & upload thumbnail separately (`eeType: "normal"`). If thumbnail creation/upload fails,
        // fall back to the encrypted main image URL + key (still E2EE).
        var rawThumbUrl = effectiveNormalUrl
        var thumbSessionB64 = photoSessionB64
        if let thumbJPEG = Self.makeE2EEPhotoThumbnailJPEG(plaintextData),
           let (encThumb, genThumbSession) = try? SecureStream.encryptE2EEFile(thumbJPEG) {
            let thumbCliInt = nextClientId()
            let thumbSpec = Self.buildPhotoChunkUploadSpec(
                convId: cleanId,
                fileName: "thumb.jpg",
                totalChunk: 1,
                chunkId: 1,
                totalSize: encThumb.count,
                clientId: thumbCliInt,
                imei: imei,
                isE2EE: true,
                eeType: "normal"
            )
            if let thumbResp = try? await postMultipart(
                service: thumbSpec.service,
                path: thumbSpec.path,
                queryParams: thumbSpec.queryParams,
                encryptedPayload: thumbSpec.encryptedPayload,
                fieldName: thumbSpec.fieldName,
                fileName: thumbSpec.fileName,
                mimeType: "image/jpeg",
                chunkData: encThumb
            ),
               let td = thumbResp["data"] as? [String: Any] {
                let candidate = Self.firstUploadURL(in: td, keys: ["rawUrl", "oriUrl", "hdUrl", "normalUrl", "thumbUrl"])
                await EngineLog.shared.write(Self.e2eePhotoUploadShape(step: "thumb", chunks: 1, data: td))
                if !candidate.isEmpty {
                    rawThumbUrl = candidate
                    thumbSessionB64 = genThumbSession
                }
            }
        }

        let hdUrlFinal = rawHdUrl.isEmpty ? effectiveNormalUrl : rawHdUrl
        let rawUrlFinal = rawRawUrl.isEmpty ? effectiveNormalUrl : rawRawUrl
        let oriUrlFinal = rawOriUrl.isEmpty ? effectiveNormalUrl : rawOriUrl
        let photoParamsJSON = Self.buildPhotoMsgParamsJSON(
            width: w,
            height: h,
            hdUrl: Self.appendE2EESession(hdUrlFinal, session: photoSessionB64),
            rawUrl: Self.appendE2EESession(rawUrlFinal, session: photoSessionB64),
            rawThumbUrl: serverRawThumbUrl
        )

        let targets = await e2eeManager.encryptPhotoMessage(
            peerUid: cleanId,
            myUid: myUid,
            desc: desc,
            photoParamsJSON: photoParamsJSON,
            thumbSessionB64: thumbSessionB64,
            normalSessionB64: photoSessionB64,
            hdSessionB64: photoSessionB64,
            rawSessionB64: photoSessionB64,
            oriSessionB64: photoSessionB64,
            store: store
        )
        guard !targets.isEmpty else {
            throw ZaloSessionError(
                code: -1,
                message: "Không thể mã hóa ảnh đầu cuối.",
                url: "/api/e2ee/pc/message/photo"
            )
        }

        let senderIid = await e2eeManager.localRegistrationId()
        let listParams: [E2EEListParamEntry] = targets.compactMap { target in
            guard target.ciphers.count >= 7 else { return nil }
            return Self.buildE2EEPhotoListParamEntry(
                toId: target.toId,
                platform: target.platform,
                clientId: cliInt,
                imei: imei,
                registrationId: target.registrationId,
                senderIid: senderIid,
                photoId: photoId,
                width: w,
                height: h,
                hdSize: encData.count,
                rawThumbUrl: rawThumbUrl,
                rawNormalUrl: effectiveNormalUrl,
                rawHdUrl: hdUrlFinal,
                rawRawUrl: rawUrlFinal,
                rawOriUrl: oriUrlFinal,
                cipherDesc: target.ciphers[0],
                cipherParams: target.ciphers[1],
                cipherThumbKey: target.ciphers[2],
                cipherNormalKey: target.ciphers[3],
                cipherHdKey: target.ciphers[4],
                cipherRawKey: target.ciphers[5],
                cipherOriKey: target.ciphers[6],
                ttl: Int(ttl)
            )
        }
        guard !listParams.isEmpty else {
            throw ZaloSessionError(
                code: -1,
                message: "Không thể đóng gói ảnh mã hóa đầu cuối.",
                url: "/api/e2ee/pc/message/photo"
            )
        }

        let sendRes = try await sendE2EEMessageAPI(
            endpoint: "photo",
            threadId: cleanId,
            isGroup: false,
            clientId: cliInt,
            listParams: listParams,
            destType: 3
        )
        let msgId = sendRes.msgId.isEmpty ? cliId : sendRes.msgId
        let localURL = Self.appendE2EESession(hdUrlFinal, session: photoSessionB64)
        return UploadedMediaResult(
            url: localURL,
            msgId: msgId,
            cliMsgId: cliId,
            width: w,
            height: h
        )
    }

    func uploadAndSendPhoto(
        convId: String,
        fileName: String,
        data: Data,
        width: Int,
        height: Int,
        desc: String = "",
        ttl: Int64 = 0
    ) async throws -> UploadedMediaResult {
        let isGroup = ZaloWireParser.isGroupId(convId)
        let cleanId = isGroup ? ZaloWireParser.cleanGroupId(convId) : ZaloWireParser.stripUserPrefix(convId)
        let cliInt = nextClientId()
        let cliId = "\(cliInt)"
        let w = width > 0 ? width : 800
        let h = height > 0 ? height : 600
        let mime = Self.mimeType(forFileName: fileName)
        var uploadDataDict: [String: Any] = [:]

        // A refused chunk ends the chunk upload at once (live 01/12: the earlier `try?` loop POSTed
        // every chunk after a refusal); the single-shot `/api/message/photo` below then sends it.
        try await uploadChunkedMultipartOrFallBack(
            data: data,
            makeSpec: { totalChunk, chunkId in
                Self.buildPhotoChunkUploadSpec(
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
                if !(JSONLossless.string(d["normalUrl"]).isEmpty && JSONLossless.string(d["hdUrl"]).isEmpty && JSONLossless.string(d["oriUrl"]).isEmpty) {
                    uploadDataDict = d
                }
            }
        )

        let normalUrl = JSONLossless.string(uploadDataDict["normalUrl"] ?? uploadDataDict["hdUrl"] ?? uploadDataDict["oriUrl"])
        let hdUrl = JSONLossless.string(uploadDataDict["hdUrl"]).isEmpty ? normalUrl : JSONLossless.string(uploadDataDict["hdUrl"])
        let thumbUrl = JSONLossless.string(uploadDataDict["thumbUrl"]).isEmpty ? normalUrl : JSONLossless.string(uploadDataDict["thumbUrl"])
        let photoId = JSONLossless.string(uploadDataDict["photoId"] ?? uploadDataDict["clientFileId"])

        var sendResp: [String: Any]?
        if !photoId.isEmpty && !normalUrl.isEmpty {
            let pidVal: Any = Int64(photoId) ?? photoId
            var sendPayload: [String: Any] = [
                "photoId": pidVal,
                "clientId": cliInt,
                "desc": desc,
                "width": w,
                "height": h,
                "rawUrl": normalUrl,
                "hdUrl": hdUrl,
                "thumbUrl": thumbUrl,
                "oriUrl": normalUrl,
                "normalUrl": normalUrl,
                "hdSize": data.count,
                "zsource": -1,
                "ttl": ttl,
                "jcp": "{\"convertible\":true}",
                "imei": imei
            ]
            if isGroup {
                sendPayload["grid"] = cleanId
                sendPayload["visibility"] = 0
            } else {
                sendPayload["toid"] = cleanId
            }
            let sendPath = isGroup ? "/api/group/photo_original/send" : "/api/message/photo_original/send"
            sendResp = try? await post(service: "file", path: sendPath, encryptedPayload: sendPayload)
        }

        if sendResp == nil {
            var singleBody: [String: Any] = [
                "clientId": cliInt,
                "desc": desc,
                "width": w,
                "height": h,
                "ttl": ttl,
                "imei": imei
            ]
            if isGroup {
                singleBody["grid"] = cleanId
                singleBody["visibility"] = 0
            } else {
                singleBody["toid"] = cleanId
            }
            let singlePath = isGroup ? "/api/group/sendpt" : "/api/message/photo"
            sendResp = try await postMultipart(
                service: "file",
                path: singlePath,
                queryParams: ["type": isGroup ? "11" : "2"],
                encryptedPayload: singleBody,
                fieldName: "fileContent",
                fileName: fileName,
                mimeType: mime,
                chunkData: data
            )
        }

        let d = sendResp?["data"] as? [String: Any] ?? [:]
        let msgId = Self.extractUploadedMsgId(from: sendResp)
        let finalUrl = hdUrl.isEmpty ? JSONLossless.string(d["hdUrl"] ?? d["normalUrl"] ?? d["url"]) : hdUrl
        return UploadedMediaResult(
            url: finalUrl,
            msgId: msgId.isEmpty ? cliId : msgId,
            cliMsgId: cliId,
            width: w,
            height: h
        )
    }

    // MARK: - Files (ADR-035: the official `asyncfile` chunk upload, run in Rust)

    /// Official default chunk size (`Aoo2 getDefaultChunkSize` @3954684) for callers that have no
    /// core-provided value (video fallback, probe). File sends take the core's server value.
    static let defaultChunkSize: Int64 = 256_000

    /// One upload through `CoreEngine.uploadFileChunked`: Rust reads the file at `fileURL` (and
    /// encrypts it for E2EE), so no file bytes cross FFI. Writes one shape-only `upload:` line.
    /// Chunk size of the one retry after a refused first chunk (`asyncfile/upload` code 112).
    static let retryChunkSize: Int64 = 512_000

    /// `uploadChunkedOnce`, retried once with `retryChunkSize` when the server refuses the upload with
    /// code 112. Live 2026-12-20: every plain upload of more than one 256000-byte chunk (the size
    /// `login_info` gives) got 112 "Lỗi không xác định" on chunk 1; 200000, 255999, 256001, 512000
    /// and 1 MiB chunks all went through. Why 256000 is refused is not known.
    private func uploadChunked(
        fileURL: URL,
        convId: String,
        fileName: String,
        size: Int64,
        clientId: Int64,
        isE2EE: Bool,
        chunkSize: Int64,
        progress: MediaProgress?,
        cancel: MediaCancel,
        webSocket: ZaloWebSocket?
    ) async throws -> ChunkedUploadRecord {
        do {
            return try await uploadChunkedOnce(
                fileURL: fileURL, convId: convId, fileName: fileName, size: size, clientId: clientId,
                isE2EE: isE2EE, chunkSize: chunkSize, progress: progress, cancel: cancel, webSocket: webSocket)
        } catch let e as ZaloSessionError where e.code == 112 && size > chunkSize && chunkSize != Self.retryChunkSize {
            await EngineLog.shared.write("upload: code=112 chunk=\(chunkSize) e2ee=\(isE2EE), retry chunk=\(Self.retryChunkSize)")
            return try await uploadChunkedOnce(
                fileURL: fileURL, convId: convId, fileName: fileName, size: size, clientId: clientId,
                isE2EE: isE2EE, chunkSize: Self.retryChunkSize, progress: progress, cancel: cancel, webSocket: webSocket)
        }
    }

    private func uploadChunkedOnce(
        fileURL: URL,
        convId: String,
        fileName: String,
        size: Int64,
        clientId: Int64,
        isE2EE: Bool,
        chunkSize: Int64,
        progress: MediaProgress?,
        cancel: MediaCancel,
        webSocket: ZaloWebSocket?
    ) async throws -> ChunkedUploadRecord {
        let uploadPath = ZaloWireParser.isGroupId(convId) ? "/api/group/asyncfile/upload" : "/api/message/asyncfile/upload"
        guard let http = coreHttp() else { throw ZaloTransportError.notAuthenticated }
        let started = Date()
        let rec: ChunkedUploadRecord
        do {
            rec = try await http.uploadFileChunked(
                path: fileURL.path,
                convId: convId,
                fileName: fileName,
                // Official `new File([chunk], name)` has no type, so the part goes as octet-stream.
                mimeType: "application/octet-stream",
                size: size,
                clientId: clientId,
                isE2ee: isE2EE,
                chunkSize: chunkSize,
                progress: progress,
                waiter: webSocket.map(WebSocketUploadWaiter.init),
                cancel: cancel
            )
        } catch {
            throw RustCore.mapError(error, path: uploadPath)
        }
        let secs = Int(Date().timeIntervalSince(started))
        await EngineLog.shared.write(
            "upload: file e2ee=\(isE2EE) size_mb=\(size / 1_048_576) chunk=\(chunkSize) parts=\(rec.parts) chunks=\(rec.chunks) retries=\(rec.retries) restarts=\(rec.restarts) replays=\(rec.replays) url_from=\(rec.urlFrom) secs=\(secs)"
        )
        return rec
    }

    private static func isAuthUploadError(_ error: ZaloSessionError) -> Bool {
        error.code == -108 || error.code == -104 || error.code == 401
    }

    /// Plain file send: Rust chunk upload, then `/api/{message,group}/asyncfile/msg`.
    func uploadAndSendFile(
        convId: String,
        fileURL: URL,
        fileName: String,
        size: Int64,
        folder: FolderInfoRecord? = nil,
        clientId: Int64? = nil,
        ttl: Int64 = 0,
        chunkSize: Int64 = ZaloSessionClient.defaultChunkSize,
        progress: MediaProgress? = nil,
        cancel: MediaCancel = MediaCancel(),
        webSocket: ZaloWebSocket? = nil
    ) async throws -> UploadedMediaResult {
        let isGroup = ZaloWireParser.isGroupId(convId)
        let cleanId = isGroup ? ZaloWireParser.cleanGroupId(convId) : ZaloWireParser.stripUserPrefix(convId)
        let cliInt = clientId ?? nextClientId()
        let cliId = "\(cliInt)"
        let ext = URL(fileURLWithPath: fileName).pathExtension.lowercased()

        var fileId = ""
        var fileUrl = ""
        var checksum = ""
        var capturedError: Error?

        do {
            let uploaded = try await uploadChunked(
                fileURL: fileURL,
                convId: convId,
                fileName: fileName,
                size: size,
                clientId: cliInt,
                isE2EE: false,
                chunkSize: chunkSize,
                progress: progress,
                cancel: cancel,
                webSocket: webSocket
            )
            fileId = uploaded.fileId
            fileUrl = uploaded.url
            checksum = uploaded.md5Hex
        } catch let sessionErr as ZaloSessionError {
            if Self.isAuthUploadError(sessionErr) {
                throw sessionErr
            }
            capturedError = sessionErr
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            capturedError = error
        }

        var sendResp: [String: Any]?
        if !fileId.isEmpty && !fileUrl.isEmpty {
            let msgSpec = Self.buildAsyncFileMsgPayload(
                cleanConvId: cleanId,
                isGroup: isGroup,
                fileId: fileId,
                fileUrl: fileUrl,
                fileName: fileName,
                ext: ext,
                fileSize: Int(size),
                checksum: checksum,
                clientId: cliInt,
                imei: imei,
                folder: folder,
                ttl: ttl
            )
            do {
                sendResp = try await post(service: "file", path: msgSpec.path, encryptedPayload: msgSpec.payload)
            } catch let sessionErr as ZaloSessionError {
                if Self.isAuthUploadError(sessionErr) {
                    throw sessionErr
                }
                capturedError = sessionErr
            } catch {
                capturedError = error
            }
        }

        // The old `sharefile_full` fallback answers 405 now and only hid the real error.
        if sendResp == nil {
            throw capturedError ?? ZaloSessionError(code: -1, message: "Tải tệp lên thất bại.", url: "/api/message/asyncfile/upload")
        }

        let d = sendResp?["data"] as? [String: Any] ?? [:]
        let msgId = Self.extractUploadedMsgId(from: sendResp)
        let finalUrl = fileUrl.isEmpty ? JSONLossless.string(d["fileUrl"] ?? d["url"] ?? d["href"]) : fileUrl
        return UploadedMediaResult(
            url: finalUrl,
            msgId: msgId.isEmpty ? cliId : msgId,
            cliMsgId: cliId,
            width: 0,
            height: 0
        )
    }

    /// In-memory bytes (the self-test probe only): written to a temporary file, then sent as above.
    /// Never used for E2EE (no plaintext temporary files there).
    func uploadAndSendFile(
        convId: String,
        fileName: String,
        data: Data,
        clientId: Int64? = nil,
        webSocket: ZaloWebSocket? = nil
    ) async throws -> UploadedMediaResult {
        let tmp = FileManager.default.temporaryDirectory
            .appendingPathComponent("olaz-upload-\(UUID().uuidString)", isDirectory: false)
        try data.write(to: tmp, options: .atomic)
        defer { try? FileManager.default.removeItem(at: tmp) }
        return try await uploadAndSendFile(
            convId: convId,
            fileURL: tmp,
            fileName: fileName,
            size: Int64(data.count),
            clientId: clientId,
            webSocket: webSocket
        )
    }

    /// E2EE 1-1 file send: the file is encrypted while Rust reads it (one LINEAR AES-256-GCM
    /// stream, tag after the last chunk), uploaded with `isE2EE: 1`, then sent as `16005`.
    func uploadAndSendE2EEFile(
        convId: String,
        fileURL: URL,
        fileName: String,
        size: Int64,
        folder: FolderInfoRecord? = nil,
        clientId: Int64? = nil,
        ttl: Int64 = 0,
        chunkSize: Int64 = ZaloSessionClient.defaultChunkSize,
        progress: MediaProgress? = nil,
        cancel: MediaCancel = MediaCancel(),
        e2eeManager: ZaloE2EEManager,
        store: ZaloSQLiteStore?,
        webSocket: ZaloWebSocket
    ) async throws -> UploadedMediaResult {
        guard !ZaloWireParser.isGroupId(convId) else {
            throw ZaloSessionError(code: -1, message: "Chưa hỗ trợ gửi file mã hóa trong nhóm.", url: "/api/e2ee/pc/message/file")
        }
        guard let myUid = account?.userId, !myUid.isEmpty else {
            throw ZaloSessionError(code: -108, message: "Chưa đăng nhập.", url: "/api/e2ee/pc/message/file")
        }
        let ready = await e2eeManager.ensureSessions(
            forPeer: convId,
            myUid: myUid,
            webSocket: webSocket,
            store: store
        )
        guard ready else {
            throw ZaloSessionError(code: -1, message: "Chưa có phiên mã hóa đầu cuối với người nhận.", url: "/api/e2ee/pc/message/file")
        }

        let cliInt = clientId ?? nextClientId()
        let uploaded = try await uploadChunked(
            fileURL: fileURL,
            convId: convId,
            fileName: fileName,
            size: size,
            clientId: cliInt,
            isE2EE: true,
            chunkSize: chunkSize,
            progress: progress,
            cancel: cancel,
            webSocket: webSocket
        )
        guard !uploaded.fileId.isEmpty, !uploaded.url.isEmpty, let token = uploaded.e2eeSession, token.count == 60 else {
            throw ZaloSessionError(code: -1, message: "Không nhận được liên kết tải tệp mã hóa.", url: "/api/message/asyncfile/upload")
        }
        let sessionB64 = token.base64EncodedString()

        let ext = URL(fileURLWithPath: fileName).pathExtension.lowercased()
        let fileMsgParams = Self.buildFileMsgParamsJSON(
            md5Hex: uploaded.md5Hex,
            fileExt: ext,
            fileSize: size,
            folder: folder
        )
        let encryptedDevices = await e2eeManager.encryptFileMessage(
            peerUid: convId,
            myUid: myUid,
            e2eSessionB64: sessionB64,
            fileMsgParamsJSON: fileMsgParams,
            fileName: fileName,
            store: store
        )
        guard !encryptedDevices.isEmpty else {
            throw ZaloSessionError(code: -1, message: "Không thể mã hóa thông tin tệp đầu cuối.", url: "/api/e2ee/pc/message/file")
        }

        let senderIid = await e2eeManager.localRegistrationId()
        let listParams: [E2EEListParamEntry] = encryptedDevices.compactMap { dev in
            guard dev.ciphers.count >= 5 else { return nil }
            return Self.buildE2EEFileListParamEntry(
                toId: dev.toId,
                platform: dev.platform,
                clientId: cliInt,
                imei: imei,
                registrationId: dev.registrationId,
                senderIid: senderIid,
                rawFileUrl: uploaded.url,
                fileId: uploaded.fileId,
                cipherSession: dev.ciphers[0],
                cipherParams: dev.ciphers[2],
                cipherFileName: dev.ciphers[3],
                cipherThumb: dev.ciphers[4],
                ttl: Int(ttl)
            )
        }
        guard !listParams.isEmpty else {
            throw ZaloSessionError(code: -1, message: "Không thể đóng gói tệp mã hóa đầu cuối.", url: "/api/e2ee/pc/message/file")
        }

        let sendResult = try await sendE2EEMessageAPI(
            endpoint: "file",
            threadId: convId,
            isGroup: false,
            clientId: cliInt,
            listParams: listParams
        )
        let sep = uploaded.url.contains("?") ? "&e2esession=" : "?e2esession="
        return UploadedMediaResult(
            url: "\(uploaded.url)\(sep)\(sessionB64)",
            msgId: sendResult.msgId,
            cliMsgId: sendResult.cliMsgId,
            width: 0,
            height: 0
        )
    }
}

/// `file_done` waits for the Rust upload (ADR-035), answered by `ZaloWebSocket` (the core's socket
/// when a core runs).
final class WebSocketUploadWaiter: UploadWaiter, @unchecked Sendable {
    private let webSocket: ZaloWebSocket
    /// The first chunk answer's shape is logged once per process (ADR-035 review #4).
    private static let loggedFirstAnswer = OSAllocatedUnfairLock<Bool>(initialState: false)

    init(_ webSocket: ZaloWebSocket) {
        self.webSocket = webSocket
    }

    func waitFileDone(fileId: String, timeoutSecs: Double) async -> String? {
        await webSocket.waitForFileDone(fileId: fileId, timeoutSeconds: timeoutSecs)
    }

    /// The official client waits for the network after a lost connection (`pushWaitNetwork`);
    /// Olaz takes an authenticated WebSocket as the network being back (review #3).
    func waitNetwork(timeoutSecs: Double) async -> NetworkWaitRecord {
        if await webSocket.isAuthed { return .alreadyUp }
        let deadline = Date().addingTimeInterval(timeoutSecs)
        while Date() < deadline, !Task.isCancelled {
            try? await Task.sleep(for: .seconds(1))
            if await webSocket.isAuthed { return .restored }
        }
        return .timedOut
    }

    func firstAnswer(shape: String) {
        let first = Self.loggedFirstAnswer.withLock { done -> Bool in
            defer { done = true }
            return !done
        }
        guard first else { return }
        Task { @MainActor in EngineLog.shared.write("upload: first answer \(shape)") }
    }
}
