import CryptoKit
import Foundation
import ImageIO
import OlazCore
import UniformTypeIdentifiers

/// Voice / video call signalling for the Swift-kept call host (`CallBridge`, `ZaloCall`): `voice_call /api/voicecall/*`
/// and `/api/znoise`. Every request goes through Rust `CoreHttp`.
extension ZaloSessionClient {
    func sendVoiceCallSignal(
        command: Int,
        params: ZaloJSONBox
    ) async throws -> (response: ZaloJSONBox, activateApp: Bool) {
        guard let spec = ZaloVoiceCallProtocol.buildSignalRequest(
            command: command,
            params: params.dict,
            imei: imei
        ) else {
            return (ZaloJSONBox(["error_code": -1, "error_message": "unsupported_call_command_\(command)"]), false)
        }
        let resp = try await get(
            service: "voice_call",
            path: spec.path,
            encryptedPayload: spec.payload
        )
        return (ZaloJSONBox(resp), spec.activateApp)
    }

    static func parseNoisedCallIdsResponse(
        _ resp: [String: Any],
        requestedFids: [String],
        requestedGids: [String]
    ) -> (friends: [String: String], groups: [String: String]) {
        let d = (resp["data"] as? [String: Any]) ?? resp
        func decodeMap(_ raw: Any?, requested: [String]) -> [String: String] {
            var map: [String: String] = [:]
            if let dict = raw as? [String: Any] {
                for (k, v) in dict {
                    let s = JSONLossless.string(v).trimmingCharacters(in: .whitespacesAndNewlines)
                    if !k.isEmpty, !s.isEmpty, s != "0" {
                        map[k] = s
                    }
                }
            } else if let arr = raw as? [Any] {
                for (idx, item) in arr.enumerated() where idx < requested.count {
                    let reqKey = requested[idx]
                    let s = JSONLossless.string(item).trimmingCharacters(in: .whitespacesAndNewlines)
                    if !reqKey.isEmpty, !s.isEmpty, s != "0" {
                        map[reqKey] = s
                    }
                }
            }
            return map
        }
        return (
            decodeMap(d["fids"], requested: requestedFids),
            decodeMap(d["gids"], requested: requestedGids)
        )
    }

    func resolveNoisedCallIds(fids: [String], gids: [String]) async -> (friends: [String: String], groups: [String: String]) {
        let cleanFids = fids.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        let cleanGids = gids.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        guard !cleanFids.isEmpty || !cleanGids.isEmpty else { return ([:], [:]) }

        let encodedFids: [Any] = cleanFids.map { Int64($0).map { $0 as Any } ?? ($0 as Any) }
        let encodedGids: [Any] = cleanGids.map { Int64($0).map { $0 as Any } ?? ($0 as Any) }

        var postPayload: [String: Any] = [:]
        if !encodedFids.isEmpty { postPayload["fids"] = encodedFids }
        if !encodedGids.isEmpty { postPayload["gids"] = encodedGids }

        if let resp = try? await post(
            service: "znoise",
            path: "/api/znoise",
            encryptedPayload: postPayload
        ) {
            let parsed = Self.parseNoisedCallIdsResponse(resp, requestedFids: cleanFids, requestedGids: cleanGids)
            if !parsed.friends.isEmpty || !parsed.groups.isEmpty {
                return parsed
            }
        }

        let getPayload: [String: Any] = ["fids": cleanFids, "gids": cleanGids]
        if let fallbackResp = try? await get(
            service: "profile",
            path: "/api/znoise",
            encryptedPayload: getPayload
        ) {
            return Self.parseNoisedCallIdsResponse(fallbackResp, requestedFids: cleanFids, requestedGids: cleanGids)
        }
        return ([:], [:])
    }
}

enum ZaloVoiceCallProtocol {
    struct SignalRequestSpec: @unchecked Sendable {
        let path: String
        let payload: [String: Any]
        let activateApp: Bool
    }

    private static func compact(_ pairs: [(String, Any?)]) -> [String: Any] {
        var out: [String: Any] = [:]
        for (k, v) in pairs {
            guard let v, !(v is NSNull) else { continue }
            out[k] = v
        }
        return out
    }

    private static func isTruthyExtendData(_ raw: Any?) -> Bool {
        guard let raw, !(raw is NSNull) else { return false }
        if let s = raw as? String { return !s.isEmpty }
        if let b = raw as? Bool { return b }
        if let d = raw as? [String: Any] { return !d.isEmpty }
        return true
    }

