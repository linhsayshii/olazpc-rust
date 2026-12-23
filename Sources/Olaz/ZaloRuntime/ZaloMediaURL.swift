import CryptoKit
import Foundation

/// Decryption of an E2EE media body, taken from the `e2esession` of its URL; `olaz-media` does the work.
/// * `ctr`: AES-256-CTR, every `blockSize` bytes with a fresh cipher (same key / iv); a trailing partial block is passed
///   through unchanged.
/// * `gcm`: AES-256-GCM over the whole body, authenticated with `tag`.
struct SecureStream: Sendable {
    enum Algorithm: Sendable { case ctr, gcm }
    enum Parsed: Sendable {
        /// Not encrypted.
        case none
        case stream(SecureStream)
        /// Encrypted with an unusable session: the download must fail, not hand out ciphertext.
        case invalid
    }

    let algorithm: Algorithm
    let key: Data
    let iv: Data
    let tag: Data?
    let block: Bool
    let blockSize: Int

    private static func decodeBase64Flexible(_ raw: String) -> Data? {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if s.contains("%"), let decoded = s.removingPercentEncoding {
            s = decoded
        }
        s = s.replacingOccurrences(of: "-", with: "+")
             .replacingOccurrences(of: "_", with: "/")
        let rem = s.count % 4
        if rem > 0 { s += String(repeating: "=", count: 4 - rem) }
        return Data(base64Encoded: s, options: .ignoreUnknownCharacters)
    }

    /// Parses Zalo's client-side `e2esession` base64 key (`_getAesKeyFromBase64` in `pc-dist`):
    /// - 60 bytes (`version != "2"`): AES-256-GCM linear (`key = [0..<32]`, `iv = [32..<44]`, `tag = [44..<60]`)
    /// - 48 bytes (`version == "2"` or video 48-byte session): AES-256-CTR 4096-byte block (`key = [0..<32]`, `iv = [32..<48]`)
    static func parseE2EESession(_ base64: String, version: String? = nil) -> Parsed {
        guard !base64.isEmpty else { return .none }
        guard let raw = decodeBase64Flexible(base64) else { return .invalid }
        if version == "2" || raw.count == 48 {
            guard raw.count == 48 else { return .invalid }
            return .stream(SecureStream(algorithm: .ctr, key: Data(raw[0..<32]), iv: Data(raw[32..<48]), tag: nil,
                                        block: true, blockSize: 4096))
        }
        guard version == nil || version == "" || version == "1", raw.count == 60 else {
            return .invalid
        }
        return .stream(SecureStream(algorithm: .gcm, key: Data(raw[0..<32]), iv: Data(raw[32..<44]), tag: Data(raw[44..<60]),
                                    block: false, blockSize: 4096))
    }

    /// Encrypts plaintext using linear AES-256-GCM and encodes the 60-byte `key(32) + iv(12) + tag(16)` session token as Base64.
    static func encryptE2EEFile(_ plaintext: Data) throws -> (ciphertext: Data, base64Session: String) {
        let key = SymmetricKey(size: .bits256)
        let nonce = AES.GCM.Nonce()
        let sealed = try AES.GCM.seal(plaintext, using: key, nonce: nonce)
        var token = Data(capacity: 60)
        key.withUnsafeBytes { token.append(contentsOf: $0) }
        token.append(contentsOf: nonce)
        token.append(sealed.tag)
        return (Data(sealed.ciphertext), token.base64EncodedString())
    }

}

/// Parses Zalo CDN URLs carrying client-side `?e2esession=...` / `&version=...` / `?jxlstatus=1` metadata
/// (`parseE2eeProtocol`, `removeJxlSignature`, and `transcode` in `pc-dist`).
struct ZaloMediaURL: Sendable {
    let originalURL: URL
    /// Clean HTTPS URL sent over the wire (`jxlstatus` and `e2esession`/`version`/`cloudkeyversion` stripped).
    let networkURL: URL
    /// Stream cipher parsed from `e2esession` (`.none` when unencrypted, `.invalid` when malformed).
    let encryption: SecureStream.Parsed
    /// When `originalURL` is a non-encrypted `/jxl/.../*.jxl` URL, the `/jpg/.../*.jpg` fallback URL.
    let jxlTranscodedURL: URL?

    /// `allowPlainHTTP` keeps `http` (local test servers only); production always upgrades to https.
    static func parse(_ url: URL, allowPlainHTTP: Bool = false) -> ZaloMediaURL? {
        let rawString = url.absoluteString
        guard !rawString.isEmpty else { return nil }

        // Extract query parameters across both `&` and accidental secondary `?` separators (`...jxl?jxlstatus=1?e2esession=...`).
        var params: [String: String] = [:]
        if let firstQ = rawString.firstIndex(of: "?") {
            let afterQ = rawString[rawString.index(after: firstQ)...]
            let tail = afterQ.split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false).first ?? afterQ
            for token in tail.split(whereSeparator: { $0 == "&" || $0 == "?" }) {
                let parts = token.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
                guard let name = parts.first, !name.isEmpty else { continue }
                let value = parts.count > 1 ? String(parts[1]) : ""
                params[String(name)] = value
            }
        }

        let encryption: SecureStream.Parsed
        if let sessionVal = params["e2esession"] {
            if sessionVal.isEmpty {
                encryption = .invalid
            } else {
                encryption = SecureStream.parseE2EESession(sessionVal, version: params["version"])
            }
        } else {
            encryption = .none
        }

        // Strip `?e2esession...` tail if appended directly, and filter client-only query params.
        var baseString = rawString
        if let e2eRange = baseString.range(of: "?e2esession") {
            baseString = String(baseString[..<e2eRange.lowerBound])
        }
        guard var components = URLComponents(string: baseString),
              let scheme = components.scheme?.lowercased(),
              scheme == "https" || scheme == "http",
              components.host?.isEmpty == false else {
            return nil
        }
        if scheme == "http", !allowPlainHTTP { components.scheme = "https" }

        let strippedKeys: Set<String> = ["jxlstatus", "e2esession", "version", "cloudkeyversion"]
        if let existingItems = components.percentEncodedQueryItems {
            let kept = existingItems.filter { !strippedKeys.contains($0.name.lowercased()) }
            components.percentEncodedQueryItems = kept.isEmpty ? nil : kept
        }
        guard let networkURL = components.url else { return nil }

        let jxlTranscodedURL: URL?
        if case .none = encryption,
           networkURL.path.lowercased().hasSuffix(".jxl") || params["jxlstatus"] == "1" {
            var jpgComp = components
            var p = jpgComp.path
            if p.contains("/jxl/") {
                p = p.replacingOccurrences(of: "/jxl/", with: "/jpg/")
            }
            if p.lowercased().hasSuffix(".jxl") {
                p = String(p.dropLast(4)) + ".jpg"
            }
            jpgComp.path = p
            let candidate = jpgComp.url
            jxlTranscodedURL = (candidate != networkURL) ? candidate : nil
        } else {
            jxlTranscodedURL = nil
        }

        return ZaloMediaURL(
            originalURL: url,
            networkURL: networkURL,
            encryption: encryption,
            jxlTranscodedURL: jxlTranscodedURL
        )
    }
}
