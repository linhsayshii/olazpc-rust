import CryptoKit
import Foundation

/// "Sao lưu tin nhắn từ máy tính" (official Zalo PC 26.11 backup-msg, PC → mobile restore): the backup file format.
///
/// The official shared-worker `BackupWorker` reads each conversation (one partition, at most 5000 messages a block),
/// maps the messages to the cross-platform Sync2 shape (`transform2CrossData`), serializes a `proto.Sync2.Message.SyncChunk`,
/// compresses it with zstd, encrypts it with the `libzproto_backup_wasm` session and appends `u32 LE length + block`
/// to a single file (`writeSync2BackupData`). See REVERSE-ENGINEERING-NOTES.md §4.
enum ZaloPCBackup {
    /// Official `BackupWorker` message block size (`createMessageBackupWorker`, 5e3).
    static let messagesPerBlock = 5000
    /// Official `backup_msg` remote-config defaults (compact-app-pc `b`): 3 MiB chunks, no size cap.
    static let chunkSize = 3_145_728
    static let cryptoVersion = 1
    static let dbFormatVersion = 1
    /// Official `getBackupPcMobileDomain()` fallback; the service map key is `backuppcmobile`.
    static let defaultDomain = "https://bkpc2mb.zaloapp.com"
    static let serviceKey = "backuppcmobile"

    /// `proto.Sync2.Message` enums (shared-worker `Ai`, `PlatformType`).
    enum MsgType: Int {
        case text = 0, photo = 3, voice = 6, sticker = 10, contact = 12, location = 18, video = 19, file = 22, gif = 23
    }
    static let platformPC = 3

    struct Attach: Equatable, Sendable {
        var type: String?
        var action: String?
        var params: String?
        var title: String?
        var href: String?
        var thumb: String?
        var description: String?
        var catId: Int32?
        var id: Int32?
        var childNumber: Int32?
    }

    struct MentionItem: Equatable, Sendable {
        var uid: String
        var pos: Int32
        var len: Int32
        var type: Int32
    }

    struct QuoteItem: Equatable, Sendable {
        var ownerId: String
        var ts: Int64
        var fromD: String
        var cliMsgId: UInt64
        var globalMsgId: String
        var msg: String
        var cliMsgType: Int32
    }

    struct Message: Equatable, Sendable {
        var senderId: String
        var clientId: UInt64
        var msgStatus: Int32
        var msgType: Int32
        var timestamp: UInt64
        var globalId: String
        var content: String
        var attaches: [Attach] = []
        var mentions: [MentionItem] = []
        var quote: QuoteItem?
        var ttl: UInt64?
    }

    // MARK: Transform (official `un` + noise apply `kn`)

    /// Global noised ids the transform needs: the sender, mentions, quote owner and contact cards.
    struct IdMap: Sendable {
        var myUid: String
        var myGlobalId: String
        /// PC uid → global noised id.
        var users: [String: String]

        func global(_ uid: String) -> String? {
            let clean = ZaloWireParser.stripUserPrefix(uid)
            if clean == "-1" { return "-1" }
            if clean.isEmpty || clean == "0" || clean == myUid { return myGlobalId.isEmpty ? nil : myGlobalId }
            return users[clean]
        }
    }

    /// The uids a message refers to, for one batched `/api/gid/encrypt` lookup.
    static func referencedUids(_ m: ChatMessage, quotedSender: (ChatMessage.Quote) -> String?) -> [String] {
        var out = [m.senderId]
        out += m.mentions.filter { !$0.isAll }.map(\.uid)
        if let q = m.quote, let owner = quotedSender(q) { out.append(owner) }
        if case .contactCard(let card) = m.kind, !card.uid.isEmpty { out.append(card.uid) }
        return out
    }

