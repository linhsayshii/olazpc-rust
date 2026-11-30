import Foundation
import Testing
@testable import Olaz

/// The id / format helpers Swift keeps for synchronous UI use (ADR-033, decision C) answer exactly like their
/// `olaz-wire` twins: both suites read `rust/crates/olaz-wire/tests/golden/helpers.json`
/// (`helpers_golden.rs` on the Rust side).
@Suite struct HelperGoldenTests {
    private static func golden() throws -> [String: Any] {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let url = root.appendingPathComponent("rust/crates/olaz-wire/tests/golden/helpers.json")
        return try #require(JSONLossless.parseObject(try Data(contentsOf: url)))
    }

    private static func rows(_ key: String) throws -> [[String: Any]] {
        try #require(try golden()[key] as? [[String: Any]])
    }

    @Test func idHelpersMatchOlazWire() throws {
        let rows = try Self.rows("ids")
        #expect(rows.count > 30)
        for row in rows {
            let input = JSONLossless.string(row["in"])
            #expect(ZaloWireParser.cleanGroupId(input) == JSONLossless.string(row["clean_group_id"]), "clean_group_id(\(input))")
            #expect(ZaloWireParser.groupConvId(input) == JSONLossless.string(row["group_conv_id"]), "group_conv_id(\(input))")
            #expect(ZaloWireParser.isGroupId(input) == (row["is_group_id"] as? Bool), "is_group_id(\(input))")
            #expect(ZaloWireParser.stripUserPrefix(input) == JSONLossless.string(row["strip_user_prefix"]), "strip_user_prefix(\(input))")
            #expect(ZaloWireParser.normalizeContactUid(input) == JSONLossless.string(row["normalize_contact_uid"]),
                    "normalize_contact_uid(\(input))")
            let sanitized = row["sanitize_profile_uid"].flatMap { $0 is NSNull ? nil : JSONLossless.string($0) }
            #expect(ZaloWireParser.sanitizeProfileUid(input) == sanitized, "sanitize_profile_uid(\(input))")
        }
    }

    @Test func msgTypeAndSignalAndStickerHelpersMatchOlazWire() throws {
        for row in try Self.rows("msg_types") {
            let input = JSONLossless.string(row["in"])
            #expect(ZaloWireParser.normalizedMsgType(input) == JSONLossless.string(row["normalized_msg_type"]), "\(input)")
        }
        for row in try Self.rows("signal") {
            let input = JSONLossless.string(row["in"])
            #expect(ZaloWireParser.isSignalCiphertext(input) == (row["is_signal_ciphertext"] as? Bool), "\(input.prefix(40))")
            #expect(ZaloWireParser.urlHasUndecryptedSignalCipher(input) == (row["url_has_undecrypted_signal_cipher"] as? Bool),
                    "\(input.prefix(40))")
        }
        for row in try Self.rows("sticker_urls") {
            let cate = Int(JSONLossless.int64(row["cate_id"]) ?? -1)
            #expect(ZaloWireParser.stickerCDNURL(cateId: cate, stickerId: JSONLossless.string(row["sticker_id"]))
                    == JSONLossless.string(row["url"]))
        }
    }
}
