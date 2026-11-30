import Foundation
import os
import Testing
@testable import Olaz

/// 64-bit ids in an E2EE `listParams` entry (a quoted message id, a photo or file id) go on the wire as JSON numbers,
/// exactly like the official client: the entry built by `olaz-api` reaches the request as the same JSON text.
@Suite struct E2EEListParamWireTests {
    @Test func bigIdsStayNumbersInTheSentListParams() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-bigids-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let key = Data("0123456789abcdef".utf8)
        let captured = OSAllocatedUnfairLock<String?>(initialState: nil)
        let server = try FakeZaloServer { req in
            let listParams = req.decodeEncryptedParams(key: key)?["listParams"] as? String
            captured.withLock { $0 = listParams }
            return .json(200, ["error_code": 0, "data": ["msgId": "8800112233"]])
        }
        try await server.start()
        defer { server.stop() }
        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        var account = ZaloLoginAccount()
        account.userId = "100"
        await client.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: server.domains(for: ["chat_e2e"]))

        let entry = try #require(ZaloSessionClient.buildE2EEListParamEntry(
            toId: "222", platform: 0, clientId: 1_795_000_000_123, imei: "IMEI_TEST", registrationId: 3001, senderIid: 9002,
            extraFields: [
                "message": "AzM_CIPHER",
                "qmsgId": Int64(7_412_345_678_901_234_567),
                "qcliMsgId": Int64(1_795_000_000_999),
                "photoId": Int64(123_456_789_012_345_678),
            ]))
        _ = try await client.sendE2EEMessageAPI(
            endpoint: "quote", threadId: "222", isGroup: false, clientId: 1_795_000_000_123, listParams: [entry])

        let raw = try #require(captured.withLock { $0 })
        #expect(raw.contains(#""qmsgId":7412345678901234567"#))
        #expect(raw.contains(#""photoId":123456789012345678"#))
        #expect(raw.contains(#""clientId":1795000000123"#))
        #expect(!raw.contains(#""qmsgId":""#))
        #expect(!raw.contains(#""photoId":""#))
        // The text sent is the entry text the core built, byte for byte.
        #expect(raw == "[\(entry.json)]")
    }

    /// A server error on an E2EE send names the request path, like every other call (`RustCore.mapError(path:)`).
    @Test func serverErrorCarriesTheRequestPath() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-e2ee-err-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let key = Data("0123456789abcdef".utf8)
        let server = try FakeZaloServer { _ in .json(200, ["error_code": 114, "error_message": "Tham số không hợp lệ"]) }
        try await server.start()
        defer { server.stop() }
        let client = ZaloSessionClient(dataDirectory: root, useKeychain: false)
        var account = ZaloLoginAccount()
        account.userId = "100"
        await client.updateCredentials(account: account, secretKey: key, zpwSek: "sek.1.2", domains: server.domains(for: ["chat_e2e"]))
        let entry = try #require(ZaloSessionClient.buildE2EEListParamEntry(
            toId: "222", platform: 0, clientId: 1_795_000_000_124, imei: "IMEI_TEST", registrationId: 3001, senderIid: 9002,
            extraFields: ["message": "AzM_CIPHER"]))

        let error = await #expect(throws: ZaloSessionError.self) {
            _ = try await client.sendE2EEMessageAPI(
                endpoint: "sms", threadId: "222", isGroup: false, clientId: 1_795_000_000_124, listParams: [entry])
        }
        #expect(error?.code == 114)
        #expect(error?.url == "/api/e2ee/pc/message/sms")
    }
}
