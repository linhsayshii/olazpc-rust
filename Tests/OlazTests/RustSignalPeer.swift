import Testing
import Foundation
import OlazCore
@testable import Olaz

/// The other side of a 1-1 E2EE test conversation (U0b, ADR-034): its own Rust `CoreSignal` store,
/// standing in for a phone, another PC or this account's own phone. Test keys only, made fresh.
struct RustSignalPeer {
    let signal: CoreSignal
    /// The account whose PC (Signal device 2) this peer talks to.
    let localUid: String

    /// A new identity that opened a session to `localUid`'s PC from the bundle in that account's saved
    /// `zaloE2EEPCStoreV1` value, using the lowest one-time prekey still there.
    static func make(toward localUid: String, storeJSON: String) async throws -> RustSignalPeer {
        let signal = try await signalInitOrRestore(savedJson: "")
        _ = try await signal.processPrekeyBundle(
            remoteUid: localUid, device: UInt32(ZaloE2EEManager.localDeviceId), bundleJson: try pcBundleJSON(fromStore: storeJSON))
        return RustSignalPeer(signal: signal, localUid: localUid)
    }

    /// The cmd 541 device entry for the PC whose store is `storeJSON`.
    static func pcBundle(fromStore storeJSON: String) throws -> [String: Any] {
        let parsed = try #require(JSONLossless.parseObject(Data(storeJSON.utf8)))
        let spkId = (parsed["signedPreKeyId"] as? Int) ?? 1
        let spk = try #require((parsed["signedPreKeys"] as? [String: Any])?[String(spkId)] as? [String: Any])
        let preKeys = try #require(parsed["preKeys"] as? [String: Any])
        let pkId = try #require(preKeys.keys.compactMap(Int.init).min())
        let pk = try #require(preKeys[String(pkId)] as? [String: Any])
        let identity = try #require(parsed["identity"] as? [String: Any])
        let regId = try #require(parsed["registrationId"])
        return [
            "deviceId": ZaloE2EEManager.localDeviceId,
            "preKey": [
                "iKey": ["id": regId, "key": identity["pubKey"] as Any],
                "signature": spk["signature"] as Any,
                "spKey": ["id": spkId, "key": spk["pubKey"] as Any],
            ],
            "opKey": ["id": pkId, "key": pk["pubKey"] as Any],
        ]
    }

    static func pcBundleJSON(fromStore storeJSON: String) throws -> String {
        String(decoding: try JSONSerialization.data(withJSONObject: try pcBundle(fromStore: storeJSON)), as: UTF8.self)
    }

    /// `type` is 3 (PreKeyWhisperMessage) until the PC answers, then 1.
    func encrypt(_ text: String) async throws -> (cipher: String, type: Int) {
        let r = try await signal.encryptCipher(
            remoteUid: localUid, device: UInt32(ZaloE2EEManager.localDeviceId), plaintext: Data(text.utf8))
        return (r.cipher, Int(r.messageType))
    }

    /// A sticker field as the official client frames it: 4 bytes little endian.
    func encrypt(uint32 value: Int) async throws -> String {
        try await signal.encryptCipher(
            remoteUid: localUid, device: UInt32(ZaloE2EEManager.localDeviceId), plaintext: ZaloE2EEManager.uint32LE(value)
        ).cipher
    }

    func decrypt(_ cipher: String) async throws -> String {
        String(decoding: try await decryptBytes(cipher), as: UTF8.self)
    }

    func decryptUInt32(_ cipher: String) async throws -> Int {
        let bytes = try await decryptBytes(cipher)
        return bytes.prefix(4).enumerated().reduce(0) { $0 | (Int($1.element) << (8 * $1.offset)) }
    }

    private func decryptBytes(_ cipher: String) async throws -> Data {
        try await signal.decryptCipher(
            senderUid: localUid, device: UInt32(ZaloE2EEManager.localDeviceId), cipherB64: cipher)
    }
}