    /// `ChatMessage` → Sync2 message, or nil for what the backup leaves out: pending / failed / end-to-end encrypted
    /// messages, info lines and cards Olaz keeps only as display text, and messages whose sender has no global id
    /// (the official transform drops those too, `InvalidSenderIdError`).
    static func crossMessage(
        _ m: ChatMessage,
        ids: IdMap,
        quotedSender: (ChatMessage.Quote) -> String?
    ) -> Message? {
        guard m.status != .sending, m.status != .failed, !m.isE2EE,
              let globalId = UInt64(m.id), globalId > 0,
              let sender = ids.global(m.isMine ? ids.myUid : m.senderId),
              let (type, content, attach) = kindPayload(m, ids: ids) else { return nil }
        var out = Message(
            senderId: sender,
            clientId: UInt64(m.clientId) ?? 0,
            // Official `Li`: PC status 1 (sent) → 3; a received message keeps the "received" state.
            msgStatus: m.isMine ? 3 : 4,
            msgType: Int32(type.rawValue),
            timestamp: UInt64(max(0, (m.date.timeIntervalSince1970 * 1000).rounded())),
            globalId: String(globalId),
            content: content,
            attaches: attach.map { [$0] } ?? []
        )
        out.mentions = m.mentions.compactMap { mention in
            if mention.isAll { return MentionItem(uid: "-1", pos: Int32(clamping: mention.pos), len: Int32(clamping: mention.len), type: 1) }
            guard let uid = ids.global(mention.uid) else { return nil }
            return MentionItem(uid: uid, pos: Int32(clamping: mention.pos), len: Int32(clamping: mention.len), type: 0)
        }
        if let q = m.quote, let ownerUid = quotedSender(q), let owner = ids.global(ownerUid) {
            out.quote = QuoteItem(
                ownerId: owner, ts: 0, fromD: q.senderName, cliMsgId: UInt64(q.cliMsgId) ?? 0,
                globalMsgId: q.msgId, msg: q.text, cliMsgType: 1)
        }
        if m.ttlMs > 0 { out.ttl = UInt64(m.ttlMs) }
        return out
    }

