import Foundation
import OlazCore

/// Rust-core path of `ZaloWireParser.extractBatchEvents`.
extension ZaloWireParser {
    /// Keys whose string values are sender / quote-owner uids; the Swift parser resolves each through `nameLookup`.
    private static let uidKeys: Set<String> = ["uidFrom", "senderId", "ownerId"]

    private static func collectUids(_ node: Any, into out: inout Set<String>, depth: Int = 0) {
        guard depth < 12 else { return }
        if let dict = node as? [String: Any] {
            for (key, value) in dict {
                if uidKeys.contains(key) {
                    let uid = stripUserPrefix(JSONLossless.string(value))
                    if !uid.isEmpty, uid != "0" { out.insert(uid) }
                } else if value is [String: Any] || value is [Any] {
                    collectUids(value, into: &out, depth: depth + 1)
                }
            }
        } else if let arr = node as? [Any] {
            for el in arr { collectUids(el, into: &out, depth: depth + 1) }
        }
    }

    /// Everything the parse needs, as `Sendable` values, so the parse itself can leave the caller's actor.
    struct RustBatchInput: Sendable {
        let json: String
        let myUid: String
        let options: WireOptions
    }

    /// `root` with every NaN / ±Infinity number replaced by `NSNull`. `JSONSerialization` refuses non-finite numbers,
    /// and the WebKit clone decoder returns them as `Double` (a JS `NaN` in a migrated row).
    static func replacingNonFiniteNumbers(_ node: Any) -> Any {
        switch node {
        case let dict as [String: Any]: return dict.mapValues { replacingNonFiniteNumbers($0) }
        case let arr as [Any]: return arr.map { replacingNonFiniteNumbers($0) }
        case let n as NSNumber where CFNumberIsFloatType(n) && !n.doubleValue.isFinite: return NSNull()
        default: return node
        }
    }

    /// Serializes `root` and pre-resolves contact names (the Swift `nameLookup` closure runs here, on the caller).
    static func rustBatchInput(
        _ root: Any,
        myUid: String,
        selfConvId: String?,
        defaultCmd: UInt16,
        fallbackConvId: String?,
        isGroupHint: Bool?,
        nameLookup: ((String) -> (name: String, avatar: String)?)?
    ) -> RustBatchInput? {
        let root = JSONSerialization.isValidJSONObject(root) ? root : replacingNonFiniteNumbers(root)
        guard JSONSerialization.isValidJSONObject(root),
              let data = try? JSONSerialization.data(withJSONObject: root),
              let json = String(data: data, encoding: .utf8) else { return nil }
        var names: [NameEntry] = []
        if let nameLookup {
            var uids = Set<String>()
            collectUids(root, into: &uids)
            for uid in uids.sorted() {
                if let hit = nameLookup(uid) { names.append(NameEntry(uid: uid, name: hit.name, avatar: hit.avatar)) }
            }
        }
        let options = WireOptions(cmd: defaultCmd, fallbackConvId: fallbackConvId, isGroupHint: isGroupHint, selfConvId: selfConvId, names: names)
        return RustBatchInput(json: json, myUid: myUid, options: options)
    }

    /// Maps typed core events to the Swift event type: a field-by-field `ChatMessage(record:)`, no JSON anywhere.
    /// `StoredMessage` is rebuilt from the record's own columns plus the canonical raw JSON the core produced.
    static func parsedEvents(from events: [WireEvent]) -> [ParsedWireEvent] {
        var out: [ParsedWireEvent] = []
        out.reserveCapacity(events.count)
        for event in events {
            switch event {
            case .message(let m, let s):
                let stored = StoredMessage(
                    id: m.id, convId: m.conversationId, clientId: m.clientId, senderId: m.senderId, senderName: m.senderName,
                    senderAvatar: s.senderAvatar, isMine: m.isMine, text: m.text, kindTag: s.kindTag, tsMs: m.dateMs,
                    status: s.locked ? "e2ee_locked" : "sent", rawJSONData: s.rawJson)
                out.append(.message(ChatMessage(record: m), stored))
            case .reaction(let convId, let msgId, let cliMsgId, let senderId, let rType, let rIcon, let eventId, let reactClientId, let tsMs, let seqId, let senderName):
                out.append(.reaction(
                    convId: convId, msgId: msgId, cliMsgId: cliMsgId, senderId: senderId, rType: rType, rIcon: rIcon,
                    eventId: eventId, reactClientId: reactClientId, tsMs: tsMs, seqId: seqId, senderName: senderName))
            case .undo(let convId, let msgId, let cliMsgId):
                out.append(.undo(convId: convId, msgId: msgId, cliMsgId: cliMsgId))
            case .delete(let convId, let msgId, let cliMsgId):
                out.append(.delete(convId: convId, msgId: msgId, cliMsgId: cliMsgId))
            case .typing(let convId, let senderId, let isGroup):
                out.append(.typing(convId: convId, senderId: senderId, isGroup: isGroup))
            case .ignore:
                break
            }
        }
        return out
    }

