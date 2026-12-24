import OlazCore
import AppKit

// Message context-menu actions — Chia sẻ, Copy, Thu hồi, Xóa chỉ ở phía tôi, Ghim tin nhắn, Đánh dấu tin nhắn — run by `olaz-core`,
// which also says which items each message gets (`ChatMessage.menu`). Copy is native (pasteboard).

/// Result of a message action.
enum MessageActionOutcome: Equatable, Sendable {
    /// `text`: the official confirmation to show, if the official client shows one.
    case done(text: String?)
    /// The official client would ask first (delete confirm, "Cập nhật danh sách ghim").
    case confirm(title: String, message: String, ok: String, cancel: String, ref: String?)
    case failed(String)
    /// Started but not answered in time: it may still happen, so the wording never invites a retry.
    case pending(String)
}

/// A confirmation a message action asks for, answered natively.
struct MessageActionConfirm: Identifiable, Equatable {
    enum Action: Equatable {
        case deleteForMe(ChatMessage)
        /// "Chọn nhiều tin nhắn": delete / recall the selected messages.
        case deleteMany([ChatMessage])
        case recallMany([ChatMessage])
        /// Replace the pin `ref` (the oldest) to pin this message.
        case pin(ChatMessage, replacing: String)
        case unpin(ref: String)
    }
    let id = UUID()
    var conversationId: String
    var action: Action
    var title: String
    var message: String
    var ok: String
    var cancel: String = "Hủy"
    var destructive = false
}

/// "N tin nhắn đã xóa · Khôi phục": the official undo window of a delete-for-me.
struct DeleteUndo: Identifiable, Equatable {
    let id: String
    var conversationId: String
    var count: Int
    var deadline: Date
}

/// "Chia sẻ": the message waiting for the conversations to forward it to.
struct ForwardRequest: Identifiable, Equatable {
    let id: UUID
    var conversationId: String
    var message: ChatMessage
    /// "Chọn nhiều tin nhắn": the other selected messages, oldest first, forwarded after `message`.
    var more: [ChatMessage] = []
    var all: [ChatMessage] { [message] + more }

    init(id: UUID = UUID(), conversationId: String, message: ChatMessage, more: [ChatMessage] = []) {
        self.id = id
        self.conversationId = conversationId
        self.message = message
        self.more = more
    }
}

/// One pin of a conversation (official group board topic / 1:1 pin topic), newest first.
struct PinnedItem: Identifiable, Equatable, Sendable {
    enum Kind: String, Sendable { case message, note, link, poll, reminder }
    var ref: String
    var kind: Kind
    var title: String
    var sender: String
    var thumbnail: URL?
    var msgId: String
    var cliMsgId: String
    var id: String { ref }

    /// The official board's label of the pin's type (STR_MSG_PINNED…).
    var label: String {
        switch kind {
        case .message: "Tin nhắn"
        case .note, .link: "Ghi chú"
        case .poll: "Bình chọn"
        case .reminder: "Nhắc hẹn"
        }
    }

    /// The loaded chat message this pin points at (own messages are keyed by client id, others by server id).
    func message(in list: [ChatMessage]) -> ChatMessage? {
        guard kind == .message else { return nil }
        return list.last { (!msgId.isEmpty && $0.id == msgId) || (!cliMsgId.isEmpty && $0.id == cliMsgId) }
    }
}

struct PinnedList: Equatable, Sendable {
    /// The pins could be read (groups with the topic board on, friends with 1:1 pins on).
    var ready = false
    /// I may pin / unpin here (group allowance; friends always).
    var canPin = false
    var items: [PinnedItem] = []
    /// Pins the board holds at most (official `pinLimit`).
    var limit = ZaloWireParser.defaultPinLimit

    init(ready: Bool = false, canPin: Bool = false, items: [PinnedItem] = [], limit: Int = ZaloWireParser.defaultPinLimit) {
        self.ready = ready
        self.canPin = canPin
        self.items = items
        self.limit = limit
    }

    init(json: [String: Any]) {
        ready = json["ready"] as? Bool ?? false
        canPin = json["canPin"] as? Bool ?? false
        if let l = json["limit"] as? Int, l > 0 { limit = l }
        items = (json["items"] as? [[String: Any]] ?? []).compactMap { row in
            guard let ref = row["ref"] as? String, !ref.isEmpty else { return nil }
            return PinnedItem(ref: ref, kind: PinnedItem.Kind(rawValue: row["kind"] as? String ?? "") ?? .note,
                              title: row["title"] as? String ?? "", sender: row["sender"] as? String ?? "",
                              thumbnail: (row["thumb"] as? String).flatMap { $0.isEmpty ? nil : URL(string: $0) },
                              msgId: row["msgId"] as? String ?? "", cliMsgId: row["cliMsgId"] as? String ?? "")
        }
    }
}

