import Foundation

// "Ghim tin nhắn": the conversation's pin board (official group board topics, 1:1 "oneone" board).
//
// Official client (app.asar, topic controller):
//   list   GET  group_board /api/board/pin/list {groupId, boardVersion, imei} → {topics|items, boardVersion, pinLimit}
//               GET  group_board /api/board/oneone/list {objectData:{uid, board_type, page, count, last_id, last_type}}
//   pin    POST group_board /api/board/topic/createv2 (type 2 = message topic, pinAct 1) · /api/board/oneone/create
//   unpin  GET  group_board /api/board/unpinv2 {grid, topic, boardVersion} · POST /api/board/oneone/remove
//   limit  `pinLimit` of the list response (stored as `gr_topics__pin_limit`; client default = config `group_topics.pin_limit` || 10).
//          `checkPinTopic`: topics.count >= pinLimit → the "Cập nhật danh sách ghim" modal: one over → confirm replacing the
//          oldest (STR_ONLY_PIN_MAX_CONTENT + STR_DIRECTION_PIN_LIMIT), several over → pick pins to drop (STR_DIRECTION_MULTI_UNPIN_*).
//   realtime  cmd 601 control, content {act_type:"group", act, data:{groupId, topic, oldTopic, boardVersion, oldBoardVersion}},
//          act ∈ new_pin_topic / update_pin_topic / unpin_topic / reorder_pin_topic. The official client applies it when the
//          versions line up and re-fetches the board otherwise; we always re-fetch (one GET, the board is small).
//   chat line  update_topic MSG_TOPIC: "<name> ghim một tin nhắn thành thông báo nhóm" (STR_INFO_MSG_PIN_MESSAGE),
//          unpin: "bỏ ghim một tin nhắn" (STR_INFO_MSG_UNPIN_MESSAGE).

/// What pinning one more topic needs when the board holds `count` of at most `limit`.
enum PinLimitDecision: Equatable, Sendable {
    case allowed
    /// One over: the official confirm drops the oldest pin (the last of the newest-first list).
    case replaceOldest
    /// Several over (the limit was lowered): pick at least `need` pins to drop first.
    case chooseMany(need: Int)

    static func decide(count: Int, limit: Int) -> PinLimitDecision {
        guard limit > 0, count >= limit else { return .allowed }
        let need = count - limit + 1
        return need == 1 ? .replaceOldest : .chooseMany(need: need)
    }
}

extension ZaloWireParser {
    /// Pins a board holds when the list response carries no `pinLimit`.
    static let defaultPinLimit = 3

}

extension ZaloEngine {
    /// The open board pins this message.
    func isPinned(_ message: ChatMessage) -> Bool {
        pins[message.conversationId]?.items.contains { $0.message(in: [message]) != nil } ?? false
    }

    /// 1:1 chats pin to the oneone board once it could be read (the parsed menu offers "Ghim" in groups only).
    func canPinMessage(_ message: ChatMessage) -> Bool {
        guard let list = pins[message.conversationId], list.ready, list.canPin, !message.isE2EE else { return false }
        switch message.kind {
        case .recalled, .call, .placeholder, .system, .notice: return false
        default: return message.status != .sending && message.status != .failed
        }
    }

    /// "Ghim tin nhắn" from the message menu: the official limit check first (`checkPinTopic`), then the pin.
    func pinMessage(_ message: ChatMessage) {
        guard let core = coreLifecycle.core else { return }
        let conversation = message.conversationId
        guard !isPinned(message) else { return }
        let list = pins[conversation]
        let items = list?.items ?? []
        let limit = list?.limit ?? ZaloWireParser.defaultPinLimit
        if case .allowed = PinLimitDecision.decide(count: items.count, limit: limit) {
            pin(message)
            return
        }
        trackMessageActionTask { [weak self] in
            guard let self else { return }
            if let v = try? await core.pinMessageAsync(convId: conversation, msgId: message.id) {
                await self.waitForMirrorVersion(v)
            }
        }
    }

    /// Shows the pin at once (newest first, the replaced one gone); the board re-fetch that follows the request settles it.
    @discardableResult
    internal func insertPinOptimistically(_ message: ChatMessage, replacing ref: String?) -> PinnedItem? {
        let conversation = message.conversationId
        guard var list = pins[conversation] else { return nil }
        if let ref { list.items.removeAll { $0.ref == ref } }
        let item = PinnedItem(
            ref: "local:\(message.id)", kind: .message, title: Self.messagePreviewLabel(message),
            sender: message.isMine ? "Bạn" : (lookupPersonInfo(message.senderId)?.name ?? ""),
            thumbnail: nil, msgId: message.id, cliMsgId: message.id
        )
        list.items.insert(item, at: 0)
        pins[conversation] = list
        return item
    }

    internal func removePinOptimistically(_ ref: String, in conversationId: String) {
        guard var list = pins[conversationId] else { return }
        list.items.removeAll { $0.ref == ref }
        pins[conversationId] = list
    }

    /// Loads the pinned message into the open chat (from the local store when it is older than what is shown); its row id, or nil.
    func loadPinnedMessage(_ item: PinnedItem, in conversationId: String) async -> String? {
        guard let core = coreLifecycle.core else { return nil }
        let loaded = try? await core.loadPinnedMessage(convId: conversationId, topicRef: item.ref)
        await waitForCoreMirrorDrain()
        return loaded ?? nil
    }

    /// A pin control event: re-read the board of the open chat; others are dropped so their next open reads it fresh.
    func handlePinTopicEvent(conversationId: String) {
        guard let core = coreLifecycle.core else { return }
        trackMessageActionTask { [weak self] in
            guard let self else { return }
            if let v = try? await core.handlePinTopicEvent(convId: conversationId) {
                await self.waitForMirrorVersion(v)
            }
        }
    }
}
