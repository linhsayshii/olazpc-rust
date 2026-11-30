import Foundation

/// Sendable wrapper used to pass JSON dictionaries across Swift 6 actor boundaries.
struct ZaloJSONBox: @unchecked Sendable {
    let dict: [String: Any]
    init(_ dict: [String: Any] = [:]) { self.dict = dict }
}

extension ZaloJSONBox {
    /// The values that are JSON objects, by key (e.g. `{uid: profile row}`).
    var objectValues: [String: [String: Any]] { dict.compactMapValues { $0 as? [String: Any] } }
}

/// Sendable wrapper for arrays of JSON dictionaries across actor boundaries.
struct ZaloJSONArrayBox: @unchecked Sendable {
    let array: [[String: Any]]
    init(_ array: [[String: Any]] = []) { self.array = array }
}

enum ParsedWireEvent: Sendable {
    case message(ChatMessage, StoredMessage)
    case reaction(
        convId: String,
        msgId: String,
        cliMsgId: String,
        senderId: String,
        rType: String,
        rIcon: String,
        eventId: String = "",
        reactClientId: String = "",
        tsMs: Int64 = 0,
        seqId: Int64 = 0,
        senderName: String = ""
    )
    case undo(convId: String, msgId: String, cliMsgId: String)
    case delete(convId: String, msgId: String, cliMsgId: String)
    case typing(convId: String, senderId: String, isGroup: Bool)
    case ignore
}

enum ZaloWireParser {

    // MARK: - Conversation ID Normalization

    static func cleanGroupId(_ raw: String) -> String {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if s.hasPrefix("group_") {
            s = String(s.dropFirst(6))
        } else if (s.hasPrefix("g") || s.hasPrefix("G")), s.dropFirst().allSatisfy({ $0.isASCII && $0.isNumber }) {
            s = String(s.dropFirst())
        }
        return s
    }

    static func groupConvId(_ raw: String) -> String {
        let clean = cleanGroupId(raw)
        return (clean.isEmpty || clean == "0") ? "" : "g\(clean)"
    }

    static func isGroupId(_ id: String) -> Bool {
        if id.hasPrefix("group_") {
            let rest = id.dropFirst(6)
            return !rest.isEmpty && rest != "0"
        }
        return id.hasPrefix("g") && id.count > 1 && id != "g0" && id.dropFirst().allSatisfy { $0.isASCII && $0.isNumber }
    }