    static func wireEvents(from events: [ParsedWireEvent]) -> [WireEvent] {
        events.map { ev in
            switch ev {
            case .message(let msg, let stored):
                let storedRec = WireStored(
                    kindTag: stored.kindTag,
                    senderAvatar: stored.senderAvatar,
                    locked: stored.status == "e2ee_locked",
                    rawJson: stored.rawJSONData
                )
                return .message(message: ChatMessageRecord(message: msg), stored: storedRec)
            case .reaction(let convId, let msgId, let cliMsgId, let senderId, let rType, let rIcon, let eventId, let reactClientId, let tsMs, let seqId, let senderName):
                return .reaction(
                    convId: convId, msgId: msgId, cliMsgId: cliMsgId, senderId: senderId, rType: rType, rIcon: rIcon,
                    eventId: eventId, reactClientId: reactClientId, tsMs: tsMs, seqId: seqId, senderName: senderName
                )
            case .undo(let convId, let msgId, let cliMsgId):
                return .undo(convId: convId, msgId: msgId, cliMsgId: cliMsgId)
            case .delete(let convId, let msgId, let cliMsgId):
                return .delete(convId: convId, msgId: msgId, cliMsgId: cliMsgId)
            case .typing(let convId, let senderId, let isGroup):
                return .typing(convId: convId, senderId: senderId, isGroup: isGroup)
            case .ignore:
                return .ignore
            }
        }
    }

    /// Runs the Rust parser and maps its events to the Swift types; `nil` when the core rejects the input.
    static func rustParseBatch(_ input: RustBatchInput) -> [ParsedWireEvent]? {
        guard let events = try? parseWireBatch(json: input.json, myUid: input.myUid, options: input.options) else { return nil }
        return parsedEvents(from: events)
    }

    static func rustExtractBatchEvents(
        _ root: Any,
        myUid: String,
        selfConvId: String?,
        defaultCmd: UInt16,
        fallbackConvId: String?,
        isGroupHint: Bool?,
        nameLookup: ((String) -> (name: String, avatar: String)?)?
    ) -> [ParsedWireEvent]? {
        guard let input = rustBatchInput(
            root, myUid: myUid, selfConvId: selfConvId, defaultCmd: defaultCmd,
            fallbackConvId: fallbackConvId, isGroupHint: isGroupHint, nameLookup: nameLookup
        ) else { return nil }
        return rustParseBatch(input)
    }
}

extension ZaloWireParser {
    /// One raw message (WebSocket / long-poll / history row, phone-sync `rawWire`, migrated zdb row) parsed by
    /// `olaz-wire` (`parse_wire_event`); `nameLookup` is evaluated up front for the sender and quote-owner uids.
    static func parseWireMessage(
        _ raw: [String: Any],
        myUid: String,
        cmd: UInt16 = 0,
        fallbackConvId: String? = nil,
        isGroupHint: Bool? = nil,
        selfConvId: String? = nil,
        nameLookup: ((String) -> (name: String, avatar: String)?)? = nil
    ) -> ParsedWireEvent {
        guard let input = rustBatchInput(raw, myUid: myUid, selfConvId: selfConvId, defaultCmd: cmd,
                                         fallbackConvId: fallbackConvId, isGroupHint: isGroupHint, nameLookup: nameLookup),
              let event = try? parseWireEvent(json: input.json, myUid: input.myUid, options: input.options) else {
            return .ignore
        }
        return parsedEvents(from: [event]).first ?? .ignore
    }
}
