import Foundation
import Testing
@testable import Olaz

/// Rows of the legacy WebKit IndexedDB `message` store (`ZaloWebKitMigrator`), decoded as `decodeCloneRecord` returns
/// them, then parsed by `olaz-wire` through `ZaloWireParser.parseWireMessage`.
@Suite struct WebKitMigratorRowTests {
    private static let myUid = "3000101"
    private static let selfConvId = "3000999"

    /// A 1-1 text from a peer, quoting one of our messages and mentioning us.
    private static func textRow(quoteTs: Any = Int64(1_794_999_000_000), mentionLen: Any = Int64(3)) -> [String: Any] {
        [
            "toUid": "3000202",
            "fromUid": "3000202",
            "msgId": "7412345678901234567",
            "cliMsgId": "1795000000123",
            "msgType": Int64(1),
            "sendDttm": Int64(1_795_000_000_000),
            "dName": "An",
            "message": "@Bạn xem lại nhé",
            "quote": [
                "ownerId": "3000101",
                "msg": "Tin cũ",
                "fromD": "Bạn",
                "cliMsgId": Int64(1_794_999_000_111),
                "globalMsgId": "7412345678901230000",
                "ts": quoteTs,
            ] as [String: Any],
            "mentions": [["uid": "3000101", "pos": Int64(0), "len": mentionLen, "type": Int64(0)]] as [[String: Any]],
        ]
    }

    private static func parse(_ obj: [String: Any]) -> ZaloWebKitMigrator.ZdbRowOutcome {
        ZaloWebKitMigrator.parseZdbMessage(obj, myUid: myUid, selfConvId: selfConvId, nameLookup: nil)
    }

    /// The clone decoder returns NaN / ±Infinity as a `Double`; `JSONSerialization` refuses those, so the row used to be
    /// dropped before it reached the parser. They now go in as `null`.
    @Test func nonFiniteNumbersDoNotDropTheRow() throws {
        for bad in [Double.nan, Double.infinity, -Double.infinity] {
            guard case .message(let stored) = Self.parse(Self.textRow(quoteTs: bad, mentionLen: bad)) else {
                Issue.record("row with \(bad) was not parsed")
                continue
            }
            #expect(stored.id == "7412345678901234567")
            #expect(stored.convId == "3000202")
            #expect(stored.text == "@Bạn xem lại nhé")
        }
    }

    private static func lookup(_ uid: String) -> (name: String, avatar: String)? {
        switch ZaloWireParser.stripUserPrefix(uid) {
        case "3000101": return ("Bạn", "")
        case "3000202": return ("An Nguyễn", "https://ava.example/an.jpg")
        default: return nil
        }
    }

    /// The migrator's parse of `obj`, as the stored row and the chat message.
    private static func message(_ obj: [String: Any]) throws -> (ChatMessage, StoredMessage) {
        let row = try #require(ZaloWebKitMigrator.zdbMessageWire(obj, myUid: myUid, selfConvId: selfConvId))
        guard case .message(let m, let s) = ZaloWireParser.parseWireMessage(
            row.wire, myUid: myUid, fallbackConvId: row.convId, isGroupHint: row.isGroup, selfConvId: selfConvId,
            nameLookup: lookup) else {
            Issue.record("not parsed as a message")
            throw CancellationError()
        }
        guard case .message(let stored) = ZaloWebKitMigrator.parseZdbMessage(
            obj, myUid: myUid, selfConvId: selfConvId, nameLookup: lookup) else {
            Issue.record("migrator dropped the row")
            throw CancellationError()
        }
        #expect(stored.id == s.id && stored.kindTag == s.kindTag && stored.text == s.text)
        return (m, s)
    }

    /// Expected values are what the Swift parser returned for the same rows before it was deleted (7214478, ADR-033):
    /// the same rows through olaz-wire gave identical `ChatMessage` / `StoredMessage` values.
    @Test func migratedTextWithQuoteAndMentionParsesLikeTheSwiftParser() throws {
        let (m, s) = try Self.message(Self.textRow())
        #expect(s.id == "7412345678901234567" && s.convId == "3000202" && s.clientId == "1795000000123")
        #expect(s.senderId == "3000202" && s.senderName == "An Nguyễn" && s.senderAvatar == "https://ava.example/an.jpg")
        #expect(!s.isMine && s.kindTag == "text" && s.tsMs == 1_795_000_000_000 && s.text == "@Bạn xem lại nhé")
        #expect(m.kind == .text)
        #expect(m.quote == .init(senderName: "Bạn", text: "Tin cũ", msgId: "7412345678901230000", cliMsgId: "1794999000111"))
        #expect(m.mentions == [Mention(uid: "3000101", pos: 0, len: 3, isAll: false)])
    }