extension ChatMessage {
    var isBankCard: Bool {
        if case .bankCard = kind { true } else { false }
    }

    /// What "Copy tin nhắn" puts on the pasteboard: the text of a text / link message, nil for kinds the official menu copies otherwise.
    var copyableText: String? {
        switch kind {
        case .text: return text.isEmpty ? nil : text
        case .link(let title, let url, _, _, _):
            if !text.isEmpty, !text.hasPrefix("[Link]") { return text }
            return url?.absoluteString ?? (title.isEmpty ? nil : title)
        default: return nil
        }
    }

    /// The caption of a photo / video ("Copy chú thích"); nil when it has none (non-text kinds carry "[Hình ảnh]"-style fallbacks).
    var caption: String? {
        switch kind {
        case .photo, .video: return !text.isEmpty && !text.hasPrefix("[") ? text : nil
        default: return nil
        }
    }
}

extension ZaloEngine {
    // MARK: Copy (native)

    func copyText(_ text: String, in conversationId: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        CardActionCenter.shared.show("Đã sao chép", in: conversationId)
    }

    /// "Copy hình ảnh": the full-resolution picture (the message's hd URL, or the decrypted E2EE file), never the chat thumbnail.
    func copyPhoto(_ message: ChatMessage) {
        guard case .photo(let url, _, _) = message.kind else { return }
        copyPhoto(conversationId: message.conversationId, messageId: message.id, url: message.isE2EE ? nil : url)
    }

