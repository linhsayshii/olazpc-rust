import Foundation
import OlazCore
import Testing
@testable import Olaz

private extension ZaloSessionClient {
    /// The raw `[String: Any]` answers are not Sendable; tests read them through the engine's `ZaloJSONBox`.
    func postBox(service: String, path: String, payload: [String: Any]) async throws -> ZaloJSONBox {
        ZaloJSONBox(try await post(service: service, path: path, encryptedPayload: payload))
    }
}

@Suite(.serialized) struct RustHttpSeamTests {
    private static func tempDir() -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-seam-\(UUID().uuidString)")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    private static func login(_ client: ZaloSessionClient, domains: ZaloDomains? = nil) async {
        await client.updateCredentials(
            account: ZaloLoginAccount(userId: "100", displayName: "An", send2MeId: "999", zpwEnk: "0123456789abcdef", zpwSek: "sek.1.2"),
            secretKey: Data("0123456789abcdef".utf8), zpwSek: "sek.1.2", domains: domains)
    }

    @Test func coreHttpFollowsTheSameGatingAsCoreApi() async throws {
        let dir = Self.tempDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let client = ZaloSessionClient(dataDirectory: dir, useKeychain: false)
        #expect(await client.coreHttp() == nil)   // no account yet
        await Self.login(client)
        #expect(await client.coreHttp() != nil)
    }

    @Test func postThrowsNotAuthenticatedWithoutASession() async {
        let dir = Self.tempDir()
        defer { try? FileManager.default.removeItem(at: dir) }
        let client = ZaloSessionClient(dataDirectory: dir, useKeychain: false)
        await #expect(throws: ZaloTransportError.self) {
            _ = try await client.postBox(service: "profile", path: "/api/x", payload: [:])
        }
    }

    @Test func coreHttpErrorsMapLikeTheSwiftTransport() async throws {
        let session = try CoreSession(computerName: "Mac")
        let http = CoreHttp(session: session)
        let record = HttpRequestRecord(
            method: .post, service: "profile", path: "/api/x", query: [:], headers: [:],
            payloadJson: #"{"a":1}"#, rawEncrypted: nil, decryptResponse: true)
        do {
            _ = try await http.request(request: record)
            Issue.record("expected an error")
        } catch {
            // No session: fails before any network call.
            #expect(RustCore.mapError(error, path: "/api/x") is ZaloTransportError)
        }
        var bad = record
        bad.payloadJson = "[1]"
        do {
            _ = try await http.request(request: bad)
            Issue.record("expected an error")
        } catch {
            guard case ZaloTransportError.invalidJSON = RustCore.mapError(error) else {
                Issue.record("expected invalidJSON, got \(error)")
                return
            }
        }
    }

    @Test func sessionErrorsCarryThePathAndTimeoutsStayTimeouts() {
        let err = RustCore.mapError(CoreError.Session(code: -5, message: "no", isAuth: false), path: "/api/group/create")
        #expect((err as? ZaloSessionError)?.url == "/api/group/create")
        #expect((err as? ZaloSessionError)?.code == -5)
        let timeout = RustCore.mapError(CoreError.Network(kind: .timeout, message: "t"), quietTimeout: true)
        #expect((timeout as? URLError)?.code == .timedOut)
        let board = RustCore.mapError(CoreError.Session(code: 112, message: "", isAuth: false), path: "/api/board/oneone/list")
        #expect((board as? ZaloSessionError)?.code == 112)
    }
}