    /// Exact `OU7N.handleSendSignal` + `fBUP` command → endpoint & payload mapping for VNG's `ZaloCall` helper.
    static func buildSignalRequest(command: Int, params n: [String: Any], imei: String) -> SignalRequestSpec? {
        switch command {
        case 401:
            return SignalRequestSpec(
                path: "/api/voicecall/requestcall",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("codec", n["codec"] ?? "[]"),
                    ("typeRequest", n["type"]),
                    ("imei", imei),
                ]),
                activateApp: false
            )
        case 416:
            var pairs: [(String, Any?)] = [
                ("calleeId", n["calleeId"]),
                ("rtcpAddress", n["rtcpAddress"]),
                ("rtpAddress", n["rtpAddress"]),
                ("codec", n["codec"]),
                ("session", n["session"]),
                ("callId", n["callId"]),
                ("imei", imei),
            ]
            if isTruthyExtendData(n["extendData"]) {
                pairs.append(("extendData", n["extendData"]))
                pairs.append(("subCommand", 3))
            }
            return SignalRequestSpec(path: "/api/voicecall/request", payload: compact(pairs), activateApp: false)

        case 407:
            return SignalRequestSpec(
                path: "/api/voicecall/ringring",
                payload: compact([
                    ("callerId", n["callerId"]),
                    ("callId", n["callId"]),
                    ("status", 0),
                    ("imei", imei),
                ]),
                activateApp: false
            )
        case 408:
            return SignalRequestSpec(
                path: "/api/voicecall/answerack",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("status", 0),
                    ("imei", imei),
                ]),
                activateApp: false
            )
        case 402:
            var pairs: [(String, Any?)] = [
                ("callerId", n["callerId"]),
                ("callId", n["callId"]),
                ("status", n["status"]),
                ("codec", n["codec"] ?? ""),
                ("rtcpAddress", n["rtcpAddress"]),
                ("rtpAddress", n["rtpAddress"]),
                ("session_id", n["session"]),
            ]
            if isTruthyExtendData(n["extendData"]) {
                pairs.append(("extendData", n["extendData"]))
                pairs.append(("subCommand", 3))
            }
            return SignalRequestSpec(path: "/api/voicecall/answer", payload: compact(pairs), activateApp: true)

        case 405:
            return SignalRequestSpec(
                path: "/api/voicecall/cancel",
                payload: compact([
                    ("callerId", n["toId"]),
                    ("callId", n["callId"]),
                    ("callType", n["callType"]),
                    ("status", 0),
                    ("imei", imei),
                ]),
                activateApp: false
            )
        case 406:
            return SignalRequestSpec(
                path: "/api/voicecall/logendcall",
                payload: compact([
                    ("call_id", n["callId"]),
                    ("partner_id", n["partnerId"]),
                    ("status", n["status"]),
                    ("logdata", n["data"]),
                    ("duration", n["duration"]),
                    ("role", n["role"]),
                    ("imei", imei),
                ]),
                activateApp: false
            )
        case 409:
            return SignalRequestSpec(
                path: "/api/voicecall/endcall",
                payload: compact([
                    ("uidTo", n["toId"]),
                    ("callId", n["callId"]),
                    ("status", 3),
                    ("imei", imei),
                ]),
                activateApp: false
            )
        case 411:
            return SignalRequestSpec(path: "/api/voicecall/holdreq", payload: compact([("toId", n["toId"])]), activateApp: false)
        case 412:
            return SignalRequestSpec(path: "/api/voicecall/holdresp", payload: compact([("toId", n["toId"])]), activateApp: false)
        case 413:
            return SignalRequestSpec(path: "/api/voicecall/unholdreq", payload: compact([("toId", n["toId"])]), activateApp: false)
        case 414:
            return SignalRequestSpec(path: "/api/voicecall/unholdresp", payload: compact([("toId", n["toId"])]), activateApp: false)

        case 12006:
            return SignalRequestSpec(
                path: "/api/voicecall/conf",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("isOnCam", n["isOnCam"]),
                    ("isOnMic", n["isOnMic"]),
                    ("data", n["data"]),
                ]),
                activateApp: false
            )
        case 12064:
            return SignalRequestSpec(
                path: "/api/voicecall/requestsharescreen",
                payload: compact([
                    ("uidTo", n["uidTo"]),
                    ("callId", n["callId"]),
                    ("status", n["status"]),
                ]),
                activateApp: false
            )
        case 12433:
            return SignalRequestSpec(
                path: "/api/voicecall/group/requestcall",
                payload: compact([
                    ("groupId", n["groupId"]),
                    ("callId", n["callId"]),
                    ("typeRequest", n["typeRequest"]),
                    ("data", n["data"]),
                    ("partners", n["partners"]),
                ]),
                activateApp: false
            )
        case 12434:
            return SignalRequestSpec(
                path: "/api/voicecall/group/request",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("callType", n["callType"]),
                    ("data", n["data"]),
                    ("session", n["session"]),
                    ("partners", n["partners"]),
                    ("groupId", n["groupId"]),
                ]),
                activateApp: false
            )
        case 12435:
            return SignalRequestSpec(
                path: "/api/voicecall/group/adduser",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("callType", n["callType"]),
                    ("hostCall", n["hostCall"]),
                    ("data", n["data"]),
                    ("session", n["session"]),
                    ("partners", n["partners"]),
                ]),
                activateApp: false
            )
        case 12436:
            return SignalRequestSpec(
                path: "/api/voicecall/group/answer",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("callType", n["callType"]),
                    ("hostCall", n["hostCall"]),
                    ("data", n["data"]),
                    ("partners", n["partners"]),
                ]),
                activateApp: true
            )
        case 12437:
            return SignalRequestSpec(
                path: "/api/voicecall/group/cancel",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("callType", n["callType"]),
                    ("hostCall", n["hostCall"]),
                    ("data", n["data"]),
                    ("partners", n["partners"]),
                ]),
                activateApp: false
            )
        case 12438:
            return SignalRequestSpec(
                path: "/api/voicecall/group/endcall",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("callType", n["callType"]),
                    ("hostCall", n["hostCall"]),
                    ("data", n["data"]),
                    ("partners", n["partners"]),
                ]),
                activateApp: false
            )
        case 12439:
            return SignalRequestSpec(
                path: "/api/voicecall/group/ringring",
                payload: compact([
                    ("calleeId", n["calleeId"]),
                    ("callId", n["callId"]),
                    ("callType", n["callType"]),
                    ("hostCall", n["hostCall"]),
                    ("data", n["data"]),
                    ("partners", n["partners"]),
                ]),
                activateApp: false
            )
        case 12445:
            return SignalRequestSpec(
                path: "/api/voicecall/group/state",
                payload: compact([
                    ("callId", n["callId"]),
                    ("hostCall", n["hostCall"]),
                    ("callType", n["callType"]),
                ]),
                activateApp: false
            )
        case 12446:
            return SignalRequestSpec(
                path: "/api/voicecall/group/finish",
                payload: compact([
                    ("callId", n["callId"]),
                    ("callType", n["callType"]),
                    ("data", n["data"]),
                    ("duration", n["duration"]),
                    ("hostCall", n["hostCall"]),
                    ("partners", n["partners"]),
                    ("status", n["status"]),
                    ("joinTime", n["joinTime"]),
                ]),
                activateApp: false
            )
        case 12447:
            return SignalRequestSpec(
                path: "/api/voicecall/group/notify",
                payload: compact([
                    ("callId", n["callId"]),
                    ("hostCall", n["hostCall"]),
                    ("callType", n["callType"]),
                    ("status", n["status"]),
                    ("data", n["data"]),
                ]),
                activateApp: false
            )
        case 12097:
            return SignalRequestSpec(
                path: "/api/voicecall/group/ping",
                payload: compact([
                    ("callId", n["callId"]),
                    ("hostCall", n["hostCall"]),
                    ("userId", n["userId"]),
                    ("callstate", n["callState"]),
                    ("audiostate", n["audioState"]),
                    ("videostate", n["videoState"]),
                    ("params", n["params"]),
                ]),
                activateApp: false
            )
        case 12098:
            return SignalRequestSpec(
                path: "/api/voicecall/group/broadcast",
                payload: compact([
                    ("callId", n["callId"]),
                    ("hostCall", n["hostCall"]),
                    ("userId", n["userId"]),
                    ("callstate", n["callState"]),
                    ("audiostate", n["audioState"]),
                    ("videostate", n["videoState"]),
                    ("params", n["params"]),
                ]),
                activateApp: false
            )
        case 12043:
            return SignalRequestSpec(
                path: "/api/voicecall/group/join",
                payload: compact([
                    ("userId", n["userId"]),
                    ("callId", n["callId"]),
                    ("hostCall", n["hostCall"]),
                    ("status", n["status"]),
                    ("srcJoinCall", n["srcJoinCall"]),
                    ("audiostate", n["audioState"]),
                    ("videostate", n["videoState"]),
                    ("data", n["data"]),
                ]),
                activateApp: false
            )
        case 12044:
            return SignalRequestSpec(
                path: "/api/voicecall/group/sharescreen",
                payload: compact([
                    ("userId", n["userId"]),
                    ("callId", n["callId"]),
                    ("hostCall", n["hostCall"]),
                    ("status", n["status"]),
                    ("audiostate", n["audioState"]),
                    ("videostate", n["videoState"]),
                    ("data", n["data"]),
                ]),
                activateApp: false
            )
        default:
            return nil
        }
    }

    static func buildInitJSON(uid: String, name: String, avatar: String, dataDirectory: URL) -> String {
        let logDir = dataDirectory.appendingPathComponent("logs", isDirectory: true)
        try? FileManager.default.createDirectory(at: logDir, withIntermediateDirectories: true)
        var sys = utsname()
        uname(&sys)
        let release = withUnsafePointer(to: &sys.release) {
            $0.withMemoryRebound(to: CChar.self, capacity: 1) { String(cString: $0) }
        }
        #if arch(arm64)
        let arch = "arm64"
        let cpuDesc = "Apple Silicon;2400"
        #else
        let arch = "x64"
        let cpuDesc = "Intel;2400"
        #endif
        let osInfo = "Darwin_\(release)_darwin_\(arch);\(cpuDesc)"

        let dict: [String: Any] = [
            "type": "update",
            "command": "init",
            "data": [
                "local": [
                    "id": uid,
                    "avatar": avatar,
                    "name": name.isEmpty ? "Người dùng Zalo" : name,
                ],
                "osInfo": osInfo,
                "mainWindowId": uid,
                "logPath": logDir.appendingPathComponent("call.log").path,
                "zrtcLogPath": logDir.appendingPathComponent("zrtc.log").path,
                "dumpPath": logDir.appendingPathComponent("crash.dmp").path,
                "clientVersion": ZaloDomains.zpwVer,
                "language": "vi",
                "timeoutMakeCall2ZRtp": 30_000,
                "enablePreviewDeviceOutgoing": true,
                "enablePreviewDeviceIncall": true,
                "enableUnstableConnecting": true,
                "autoAudioInput": true,
                "autoAudioOutput": true,
                "defaultAudInputDevice": NSNull(),
                "defaultAudOutputDevice": NSNull(),
                "defaultVidDevice": NSNull(),
                "receiveCallWhileNoMicrophoneDetected": true,
                "receiveCallWhileNoSpeakerDetected": true,
            ] as [String: Any],
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: dict),
              let json = String(data: data, encoding: .utf8) else {
            return "{}"
        }
        return json
    }

    static func buildMakeCallJSON(
        partners: [(id: String, name: String, avatar: String)],
        video: Bool,
        groupInfo: (id: String, name: String, avatar: String, maxUsers: Int)? = nil
    ) -> String {
        let partnerList: [[String: Any]] = partners.map { p in
            [
                "id": ZaloWireParser.stripUserPrefix(p.id),
                "avatar": p.avatar,
                "name": p.name.isEmpty ? "Người dùng Zalo" : p.name,
            ]
        }
        let callType: Int = {
            if groupInfo != nil {
                return video ? 6 : 5
            }
            return video ? 3 : 1
        }()
        var dataDict: [String: Any] = [
            "partner": partnerList,
            "type": callType,
        ]
        if let g = groupInfo {
            dataDict["groupInfo"] = [
                "id": ZaloWireParser.cleanGroupId(g.id),
                "name": g.name.isEmpty ? "Nhóm" : g.name,
                "avatar": g.avatar,
                "maxUsers": max(2, g.maxUsers),
            ]
        }
        let root: [String: Any] = [
            "type": "request",
            "command": "makeCall",
            "data": dataDict,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: root),
              let json = String(data: data, encoding: .utf8) else {
            return "{}"
        }
        return json
    }

    static func buildRecvSignalJSON(command: Int, data: Any?) -> String {
        var root: [String: Any] = [
            "type": "recvSignal",
            "command": command,
        ]
        if let data, !(data is NSNull) {
            root["data"] = data
        }
        guard let raw = try? JSONSerialization.data(withJSONObject: root),
              let json = String(data: raw, encoding: .utf8) else {
            return "{}"
        }
        return json
    }

    static func buildControlJSON(voipPayload: [String: Any]) -> String {
        let root: [String: Any] = [
            "type": "control",
            "data": voipPayload,
        ]
        guard let raw = try? JSONSerialization.data(withJSONObject: root),
              let json = String(data: raw, encoding: .utf8) else {
            return "{}"
        }
        return json
    }
}
