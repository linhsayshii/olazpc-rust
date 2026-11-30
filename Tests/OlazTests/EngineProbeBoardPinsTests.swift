import Foundation
import os
import Testing
@testable import Olaz

/// The probe's `group_board_pins` / `oneone_board_pins` checks pass only when the board pin list really came back.
@MainActor
@Suite struct EngineProbeBoardPinsTests {
    /// No session, so no request can succeed: the check must fail.
    @Test func failsWithoutASession() async throws {
        let engine = ZaloEngine.isolated()
        defer { try? FileManager.default.removeItem(at: engine.dataDirectory) }
        _ = try #require(await engine.ensureCoreEngine())
        #expect(await EngineProbe.boardPinsOk(engine, convId: "g4000001") == false)
        #expect(await EngineProbe.boardPinsOk(engine, convId: "3000202") == false)
    }

    /// A server error on either board fails the check; a board answer passes it.
    @Test func followsTheServerAnswer() async throws {
        let engine = ZaloEngine.isolated()
        defer { try? FileManager.default.removeItem(at: engine.dataDirectory) }
        let key = Data("0123456789abcdef".utf8)
        let failing = OSAllocatedUnfairLock(initialState: false)
        let server = try FakeZaloServer { req in
            if failing.withLock({ $0 }) { return .json(200, ["error_code": 112, "error_message": "Không có quyền"]) }
            if req.path.hasPrefix("/api/friendboard/list") {
                return .json(200, ["error_code": 0, "data": ["data": [Any](), "version": 3]])
            }
            return .json(200, ["error_code": 0, "data": ["items": [Any](), "boardVersion": 3, "pinLimit": 5]])
        }
        try await server.start()
        defer { server.stop() }
        var account = ZaloLoginAccount()
        account.userId = "3000101"
        await engine.sessionClient.updateCredentials(
            account: account, secretKey: key, zpwSek: "sek.1.2", domains: server.domains(for: ["group_board", "friend_board"]))

        #expect(await EngineProbe.boardPinsOk(engine, convId: "g4000001"))
        #expect(await EngineProbe.boardPinsOk(engine, convId: "3000202"))
        failing.withLock { $0 = true }
        #expect(await EngineProbe.boardPinsOk(engine, convId: "g4000001") == false)
        #expect(await EngineProbe.boardPinsOk(engine, convId: "3000202") == false)
    }
}