    @Test func otherMigratedKindsParseLikeTheSwiftParser() throws {
        func row(_ to: String, _ from: String, _ id: String, _ type: Int64, _ message: String, origin: String? = nil) -> [String: Any] {
            var r: [String: Any] = ["toUid": to, "fromUid": from, "msgId": id, "cliMsgId": "1795000000900", "msgType": type,
                                    "sendDttm": Int64(1_795_000_100_000), "dName": "An", "message": message]
            if let origin { r["originMsgType"] = origin }
            return r
        }
        let photo = try Self.message(row("g4000001", "", "7412345678901234600", 2,
            #"{"title":"","href":"https://photo-stal.zdn.vn/n.jpg","thumb":"https://photo-stal.zdn.vn/t.jpg","params":"{\"width\":800,\"height\":600,\"hd\":\"https://photo-stal.zdn.vn/hd.jpg\"}"}"#))
        #expect(photo.1.convId == "g4000001" && photo.1.isMine && photo.1.senderName == "Bạn")
        #expect(photo.0.kind == .photo(url: URL(string: "https://photo-stal.zdn.vn/hd.jpg"), width: 800, height: 600))
        #expect(photo.0.fallbackURLs.map(\.absoluteString) == ["https://photo-stal.zdn.vn/n.jpg", "https://photo-stal.zdn.vn/t.jpg"])

        let cloud = try Self.message(row("3000999", "3000101", "7412345678901234700", 1, "ghi chú"))
        #expect(cloud.1.convId == "3000999" && cloud.1.isMine && cloud.1.text == "ghi chú" && cloud.1.kindTag == "text")

        let sticker = try Self.message(row("3000202", "3000202", "7412345678901234800", 4, #"{"id":12345,"catId":678,"type":7}"#))
        #expect(sticker.0.kind == .sticker(url: URL(string: "https://api.zaloapp.com/api/emoticon/sticker/webpc?eid=12345&size=130")))
        #expect(sticker.1.text == "[Sticker]")

        let file = try Self.message(row("3000202", "3000101", "7412345678901234900", 19,
            #"{"title":"bao-cao.pdf","href":"https://f10-zpc.zdn.vn/x/bao-cao.pdf","params":"{\"fileSize\":\"2048\",\"fileExt\":\"pdf\"}"}"#))
        #expect(file.0.kind == .file(name: "bao-cao.pdf", size: 2048, url: URL(string: "https://f10-zpc.zdn.vn/x/bao-cao.pdf")))

        let video = try Self.message(row("g4000001", "3000202", "7412345678901235000", 1,
            #"{"href":"https://video.zdn.vn/v.mp4","thumb":"https://video.zdn.vn/v.jpg","params":"{\"duration\":12000}"}"#,
            origin: "chat.video.msg"))
        #expect(video.0.kind == .video(thumbnail: URL(string: "https://video.zdn.vn/v.jpg"), duration: 12, url: URL(string: "https://video.zdn.vn/v.mp4")))

        let link = try Self.message(row("3000202", "3000202", "7412345678901235100", 6,
            #"{"action":"recommened.link","title":"Bài viết","href":"https://example.com/a","thumb":"https://example.com/a.jpg","description":"mô tả"}"#))
        // `title` is the sender's text; with no `params.mediaTitle` the card is titled with the URL.
        #expect(link.0.kind == .link(title: "https://example.com/a", url: URL(string: "https://example.com/a"),
                                     thumbnail: URL(string: "https://example.com/a.jpg"), description: "mô tả", source: ""))
        #expect(link.1.text == "Bài viết")
    }

    /// A non-finite number reaches `olaz-wire` as `null`: an infinite mention length reads as 0. (The Swift parser
    /// clamped it to 9e15 instead; before this fix the whole row was dropped.)
    @Test func nonFiniteMentionLengthReadsAsZero() throws {
        let (m, _) = try Self.message(Self.textRow(quoteTs: Double.nan, mentionLen: Double.infinity))
        #expect(m.mentions == [Mention(uid: "3000101", pos: 0, len: 0, isAll: false)])
        #expect(m.quote?.msgId == "7412345678901230000")
    }
}