    func copyPhoto(conversationId: String, messageId: String, url: URL?) {
        Task {
            guard let original = await photoOriginal(conversationId: conversationId, messageId: messageId, url: url) else {
                CardActionCenter.shared.show("Không sao chép được hình ảnh. Hãy thử lại.", in: conversationId)
                return
            }
            // Decode and encode a full-size photo off the main actor; only Sendable Data comes back.
            let data = original.data
            let encoded: (tiff: Data?, png: Data?)? = await Task.detached(priority: .userInitiated) {
                guard let image = NSImage(data: data) else { return nil }
                guard let tiff = image.tiffRepresentation else { return (tiff: nil, png: nil) }
                return (tiff: tiff, png: NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:]))
            }.value
            guard let encoded else {
                CardActionCenter.shared.show("Không sao chép được hình ảnh. Hãy thử lại.", in: conversationId)
                return
            }
            let item = NSPasteboardItem()
            if let tiff = encoded.tiff {
                item.setData(tiff, forType: .tiff)
                if let png = encoded.png {
                    item.setData(png, forType: .png)
                }
            }
            if let file = original.file {
                item.setString(file.absoluteString, forType: .fileURL)
            }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.writeObjects([item])
            CardActionCenter.shared.show("Đã sao chép", in: conversationId)
        }
    }

    /// "Tải về" of a file message: fetched, then saved where the user picks.
    func downloadFile(_ message: ChatMessage) {
        guard case .file(let name, _, let url) = message.kind else { return }
        Task {
            guard let staged = await stagedFile(message) else { return }
            switch await ChatFileSavePanel.saveAs(staged: staged, displayName: name) {
            case .success(let chosen?):
                downloadedFilePaths[fileDownloadKey(conversationId: message.conversationId, messageId: message.id, url: url, name: name)] = chosen
            case .success(nil): break
            case .failure: CardActionCenter.shared.show("Không lưu được tệp", in: message.conversationId)
            }
        }
    }

    /// "Mở bằng ứng dụng mặc định"; a file that could run code is only shown in Finder.
    func openFile(_ message: ChatMessage) {
        guard case .file(let name, _, _) = message.kind else { return }
        Task {
            guard let staged = await stagedFile(message) else { return }
            if FileCard.mayExecute(staged, displayName: name) {
                NSWorkspace.shared.activateFileViewerSelecting([staged])
            } else {
                NSWorkspace.shared.open(staged)
            }
        }
    }

    /// The local copy of a file message; says why when there is none.
    private func stagedFile(_ message: ChatMessage) async -> URL? {
        guard case .file(let name, _, let url) = message.kind else { return nil }
        switch await resolveFile(conversationId: message.conversationId, messageId: message.id, name: name, url: url) {
        case .ready(let staged): return staged
        case .expired: CardActionCenter.shared.show("Tệp đã quá hạn trên máy chủ", in: message.conversationId)
        case .failed(let reason): CardActionCenter.shared.show(reason, in: message.conversationId)
        }
        return nil
    }

    /// "Tải về": the original through a save panel (`askLocation`), or straight into Downloads when `false`.
    func downloadPhoto(_ message: ChatMessage, askLocation: Bool = true) {
        guard case .photo(let url, _, _) = message.kind else { return }
        downloadPhoto(conversationId: message.conversationId, messageId: message.id, url: message.isE2EE ? nil : url,
                      date: message.date, askLocation: askLocation)
    }

    func downloadPhoto(conversationId: String, messageId: String, url: URL?, date: Date, askLocation: Bool = true) {
        Task {
            guard let original = await photoOriginal(conversationId: conversationId, messageId: messageId, url: url) else {
                CardActionCenter.shared.show("Không tải được hình ảnh. Hãy thử lại.", in: conversationId)
                return
            }
            // Always a file on disk to copy from: the cached original when there is one, else the downloaded bytes.
            var staged = original.file
            if staged == nil {
                let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-photo-\(UUID().uuidString)")
                guard (try? original.data.write(to: tmp)) != nil else {
                    CardActionCenter.shared.show("Không tải được hình ảnh. Hãy thử lại.", in: conversationId)
                    return
                }
                staged = tmp
            }
            defer { if original.file == nil, let staged { try? FileManager.default.removeItem(at: staged) } }
            guard let staged else { return }
            let name = PhotoSaveName.make(date: date, data: original.data, sourceURL: url)
            if askLocation {
                if case .failure = await ChatFileSavePanel.saveAs(staged: staged, displayName: name) {
                    CardActionCenter.shared.show("Không lưu được ảnh", in: conversationId)
                }
            } else if (try? ChatFileResolver.saveToDownloads(staged: staged, displayName: name)) != nil {
                CardActionCenter.shared.show("Đã tải ảnh về thư mục Downloads", in: conversationId)
            } else {
                CardActionCenter.shared.show("Không tải được hình ảnh. Hãy thử lại.", in: conversationId)
            }
        }
    }

    /// The photo's full-resolution bytes: the resolver's cached/decrypted local file first, then the CDN URL (never E2EE).
    private func photoOriginal(conversationId: String, messageId: String, url: URL?) async -> (data: Data, file: URL?)? {
        if case .file(let file) = await resolveMedia(conversationId: conversationId, messageId: messageId, kind: .photo),
           MediaLoader.isAllowedLocalFile(file), let data = try? Data(contentsOf: file) {
            return (data, MediaLoader.isOwnLocalFile(file) ? file : nil)
        }
        if let url, url.scheme == "https", let data = try? await MediaLoader.shared.data(for: url) {
            return (data, nil)
        }
        return nil
    }

    // MARK: Chia sẻ

    internal func fetchMediaData(for url: URL) async -> Data? {
        if let fetchMediaDataHostHandler {
            let args: [String: Any] = ["url": url.absoluteString]
            _ = traceHost("fetch_media_data", args: args)
            return await fetchMediaDataHostHandler(args)
        }
        return try? await MediaLoader.shared.data(for: url)
    }

    internal func makeForwardTempPhotoURL() -> URL {
        if let forwardTempPhotoURL {
            return forwardTempPhotoURL()
        }
        return FileManager.default.temporaryDirectory.appendingPathComponent("fwd-\(UUID().uuidString.prefix(8)).jpg")
    }

    internal func dismissForwardRequest() {
        forwardRequest = nil
        coreLifecycle.core?.clearForwardRequest()
    }

    func requestForward(_ message: ChatMessage) {
        guard let core = coreLifecycle.core else { return }
        core.requestForward(message: ChatMessageRecord(message: message))
    }

    func forward(_ message: ChatMessage, to targets: [String]) async -> MessageActionOutcome {
        guard let core = coreLifecycle.core else { return .failed("Có lỗi khi chia sẻ tin nhắn") }
        core.setE2eeThreads(threads: e2eeManager.e2eeThreadIdsSync())
        do {
            let res = try await core.forward(
                message: ChatMessageRecord(message: message),
                targets: targets,
                nowMs: nowMs()
            )
            await waitForMirrorVersion(res.version)
            return MessageActionOutcome(forwardRecord: res.outcome)
        } catch {
            return .failed("Có lỗi khi chia sẻ tin nhắn")
        }
    }

    func forwardAll(to targets: [String], caption: String = "") async -> MessageActionOutcome {
        guard let core = coreLifecycle.core else { return .failed("Có lỗi khi chia sẻ tin nhắn") }
        core.setE2eeThreads(threads: e2eeManager.e2eeThreadIdsSync())
        do {
            let res = try await core.forwardAll(targets: targets, caption: caption, nowMs: nowMs())
            await waitForMirrorVersion(res.version)
            return MessageActionOutcome(forwardRecord: res.outcome)
        } catch {
            return .failed("Có lỗi khi chia sẻ tin nhắn")
        }
    }

    // MARK: Thu hồi

    func recall(_ message: ChatMessage) {
        Task {
            await performRecall(message)
        }
    }

    internal func performRecall(_ message: ChatMessage) async {
        let conv = message.conversationId
        guard let core = coreLifecycle.core else { return }
        let isE2eeThread: Bool? = (message.isE2EE || ZaloWireParser.isGroupId(conv))
            ? nil
            : e2eeManager.isE2EEConversationSync(conv)
        if let v = try? await core.recall(
            convId: conv,
            msgId: message.id,
            isE2eeThread: isE2eeThread,
            nowMs: nowMs()
        ) {
            await waitForMirrorVersion(v)
        }
    }

    // MARK: Xóa chỉ ở phía tôi

    @discardableResult
    internal func applyOptimisticDeleteMirror(_ list: [ChatMessage], nowMs tsMs: Int64) -> UUID? {
        guard let conversation = list.first?.conversationId else { return nil }
        let ids = Set(list.map(\.id))
        let deadline = Date(timeIntervalSince1970: Double(tsMs) / 1000.0).addingTimeInterval(5)
        let undo = DeleteUndo(
            id: deleteUndo?.id ?? UUID().uuidString,
            conversationId: conversation,
            count: list.count,
            deadline: deadline
        )
        let token = beginOptimisticDeleteOverlay(convId: conversation, messages: list, undo: undo)
        if var current = messages[conversation] {
            let prevCount = current.count
            current.removeAll { ids.contains($0.id) }
            if current.count != prevCount {
                isSuppressingDirectMessageSync = true
                messages[conversation] = current
                isSuppressingDirectMessageSync = false
            }
        }
        deleteUndo = undo
        return token
    }

    func deleteForMe(_ message: ChatMessage, confirmed: Bool = false) {
        let conversation = message.conversationId
        guard let core = coreLifecycle.core else { return }
        let tsMs = nowMs()
        var overlayToken: UUID?
        if !confirmed && message.menu.delete == .forMe {
            if openConversationId == conversation, messageConfirm == nil {
                mirroredMessageConfirmCoreId = nil
                messageConfirm = MessageActionConfirm(
                    conversationId: conversation,
                    action: .deleteForMe(message),
                    title: "Xóa tin nhắn",
                    message: "Tin nhắn sẽ chỉ bị xóa ở phía bạn.",
                    ok: "Xóa",
                    destructive: true
                )
            }
        } else {
            overlayToken = applyOptimisticDeleteMirror([message], nowMs: tsMs)
        }
        core.deleteForMe(
            convId: conversation,
            msgId: message.id,
            confirmed: confirmed,
            nowMs: tsMs
        )
        if let token = overlayToken {
            scheduleOptimisticOverlayFence(token: token, core: core)
        }
    }

    func undoDelete() {
        guard let core = coreLifecycle.core else { return }
        let convId = deleteUndo?.conversationId ?? ""
        let restored = convId.isEmpty ? [] : (lastOptimisticDeletedMessages.removeValue(forKey: convId) ?? [])
        var overlayToken: UUID?
        if !convId.isEmpty {
            overlayToken = beginOptimisticUndoDeleteOverlay(convId: convId, restored: restored)
            if !restored.isEmpty {
                var current = messages[convId] ?? []
                let existingIds = Set(current.map(\.id))
                let toAdd = restored.filter { !existingIds.contains($0.id) }
                if !toAdd.isEmpty {
                    current.append(contentsOf: toAdd)
                    current.sort { a, b in a.date == b.date ? a.id < b.id : a.date < b.date }
                    isSuppressingDirectMessageSync = true
                    messages[convId] = current
                    isSuppressingDirectMessageSync = false
                }
            }
        }
        deleteUndo = nil
        core.undoDelete()
        if let token = overlayToken {
            scheduleOptimisticOverlayFence(token: token, core: core)
        }
    }

    func dismissDeleteUndo() {
        guard let core = coreLifecycle.core else { return }
        if let convId = deleteUndo?.conversationId {
            lastOptimisticDeletedMessages.removeValue(forKey: convId)
        }
        deleteUndo = nil
        core.dismissDeleteUndo()
    }

    // MARK: Đánh dấu tin nhắn

    func setStarred(_ message: ChatMessage, _ on: Bool) {
        guard let core = coreLifecycle.core else { return }
        var overlayToken: UUID?
        if !(on && message.menu.star == .blocked) {
            let conv = message.conversationId
            if var list = messages[conv], let idx = list.firstIndex(where: { $0.id == message.id }) {
                overlayToken = beginOptimisticStarOverlay(convId: conv, msgId: message.id, on: on)
                list[idx].menu.starred = on
                list[idx].menu.star = on ? .unstar : .star
                isSuppressingDirectMessageSync = true
                messages[conv] = list
                isSuppressingDirectMessageSync = false
                if on { cachedStarredIds.insert(message.id) } else { cachedStarredIds.remove(message.id) }
            }
        }
        core.setStarred(convId: message.conversationId, msgId: message.id, on: on)
        if let token = overlayToken {
            scheduleOptimisticOverlayFence(token: token, core: core)
        }
    }

    // MARK: Ghim tin nhắn

    func pin(_ message: ChatMessage, replacing ref: String? = nil) {
        guard let core = coreLifecycle.core else { return }
        let conversation = message.conversationId
        let key = "\(conversation)|\(message.id)|pin"
        guard messageActionsBusy.insert(key).inserted else { return }
        let overlayToken: UUID? = insertPinOptimistically(message, replacing: ref).map { item in
            beginOptimisticPinOverlay(convId: conversation, item: item, replacingRef: ref)
        }
        trackMessageActionTask { [weak self] in
            guard let self else { return }
            defer { self.messageActionsBusy.remove(key) }
            if let v = try? await core.pin(convId: conversation, msgId: message.id, replacing: ref) {
                if let token = overlayToken {
                    self.resolveOptimisticOverlay(token: token, targetVersion: v)
                }
                await self.waitForMirrorVersion(v)
            } else if let token = overlayToken {
                self.cancelOptimisticOverlay(token: token)
            }
        }
    }

    func requestUnpin(_ item: PinnedItem, in conversationId: String) {
        guard let core = coreLifecycle.core else { return }
        if openConversationId == conversationId, messageConfirm == nil {
            mirroredMessageConfirmCoreId = nil
            messageConfirm = MessageActionConfirm(
                conversationId: conversationId,
                action: .unpin(ref: item.ref),
                title: item.kind == .message ? "Bỏ ghim tin nhắn" : "Bỏ ghim",
                message: item.kind == .message ? "Bạn muốn bỏ ghim tin nhắn?" : "Bạn muốn bỏ ghim nội dung này?",
                ok: "Bỏ ghim",
                destructive: true
            )
        }
        core.requestUnpin(convId: conversationId, topicRef: item.ref)
    }

    func requestUnpin(_ message: ChatMessage) {
        guard let item = pins[message.conversationId]?.items.first(where: { $0.message(in: [message]) != nil }) else { return }
        requestUnpin(item, in: message.conversationId)
    }

    func answerMessageConfirm(_ confirm: MessageActionConfirm, ok: Bool) {
        guard messageConfirm?.id == confirm.id else { return }
        messageConfirm = nil
        mirroredMessageConfirmCoreId = nil
        guard let core = coreLifecycle.core else { return }
        let tsMs = nowMs()
        var overlayToken: UUID?
        if ok {
            switch confirm.action {
            case .deleteForMe(let message):
                overlayToken = applyOptimisticDeleteMirror([message], nowMs: tsMs)
            case .deleteMany(let list):
                endSelection()
                overlayToken = applyOptimisticDeleteMirror(list, nowMs: tsMs)
            case .recallMany:
                endSelection()
            case .pin(let message, let replacing):
                let pinOverlayToken: UUID? = insertPinOptimistically(message, replacing: replacing).map { item in
                    beginOptimisticPinOverlay(convId: confirm.conversationId, item: item, replacingRef: replacing)
                }
                trackMessageActionTask { [weak self] in
                    guard let self else { return }
                    if let v = try? await core.answerMessageConfirmAsync(ok: ok, nowMs: tsMs) {
                        if let token = pinOverlayToken {
                            self.resolveOptimisticOverlay(token: token, targetVersion: v)
                        }
                        await self.waitForMirrorVersion(v)
                    } else if let token = pinOverlayToken {
                        self.cancelOptimisticOverlay(token: token)
                    }
                }
                return
            case .unpin(let ref):
                var unpinOverlayToken: UUID?
                if pins[confirm.conversationId]?.items.contains(where: { $0.ref == ref }) == true {
                    removePinOptimistically(ref, in: confirm.conversationId)
                    unpinOverlayToken = beginOptimisticUnpinOverlay(convId: confirm.conversationId, ref: ref)
                }
                trackMessageActionTask { [weak self] in
                    guard let self else { return }
                    if let v = try? await core.answerMessageConfirmAsync(ok: ok, nowMs: tsMs) {
                        if let token = unpinOverlayToken {
                            self.resolveOptimisticOverlay(token: token, targetVersion: v)
                        }
                        await self.waitForMirrorVersion(v)
                    } else if let token = unpinOverlayToken {
                        self.cancelOptimisticOverlay(token: token)
                    }
                }
                return
            }
        }
        core.answerMessageConfirm(ok: ok, nowMs: tsMs)
        if let token = overlayToken {
            scheduleOptimisticOverlayFence(token: token, core: core)
        }
    }

    // MARK: Pins of the open conversation

    internal func refreshBoardPins(for convId: String) async {
        guard let core = coreLifecycle.core else { return }
        if let v = try? await core.refreshBoardPins(convId: convId) {
            await waitForMirrorVersion(v)
        }
    }

    func handlePins(state: [String: Any]) {
        if let core = coreLifecycle.core {
            core.handlePinsState(stateJson: Self.jsonString(for: state))
        }
        guard let json = state["pins"] as? [String: Any], let conversation = json["convId"] as? String, !conversation.isEmpty else { return }
        let list = PinnedList(json: json)
        if pins[conversation] != list { pins[conversation] = list }
    }

    func rewatchPins() {
        guard let core = coreLifecycle.core else { return }
        trackMessageActionTask { [weak self] in
            guard let self else { return }
            if let v = try? await core.rewatchPins() {
                await self.waitForMirrorVersion(v)
            }
        }
    }

    func dropMessagePrompts() {
        forwardRequest = nil
        messageConfirm = nil
        mirroredMessageConfirmCoreId = nil
    }

    func resetMessageActions() {
        deleteUndoTimerTask?.cancel()
        deleteUndoTimerTask = nil
        forwardRequest = nil
        messageConfirm = nil
        mirroredMessageConfirmCoreId = nil
        deleteUndo = nil
        pins = [:]
        messageActionsBusy = []
        optimisticOverlayFenceTasks.values.forEach { $0.cancel() }
        optimisticOverlayFenceTasks.removeAll()
        optimisticMessageOverlays.removeAll()
        lastOptimisticDeletedMessages.removeAll()
    }
}