    private static func json(_ object: [String: Any]) -> String {
        (try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])).map { String(decoding: $0, as: UTF8.self) } ?? ""
    }

    private static func kindPayload(_ m: ChatMessage, ids: IdMap) -> (MsgType, String, Attach?)? {
        switch m.kind {
        case .text, .bankCard:
            let text = m.text
            return text.isEmpty ? nil : (.text, text, nil)
        case .photo(let url, let width, let height):
            guard let url else { return nil }
            var params: [String: Any] = ["hd": url.absoluteString]
            if width > 0 { params["width"] = width }
            if height > 0 { params["height"] = height }
            return (.photo, "", Attach(type: "", action: "", params: json(params), title: m.text, href: url.absoluteString,
                                       thumb: url.absoluteString, description: "", childNumber: 0))
        case .gif(let url):
            guard let url else { return nil }
            return (.gif, "", Attach(type: "", action: "", params: "", title: m.text, href: url.absoluteString,
                                     thumb: url.absoluteString, description: "", childNumber: 0))
        case .sticker(let url):
            guard let eid = url.flatMap({ URLComponents(url: $0, resolvingAgainstBaseURL: false) })?
                .queryItems?.first(where: { $0.name == "eid" })?.value.flatMap({ Int32($0) }) else { return nil }
            return (.sticker, "", Attach(type: "", action: "", params: "", title: "", href: "", thumb: "", description: "",
                                         catId: 0, id: eid, childNumber: 0))
        case .video(let thumbnail, let duration, let url):
            guard let url else { return nil }
            return (.video, "", Attach(type: "", action: "", params: json(["duration": duration * 1000]), title: m.text,
                                       href: url.absoluteString, thumb: thumbnail?.absoluteString ?? "", description: "", childNumber: 0))
        case .voice(let url, let duration):
            guard let url else { return nil }
            return (.voice, "", Attach(type: "", action: "", params: json(["duration": duration * 1000]), title: "",
                                       href: url.absoluteString, thumb: "", description: "", childNumber: 0))
        case .file(let name, let size, let url):
            guard let url else { return nil }
            let ext = (name as NSString).pathExtension.lowercased()
            return (.file, "", Attach(type: "", action: "", params: json(["fileSize": String(size), "fileExt": ext]),
                                      title: name, href: url.absoluteString, thumb: "", description: "", childNumber: 0))
        case .link(let title, let url, let thumbnail, let description, let source):
            guard let url else { return nil }
            // Official shape: `title` is the sender's text, the page title and site go in `params`.
            let caption = LinkParts.caption(of: m.text, url: url) ?? url.absoluteString
            let pageTitle = LinkParts.cardTitle(title, caption: m.text, url: url)
            return (.contact, "", Attach(type: "", action: "recommened.link",
                                         params: json(["mediaTitle": pageTitle, "src": source.isEmpty ? (url.host ?? "") : source]),
                                         title: caption, href: url.absoluteString, thumb: thumbnail?.absoluteString ?? "",
                                         description: description, childNumber: 0))
        case .contactCard(let card):
            // Official `Rn`: the card's uid becomes the contact's global id; no global id drops the message.
            guard let gid = ids.global(card.uid) else { return nil }
            return (.contact, "", Attach(type: "", action: card.isOfficialAccount ? "recommened.vip" : "recommened.user",
                                         params: gid, title: card.name, href: "", thumb: card.avatar?.absoluteString ?? "",
                                         description: "", childNumber: 0))
        case .location(let loc):
            guard let c = loc.coordinate else { return nil }
            return (.location, "", Attach(type: "", action: "", params: json(["latitude": c.latitude, "longitude": c.longitude]),
                                          title: loc.title, href: "", thumb: loc.thumbnail?.absoluteString ?? "",
                                          description: loc.address, childNumber: 0))
        default:
            return nil
        }
    }

    // MARK: Protobuf (`proto.Sync2.Message.*.serializeBinaryToWriter`)

    private struct Writer {
        var bytes: [UInt8] = []

        mutating func varint(_ value: UInt64) {
            var v = value
            while v >= 0x80 {
                bytes.append(UInt8(v & 0x7F) | 0x80)
                v >>= 7
            }
            bytes.append(UInt8(v))
        }
        mutating func tag(_ field: Int, _ wire: UInt64) { varint(UInt64(field) << 3 | wire) }
        mutating func uint(_ field: Int, _ value: UInt64) { tag(field, 0); varint(value) }
        mutating func int(_ field: Int, _ value: Int64) { tag(field, 0); varint(UInt64(bitPattern: value)) }
        mutating func bytesField(_ field: Int, _ data: [UInt8]) { tag(field, 2); varint(UInt64(data.count)); bytes += data }
        mutating func string(_ field: Int, _ s: String) { bytesField(field, Array(s.utf8)) }
        /// proto3 scalar: written only when not empty.
        mutating func nonEmpty(_ field: Int, _ s: String) { if !s.isEmpty { string(field, s) } }
        /// proto2 optional (`getField != null`): written when set, even empty.
        mutating func optional(_ field: Int, _ s: String?) { if let s { string(field, s) } }
        mutating func optional(_ field: Int, _ v: Int32?) { if let v { int(field, Int64(v)) } }
        mutating func message(_ field: Int, _ build: (inout Writer) -> Void) {
            var sub = Writer()
            build(&sub)
            bytesField(field, sub.bytes)
        }
    }

    /// One `SyncChunk {platform: PC, partitionsList: [{id, messagesList}]}`.
    static func syncChunk(partitionId: String, messages: [Message]) -> Data {
        var w = Writer()
        w.uint(1, UInt64(platformPC))
        w.message(2) { p in
            p.nonEmpty(1, partitionId)
            for m in messages {
                p.message(2) { encode(m, into: &$0) }
            }
        }
        return Data(w.bytes)
    }

    private static func encode(_ m: Message, into w: inout Writer) {
        w.nonEmpty(1, m.senderId)
        if m.clientId != 0 { w.uint(2, m.clientId) }
        if m.msgStatus != 0 { w.int(3, Int64(m.msgStatus)) }
        if m.msgType != 0 { w.int(4, Int64(m.msgType)) }
        if m.timestamp != 0 { w.uint(5, m.timestamp) }
        if let gid = Int64(m.globalId), gid != 0 { w.int(6, gid) }
        w.nonEmpty(7, m.content)
        w.message(8) { meta in
            for a in m.attaches {
                meta.message(1) { att in
                    att.optional(1, a.type)
                    att.optional(3, a.action)
                    att.optional(4, a.params)
                    att.optional(5, a.title)
                    att.optional(6, a.href)
                    att.optional(7, a.thumb)
                    att.optional(8, a.description)
                    att.optional(9, a.catId)
                    att.optional(10, a.id)
                    att.optional(11, a.childNumber)
                }
            }
            for mention in m.mentions {
                meta.message(2) { x in
                    x.nonEmpty(1, mention.uid)
                    if mention.pos != 0 { x.int(2, Int64(mention.pos)) }
                    if mention.len != 0 { x.int(3, Int64(mention.len)) }
                    if mention.type != 0 { x.int(4, Int64(mention.type)) }
                }
            }
            if let q = m.quote {
                meta.message(4) { x in
                    x.nonEmpty(2, q.ownerId)
                    if q.ts != 0 { x.int(3, q.ts) }
                    x.nonEmpty(4, q.fromD)
                    if q.cliMsgId != 0 { x.uint(5, q.cliMsgId) }
                    if let gid = UInt64(q.globalMsgId), gid != 0 { x.uint(6, gid) }
                    x.nonEmpty(7, q.msg)
                    if q.cliMsgType != 0 { x.int(8, Int64(q.cliMsgType)) }
                }
            }
            if let ttl = m.ttl { meta.uint(6, ttl) }
        }
    }

    // MARK: zstd, records, checksum

    /// A zstd frame of raw (stored) blocks. Valid zstd that any decoder reads; Olaz ships no zstd encoder, and the
    /// blocks are encrypted right after, so compression only saves upload size.
    /// shortcut: stored blocks, no compression; link libzstd if backup size matters.
    static func zstdFrame(_ data: Data) -> Data {
        var out = Data([0x28, 0xB5, 0x2F, 0xFD])
        // Frame header: Single_Segment = 1, Frame_Content_Size 8 bytes (FCS flag 3), no checksum, no dictionary.
        out.append(0xE0)
        var size = UInt64(data.count).littleEndian
        withUnsafeBytes(of: &size) { out.append(contentsOf: $0) }
        let maxBlock = 128 * 1024
        var offset = 0
        repeat {
            let len = min(maxBlock, data.count - offset)
            let last: UInt32 = offset + len >= data.count ? 1 : 0
            let header = last | (0 << 1) | (UInt32(len) << 3)   // Block_Type 0 = Raw_Block
            out.append(UInt8(header & 0xFF))
            out.append(UInt8((header >> 8) & 0xFF))
            out.append(UInt8((header >> 16) & 0xFF))
            out.append(data.subdata(in: data.startIndex + offset..<data.startIndex + offset + len))
            offset += len
        } while offset < data.count
        return out
    }

    /// `writeSync2BackupData`: `Uint32Array([len])` (little-endian on every Zalo PC platform) then the block.
    static func record(_ block: Data) -> Data {
        var len = UInt32(block.count).littleEndian
        var out = Data()
        withUnsafeBytes(of: &len) { out.append(contentsOf: $0) }
        out.append(block)
        return out
    }

    /// Official `readBackupFileWithChecksum`: lowercase hex SHA-256 of the whole file.
    static func sha256Hex(fileAt url: URL) throws -> String {
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }
        var hasher = SHA256()
        while let chunk = try handle.read(upToCount: 1 << 20), !chunk.isEmpty {
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }

    // MARK: Session key (shared-worker `backup-proto` `start`)

    /// The 64-byte key the backup WASM session takes: `concat(qg/u.c, qg/u.a, ta)` XOR `qg/u.d`.
    static let sessionKey: [UInt8] = {
        let c: [UInt8] = [151, 25, 175, 222, 52, 12, 96, 34, 201, 62, 94]
        let a: [UInt8] = [168, 225, 79, 51, 137, 221, 17, 61, 102, 117, 72, 21, 125, 6, 226, 155, 219, 199]
        let ta: [UInt8] = [42, 136, 188, 127, 127, 5, 125, 66, 211, 130, 212, 90, 157, 191, 227, 5, 26, 126, 193, 99,
                           130, 166, 84, 167, 34, 38, 1, 218, 214, 51, 253, 179, 90, 31, 96]
        let d: [UInt8] = [237, 77, 150, 181, 120, 56, 16, 117, 251, 72, 16, 159, 140, 23, 6, 248, 143, 41, 87, 37, 68, 46,
                          93, 78, 100, 160, 173, 188, 158, 26, 236, 241, 70, 8, 78, 69, 33, 130, 176, 167, 0, 168, 203, 165,
                          50, 116, 40, 245, 27, 210, 151, 60, 237, 17, 84, 77, 236, 175, 116, 205, 209, 30, 42, 10]
        return zip(c + a + ta, d).map { $0 ^ $1 }
    }()

    /// Official `US.b()`: 32 random bytes, base64.
    static func makeClientSalt() -> String {
        var bytes = [UInt8](repeating: 0, count: 32)
        _ = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
        return Data(bytes).base64EncodedString()
    }

    // MARK: Upload form (`uploadBackupChunked`)

    /// `{last, chunk_id (1-based), total_chunk, size}` wrapped as `{bkid, batch_data: JSON string}`.
    static func chunkParam(bkid: String, chunkId: Int, totalChunks: Int, fileSize: Int) -> String {
        let batch = json(["last": chunkId == totalChunks ? 1 : 0, "chunk_id": chunkId, "total_chunk": totalChunks, "size": fileSize])
        return json(["bkid": bkid, "batch_data": batch])
    }

    /// Chromium-shaped multipart body: field `param` (encrypted), then `file_data` (`backup_chunk`).
    static func multipartBody(boundary: String, param: String, chunk: Data) -> Data {
        var body = Data()
        body.append(Data("--\(boundary)\r\nContent-Disposition: form-data; name=\"param\"\r\n\r\n\(param)\r\n".utf8))
        body.append(Data("--\(boundary)\r\nContent-Disposition: form-data; name=\"file_data\"; filename=\"backup_chunk\"\r\nContent-Type: application/octet-stream\r\n\r\n".utf8))
        body.append(chunk)
        body.append(Data("\r\n--\(boundary)--\r\n".utf8))
        return body
    }
}
