import CommonCrypto
import CryptoKit
import Foundation
import Security

struct KeychainSupportError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

/// Opens session secrets older builds sealed with a 32-byte root key kept in the macOS Keychain; today's builds seal with the
/// local vault key (`ZaloSessionClient`). An item is `[0x49][iv16][salt16][ct][hmac32]` with
/// HKDF-SHA256(root, salt, "ZprotocolSecureKDF"), AES-256-CBC and HMAC-SHA256.
struct KeychainCipher: Sendable {
    private static let info = Data("ZprotocolSecureKDF".utf8)

    func decrypt(identifier: String, items: [Data]) throws -> [Data] {
        let root = try rootKey(identifier)
        return try items.map { sealed in
            guard sealed.count >= 65 else { throw KeychainSupportError(message: "Invalid encrypted data length") }
            let bytes = [UInt8](sealed)
            let iv = Data(bytes[1..<17]), salt = Data(bytes[17..<33])
            let ct = Data(bytes[33..<(bytes.count - 32)]), tag = Data(bytes.suffix(32))
            let (enc, mac) = Self.derive(root, salt)
            guard HMAC<SHA256>.isValidAuthenticationCode(tag, authenticating: ct + iv + salt, using: SymmetricKey(data: mac)) else {
                throw KeychainSupportError(message: "Invalid MAC")
            }
            return try AESCBC.crypt(ct, key: enc, iv: iv, encrypt: false)
        }
    }

    private static func derive(_ root: Data, _ salt: Data) -> (Data, Data) {
        let okm = HKDF<SHA256>.deriveKey(inputKeyMaterial: SymmetricKey(data: root), salt: salt, info: info, outputByteCount: 64)
        let bytes = okm.withUnsafeBytes { Data($0) }
        return (bytes.prefix(32), bytes.suffix(32))
    }

    private func rootKey(_ identifier: String) throws -> Data {
        switch Keychain.read(account: "zprotocol.\(identifier.lowercased())") {
        case .found(let existing): return existing
        case .failed(let status): throw KeychainSupportError(message: "Keychain read failed (\(status))")
        case .notFound: throw KeychainSupportError(message: "No secret for \(identifier)")
        }
    }
}

enum Keychain {
    static let service = "app.olaz.secure"
    static let legacyService = "dev.swiftzalo.secure"

    enum Lookup {
        case found(Data)
        case notFound
        case failed(OSStatus)
    }

    static func read(account: String) -> Lookup {
        let current = read(account: account, service: service)
        guard case .notFound = current else { return current }
        let legacy = read(account: account, service: legacyService)
        if case .found(let data) = legacy { try? write(account: account, data: data) }
        return legacy
    }

    private static func read(account: String, service: String) -> Lookup {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
            kSecAttrAccount as String: account, kSecReturnData as String: true,
        ]
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        switch status {
        case errSecSuccess: return (result as? Data).map(Lookup.found) ?? .failed(errSecDecode)
        case errSecItemNotFound: return .notFound
        default: return .failed(status)
        }
    }

    static func write(account: String, data: Data) throws {
        let base: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        SecItemDelete(base as CFDictionary)
        var add = base
        add[kSecValueData as String] = data
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(add as CFDictionary, nil)
        guard status == errSecSuccess else { throw KeychainSupportError(message: "Keychain write failed (\(status))") }
    }

}

enum AESCBC {
    static func crypt(_ input: Data, key: Data, iv: Data, encrypt: Bool) throws -> Data {
        var out = Data(count: input.count + kCCBlockSizeAES128)
        var moved = 0
        let outCount = out.count
        let status = out.withUnsafeMutableBytes { o in
            input.withUnsafeBytes { i in
                key.withUnsafeBytes { k in
                    iv.withUnsafeBytes { v in
                        CCCrypt(CCOperation(encrypt ? kCCEncrypt : kCCDecrypt), CCAlgorithm(kCCAlgorithmAES),
                                CCOptions(kCCOptionPKCS7Padding), k.baseAddress, key.count, v.baseAddress,
                                i.baseAddress, input.count, o.baseAddress, outCount, &moved)
                    }
                }
            }
        }
        guard status == kCCSuccess else { throw KeychainSupportError(message: "bad decrypt") }
        return out.prefix(moved)
    }
}