    static func stripUserPrefix(_ id: String) -> String {
        id.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Strips a leading `"u"` prefix from numeric user IDs (1...24 ASCII digits, not all `"0"`),
    /// without touching `"_<digits>"` suffixes (`user-decisions` item 6.1).
    static func normalizeContactUid(_ raw: String) -> String {
        let s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if s.hasPrefix("u") {
            let rest = s.dropFirst()
            if (1...24).contains(rest.count),
               rest.allSatisfy({ $0.isASCII && $0.isNumber }),
               !rest.allSatisfy({ $0 == "0" }) {
                return String(rest)
            }
        }
        return s
    }

    /// A person's name from a friend / profile row, as the official `getDName` falls back after the alias: `zaloName`
    /// first. `displayName` on friend rows can carry the name from the phone's contacts, which the official PC does not show.
    static func preferredName(_ row: [String: Any]) -> String {
        for key in ["zaloName", "zalo_name", "displayName", "display_name", "dName", "name"] {
            let value = JSONLossless.string(row[key]).trimmingCharacters(in: .whitespacesAndNewlines)
            if !value.isEmpty { return value }
        }
        return ""
    }

    static func sanitizeProfileUid(_ raw: String) -> String? {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !s.isEmpty else { return nil }
        if let underscoreIdx = s.firstIndex(of: "_") {
            let suffix = s[s.index(after: underscoreIdx)...]
            guard !suffix.isEmpty, suffix.allSatisfy({ $0.isASCII && $0.isNumber }) else {
                return nil
            }
            s = String(s[..<underscoreIdx])
        }
        if s.hasPrefix("u") {
            let rest = s.dropFirst()
            if !rest.isEmpty && rest.allSatisfy({ $0.isASCII && $0.isNumber }) {
                s = String(rest)
            }
        }
        guard !s.isEmpty, s != "0", !s.allSatisfy({ $0 == "0" }),
              (1...24).contains(s.count),
              s.allSatisfy({ $0.isASCII && $0.isNumber }) else {
            return nil
        }
        return s
    }

    // MARK: - Reactions

    static func reactionSpec(forEmoji emoji: String) -> (rIcon: String, rType: Int) {
        let normalized = emoji
            .replacingOccurrences(of: "\u{FE0F}", with: "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        switch normalized {
        case "👍", "/-strong": return ("/-strong", 3)
        case "❤", "/-heart": return ("/-heart", 5)
        case "😆", ":>": return (":>", 0)
        case "😮", ":o": return (":o", 32)
        case "😢", ":-((" , ":-(": return (":-((" , 2)
        case "😡", "😠", ":-h": return (":-h", 20)
        default: return ("/-strong", 3)
        }
    }

    static func reactionIcon(rType: String, rIcon: String = "") -> ReactionIcon? {
        let t = rType.trimmingCharacters(in: .whitespacesAndNewlines)
        let k = rIcon.trimmingCharacters(in: .whitespacesAndNewlines)
        if let numericType = Int(t), numericType < 0 {
            return nil
        }
        switch (t, k) {
        case ("3", _), (_, "/-strong"):
            return ReactionIcon(type: "3", key: "/-strong", emoji: "👍")
        case ("5", _), (_, "/-heart"):
            return ReactionIcon(type: "5", key: "/-heart", emoji: "❤️")
        case ("0", _), (_, ":>"):
            return ReactionIcon(type: "0", key: ":>", emoji: "😆")
        case ("32", _), (_, ":o"):
            return ReactionIcon(type: "32", key: ":o", emoji: "😮")
        case ("2", _), (_, ":-(("), (_, ":-("):
            return ReactionIcon(type: "2", key: ":-((" , emoji: "😢")
        case ("20", _), (_, ":-h"):
            return ReactionIcon(type: "20", key: ":-h", emoji: "😡")
        default:
            guard !k.isEmpty else { return nil }
            let fallbackType = t.isEmpty ? k : t
            return ReactionIcon(type: fallbackType, key: k, emoji: k)
        }
    }

    static func reactionClientMsgType(for kind: ChatMessage.Kind) -> Int {
        switch kind {
        case .text: return 1
        case .voice: return 31
        case .photo: return 32
        case .sticker: return 36
        case .link, .contactCard: return 38
        case .location: return 43
        case .video: return 44
        case .file: return 46
        case .gif: return 49
        default: return 1
        }
    }

    // MARK: - Wire Message Parsing

    static func stickerCDNURL(cateId: Int, stickerId: String) -> String {
        let sidStr = stickerId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !sidStr.isEmpty else { return "" }
        if cateId == 0, let sid = Int(sidStr), (1...30).contains(sid) {
            return "https://stc-chat.zdn.vn/images/stickers/default/thumb/\(sid).png"
        }
        return "https://api.zaloapp.com/api/emoticon/sticker/webpc?eid=\(sidStr)&size=130"
    }

    static func normalizedMsgType(_ rawType: String) -> String {
        switch rawType.trimmingCharacters(in: .whitespacesAndNewlines) {
        case "1": return "webchat"
        case "2": return "chat.photo"
        case "3": return "chat.voice"
        case "4": return "chat.video.msg"
        case "5": return "chat.sticker"
        case "19": return "share.file"
        case "24": return "chat.location.new"
        case "31": return "chat.undo"
        default: return rawType
        }
    }

    static func zdbMsgType(for code: Int) -> String {
        switch code {
        case 1: return "webchat"
        case 2, 11, 12: return "chat.photo"
        case 3: return "chat.voice"
        case 4: return "chat.sticker"
        case 5: return "chat.doodle"
        case 6: return "chat.recommended"
        case 7: return "chat.gif"
        case 17: return "chat.location.new"
        case 18: return "chat.video.msg"
        case 19, 23: return "share.file"
        case 20, 25: return "chat.ecard"
        case 21: return "chat.list.action"
        case 26: return "group.poll"
        case 52: return "chat.webcontent"
        case 53: return "chat.webcontent.v2"
        case 2511, -4: return "group.event"
        default: return "webchat"
        }
    }

    static func previewLabel(for kindTag: String, text: String) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { return trimmed }
        switch kindTag {
        case "photo": return "[Hình ảnh]"
        case "video": return "[Video]"
        case "sticker": return "[Sticker]"
        case "gif": return "[GIF]"
        case "voice": return "[Tin nhắn thoại]"
        case "file": return "[Tệp đính kèm]"
        case "location": return "[Vị trí]"
        case "contactCard": return "[Danh thiếp]"
        case "call": return "Cuộc gọi thoại"
        case "poll": return "[Bình chọn]"
        case "ecard": return "[Thiệp]"
        case "recalled": return "Tin nhắn đã được thu hồi"
        default: return "[Tin nhắn]"
        }
    }