/// File name for a saved chat photo: "Zalo_yyyyMMdd_HHmmss.ext", the extension from the bytes (the CDN URL often has none).
enum PhotoSaveName {
    nonisolated static func make(date: Date, data: Data, sourceURL: URL?) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyyMMdd_HHmmss"
        return "Zalo_\(f.string(from: date)).\(fileExtension(data: data, sourceURL: sourceURL))"
    }

    nonisolated static func fileExtension(data: Data, sourceURL: URL?) -> String {
        let b = [UInt8](data.prefix(12))
        if b.starts(with: [0xFF, 0xD8, 0xFF]) { return "jpg" }
        if b.starts(with: [0x89, 0x50, 0x4E, 0x47]) { return "png" }
        if b.starts(with: [0x47, 0x49, 0x46]) { return "gif" }
        if b.count >= 12, b[0..<4] == [0x52, 0x49, 0x46, 0x46], b[8..<12] == [0x57, 0x45, 0x42, 0x50] { return "webp" }
        if b.count >= 12, b[4..<8] == [0x66, 0x74, 0x79, 0x70], b[8..<12] == [0x68, 0x65, 0x69, 0x63] { return "heic" }
        if let ext = sourceURL?.pathExtension.lowercased(), ["jpg", "jpeg", "png", "gif", "webp", "heic"].contains(ext) { return ext }
        return "jpg"
    }
}