    // MARK: - Signal E2EE Ciphertext Detection

    /// Returns `true` when `raw` is a Zalo Signal v3 wire ciphertext (`[0x01..0x03, 0x33, <protobuf tag>, ...]`, e.g. `AzM...` / `AjM...`).
    static func isSignalCiphertext(_ raw: String) -> Bool {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= 52, trimmed.count <= 16_384 else { return false }
        guard !trimmed.contains(where: { $0.isWhitespace }) else { return false }
        let candidate = trimmed.removingPercentEncoding ?? trimmed
        guard let bytes = Data(base64Encoded: candidate), bytes.count >= 40 else { return false }
        let msgType = bytes[0]
        let version = bytes[1]
        let firstProtoTag = bytes[2]
        guard (msgType == 1 || msgType == 2 || msgType == 3), version == 0x33 else {
            return false
        }
        let validTags: Set<UInt8> = [0x08, 0x0A, 0x10, 0x12, 0x18, 0x22, 0x28, 0x30]
        return validTags.contains(firstProtoTag)
    }

    /// Returns `true` when a sticker or CDN URL still carries an un-decrypted Signal ciphertext in `eid` or `e2esession`.
    static func urlHasUndecryptedSignalCipher(_ rawURL: String) -> Bool {
        let trimmed = rawURL.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return false }
        if let comps = URLComponents(string: trimmed), let items = comps.queryItems {
            for item in items where item.name == "eid" || item.name == "e2esession" {
                if let val = item.value, isSignalCiphertext(val) {
                    return true
                }
            }
        }
        for marker in ["eid=AzM", "eid=AjM", "e2esession=AzM", "e2esession=AjM"] {
            if trimmed.contains(marker) { return true }
        }
        return false
    }

    // MARK: - Canonical StoredMessage <-> ChatMessage Round-Trip

    static func decodeStoredMessage(_ stored: StoredMessage) -> ChatMessage? {
        guard let dict = (try? JSONSerialization.jsonObject(with: stored.rawJSONData)) as? [String: Any],
              var msg = ChatMessage(json: dict, fallbackConversation: stored.convId) else {
            return nil
        }
        if msg.clientId.isEmpty && !stored.clientId.isEmpty {
            msg.clientId = stored.clientId
        }
        return msg
    }

    static func encodeChatMessage(_ msg: ChatMessage, clientId: String = "") -> StoredMessage? {
        let effectiveClientId = clientId.isEmpty ? msg.clientId : clientId
        var (kindDict, kindTag) = serializeKind(msg.kind)
        if !msg.fallbackURLs.isEmpty {
            kindDict["fallbacks"] = msg.fallbackURLs.map(\.absoluteString)
        }
        let reactionsArr: [[String: Any]] = msg.reactions.map { r in
            var dict: [String: Any] = [
                "type": r.icon.type,
                "key": r.icon.key,
                "emoji": r.icon.emoji,
                "image": r.icon.image,
                "count": r.count,
                "includesMe": r.includesMe,
                "names": r.names,
                "people": r.people
            ]
            if !r.userCounts.isEmpty {
                dict["userCounts"] = r.userCounts
            }
            return dict
        }
        let mentionsArr: [[String: Any]] = msg.mentions.map { m in
            ["uid": m.uid, "pos": m.pos, "len": m.len, "isAll": m.isAll]
        }
        let buttonsArr: [[String: Any]] = msg.cardButtons.map { b in
            ["ref": b.ref, "label": b.label, "enabled": b.enabled, "help": b.help]
        }
        let menuDict: [String: Any] = [
            "forward": msg.menu.forward == .available ? "ok" : (msg.menu.forward == .blocked ? "blocked" : ""),
            "recall": msg.menu.recall,
            "delete": msg.menu.delete?.rawValue ?? "",
            "pin": msg.menu.pin,
            "star": msg.menu.star?.rawValue ?? "",
            "starred": msg.menu.starred,
            "pinned": msg.menu.pinned,
            "protected": msg.menu.isProtected
        ]
        var canonical: [String: Any] = [
            "id": msg.id,
            "clientId": effectiveClientId,
            "conversationId": msg.conversationId,
            "senderId": msg.senderId,
            "senderName": msg.senderName,
            "senderAvatar": msg.senderAvatar?.absoluteString ?? "",
            "isMine": msg.isMine,
            "kind": kindDict,
            "text": msg.text,
            "date": Int64((msg.date.timeIntervalSince1970 * 1000).rounded()),
            "status": msg.status.rawValue,
            "reactions": reactionsArr,
            "isE2EE": msg.isE2EE,
            "mentions": mentionsArr,
            "buttons": buttonsArr,
            "stickers": msg.suggestsStickers,
            "menu": menuDict
        ]
        if !msg.textStyles.isEmpty { canonical["styles"] = msg.textStyles.map(\.json) }
        if msg.ttlMs > 0 { canonical["ttl"] = msg.ttlMs }
        if msg.urgency > 0 { canonical["urgency"] = msg.urgency }
        if let quote = msg.quote {
            var q: [String: Any] = ["senderName": quote.senderName, "text": quote.text]
            if !quote.msgId.isEmpty { q["msgId"] = quote.msgId }
            if !quote.cliMsgId.isEmpty { q["cliMsgId"] = quote.cliMsgId }
            canonical["quote"] = q
        }
        guard let data = try? JSONSerialization.data(withJSONObject: canonical, options: []) else { return nil }
        return StoredMessage(
            id: msg.id,
            convId: msg.conversationId,
            clientId: effectiveClientId,
            senderId: msg.senderId,
            senderName: msg.senderName,
            senderAvatar: msg.senderAvatar?.absoluteString ?? "",
            isMine: msg.isMine,
            text: msg.text,
            kindTag: kindTag,
            tsMs: Int64((msg.date.timeIntervalSince1970 * 1000).rounded()),
            status: msg.status.rawValue,
            rawJSONData: data
        )
    }

    static func serializeKind(_ kind: ChatMessage.Kind) -> ([String: Any], String) {
        switch kind {
        case .text:
            return (["type": "text"], "text")
        case .photo(let url, let w, let h):
            return (["type": "photo", "url": url?.absoluteString ?? "", "width": w, "height": h], "photo")
        case .sticker(let url):
            return (["type": "sticker", "url": url?.absoluteString ?? ""], "sticker")
        case .gif(let url):
            return (["type": "gif", "url": url?.absoluteString ?? ""], "gif")
        case .video(let thumb, let duration, let url):
            return (["type": "video", "thumbnail": thumb?.absoluteString ?? "", "duration": duration, "url": url?.absoluteString ?? ""], "video")
        case .voice(let url, let duration):
            return (["type": "voice", "url": url?.absoluteString ?? "", "duration": duration], "voice")
        case .file(let name, let size, let url):
            return (["type": "file", "name": name, "size": size, "url": url?.absoluteString ?? ""], "file")
        case .link(let title, let url, let thumb, let desc, let src):
            return ([
                "type": "link", "title": title, "url": url?.absoluteString ?? "",
                "thumbnail": thumb?.absoluteString ?? "", "description": desc, "source": src
            ], "link")
        case .contactCard(let c):
            return ([
                "type": "contactCard", "name": c.name, "uid": c.uid,
                "avatar": c.avatar?.absoluteString ?? "", "phone": c.phone,
                "qr": c.qr?.absoluteString ?? "", "oaLink": c.oaLink, "isOA": c.isOfficialAccount
            ], "contactCard")
        case .location(let info):
            return ([
                "type": "location", "title": info.title, "address": info.address,
                "hasCoordinates": info.coordinate != nil,
                "latitude": info.coordinate?.latitude ?? 0,
                "longitude": info.coordinate?.longitude ?? 0,
                "thumbnail": info.thumbnail?.absoluteString ?? ""
            ], "location")
        case .call(let video, let missed, let duration, let title, let detail):
            return (["type": "call", "video": video, "missed": missed, "duration": duration, "title": title, "detail": detail], "call")
        case .ecard(let card):
            return ([
                "type": "ecard", "style": card.style.rawValue,
                "image": card.image?.absoluteString ?? "", "thumb": card.thumb?.absoluteString ?? "",
                "title": card.title, "description": card.description,
                "actions": card.actions, "avatars": card.avatars.map(\.absoluteString),
                "reminderTitle": card.reminderTitle,
                "reminderStart": card.reminderStart.map { Int64($0.timeIntervalSince1970 * 1000) } ?? 0,
                "reminderRepeat": card.reminderRepeat
            ], "ecard")
        case .oaMessage(let parts):
            let rows: [[String: Any]] = parts.map { p in
                ["header": p.isHeader, "title": p.title, "description": p.description,
                 "thumb": p.thumb?.absoluteString ?? "", "url": p.url?.absoluteString ?? "", "help": p.help]
            }
            return (["type": "oaMessage", "parts": rows], "oaMessage")
        case .poll(let poll):
            return ([
                "type": "poll", "question": poll.question, "header": poll.header,
                "anonymous": poll.anonymous, "pollId": poll.pollId, "conversationId": poll.conversationId
            ], "poll")
        case .stickerSet(let title, let thumb):
            return (["type": "stickerSet", "title": title, "thumb": thumb?.absoluteString ?? ""], "stickerSet")
        case .zinstant(let title, let text, let thumb):
            return (["type": "zinstant", "title": title, "text": text, "thumb": thumb?.absoluteString ?? ""], "zinstant")
        case .notice(let symbol, let text):
            return (["type": "notice", "symbol": symbol, "text": text], "notice")
        case .placeholder(let symbol, let text):
            return (["type": "placeholder", "symbol": symbol, "text": text], "placeholder")
        case .system:
            return (["type": "system"], "system")
        case .recalled:
            return (["type": "recalled"], "recalled")
        case .unsupported(let rawType):
            return (["type": "unsupported", "rawType": rawType], "unsupported")
        }
    }

    static func normalizeTimestampMs(_ value: Any?) -> Int64 {
        guard let raw = JSONLossless.int64(value), raw > 0 else {
            return Int64(Date().timeIntervalSince1970 * 1000)
        }
        if raw < 10_000_000_000 { return raw * 1000 }
        return raw
    }

    // MARK: - Profiles & Batch Envelope Extraction

    static func extractBatchEvents(
        _ root: Any,
        myUid: String,
        selfConvId: String? = nil,
        defaultCmd: UInt16 = 0,
        fallbackConvId: String? = nil,
        isGroupHint: Bool? = nil,
        nameLookup: ((String) -> (name: String, avatar: String)?)? = nil
    ) -> [ParsedWireEvent] {
        rustExtractBatchEvents(
            root, myUid: myUid, selfConvId: selfConvId, defaultCmd: defaultCmd,
            fallbackConvId: fallbackConvId, isGroupHint: isGroupHint, nameLookup: nameLookup
        ) ?? []
    }
}
