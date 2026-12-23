import AppKit
import Foundation
import OlazCore

extension ZaloEngine {
    // MARK: - Open / Close / History

    func openConversation(_ id: String) {
        // Locked, nobody reads: an open chat would neither notify nor count its new messages.
        guard !id.isEmpty, !appLock.isLocked else { return }
        let changed = openConversationId != id
        openConversationId = id
        if changed { dropMessagePrompts() }
        // Observable writes invalidate every reader even when the value is the same: write only real changes.
        if typing[id] != nil { typing[id] = nil }
        if messages[id] == nil {
            messages[id] = []
        }
        var preloadedRecords: [ChatMessageRecord] = []
        // Synchronous WAL snapshot read (< 0.5ms) so synced local history appears on the very first frame.
        if let syncCached = sqliteStore?.readDecodedMessagesNow(convId: id, limit: 50) {
            let decoded = syncCached.map(\.message)
            preloadedRecords = decoded.map { ChatMessageRecord(message: $0) }
            // One write for the whole page (a merge per row copied, sorted and published the list 50 times).
            mergeMessagesIntoMemory(decoded.map { (message: $0, clientId: nil) }, in: id)
            if decoded.count >= 45, hasMoreHistory[id] != true {
                hasMoreHistory[id] = true
            }
        }

        updateCallGateForConversation(id)

        openConversationTask = Task { [weak self] in
            guard let self, let core = await self.ensureCoreEngine() else { return }
            self.pushCoreIdentitiesIfRunning()
            self.pushCoreContactsIfRunning()
            if let v = try? await core.openConversationAndWait(id: id, preloaded: preloadedRecords) {
                await self.waitForMirrorVersion(v)
            }
            await self.syncCachedIdentityPreferencesFromStore()
            // Shapes only: which kind of chat opened and what it holds.
            let more = self.hasMoreHistory[id].map { "\($0)" } ?? "-"
            EngineLog.shared.write("chat open: self=\(id == self.selfConversationId) group=\(ZaloWireParser.isGroupId(id)) "
                + "preloaded=\(preloadedRecords.count) msgs=\(self.messages[id]?.count ?? -1) more=\(more)")
        }
    }

    func closeConversation() {
        openConversationId = nil
        dropMessagePrompts()
        coreLifecycle.core?.closeConversation()
    }

    func loadOlderMessages(_ id: String) {
        guard !id.isEmpty else { return }
        if let loadOlderForTesting { loadOlderForTesting(id); return }
        loadOlderTask = Task { [weak self] in
            guard let self, let core = await self.ensureCoreEngine() else { return }
            self.pushCoreIdentitiesIfRunning()
            if let v = try? await core.loadOlderMessagesAndWait(id: id) {
                await self.waitForMirrorVersion(v)
            }
            await self.syncCachedIdentityPreferencesFromStore()
        }
    }

    // MARK: - Send Text / Mentions

    func sendText(_ text: String, to id: String, quoting quoteId: String? = nil, mentions: [Mention] = [],
                  styles: [TextStyle] = [], urgency: Int = 0, link: LinkCardRecord? = nil) async -> Bool {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty || link != nil, !id.isEmpty else { return false }
        guard let core = coreLifecycle.core else { return false }
        let cliInt = core.nextClientId()
        let cliId = "\(cliInt)"
        let isE2EE = ZaloWireParser.isGroupId(id) ? false : e2eeManager.isE2EEConversationSync(id)
        let tsMs = nowMs()
        let ttlMs = autoDeleteTTL(id)
        let quote = quoteId.flatMap { qid in messages[id]?.first(where: { $0.id == qid }) }
        let quoteBlock = quote.map {
            ChatMessage.Quote(
                senderName: $0.isMine ? "Bạn" : $0.senderName,
                text: $0.text.isEmpty ? "[Tin nhắn]" : $0.text,
                msgId: $0.id,
                cliMsgId: $0.clientId
            )
        }
        var optimistic = ChatMessage(
            id: cliId,
            conversationId: id,
            senderId: profile?.userId ?? "",
            senderName: profile?.displayName ?? "Bạn",
            senderAvatar: profile?.avatar,
            isMine: true,
            kind: link.map {
                .link(title: $0.title.isEmpty ? $0.href : $0.title, url: WebLink.sanitized(URL(string: $0.href)),
                      thumbnail: $0.thumb.isEmpty ? nil : URL(string: $0.thumb), description: $0.desc, source: $0.src)
            } ?? .text,
            text: trimmed.isEmpty ? link?.href ?? text : text,
            date: Date(timeIntervalSince1970: Double(tsMs) / 1000.0),
            status: .sending,
            quote: quoteBlock,
            reactions: [],
            isE2EE: isE2EE,
            mentions: mentions,
            cardButtons: [],
            suggestsStickers: false,
            menu: MessageMenu(json: [
                "forward": "ok",
                "recall": id != selfConversationId,
                "delete": id == selfConversationId ? "plain" : "forMe",
                "pin": ZaloWireParser.isGroupId(id) && id != selfConversationId,
                "star": "star"
            ]),
            clientId: cliId
        )
        if !isE2EE { optimistic.textStyles = styles }
        optimistic.ttlMs = ttlMs
        optimistic.urgency = isE2EE ? 0 : urgency
        // Mirror optimistic row immediately on MainActor so composer-to-row-visible
        // avoids the extra async FFI -> Tokio -> ChangeHub hop; Core's WindowDelta::Patch
        // reconciles identical optimistic, ack, echo-first, or failure removal idempotently.
        isSuppressingDirectMessageSync = true
        mergeMessageIntoMemory(optimistic)
        isSuppressingDirectMessageSync = false

        let mentionRecords = mentions.map {
            MessageMention(uid: $0.uid, pos: Int64($0.pos), len: Int64($0.len), isAll: $0.isAll)
        }
        let styleRecords = styles.map {
            TextStyleRecord(start: Int64($0.start), len: Int64($0.len), st: $0.st)
        }
        guard let outcome = try? await core.sendText(
            convId: id,
            text: text,
            quoteId: quoteId,
            mentions: mentionRecords,
            styles: styleRecords,
            urgency: Int64(urgency),
            clientId: cliInt,
            nowMs: tsMs,
            isE2ee: isE2EE,
            ttlMs: ttlMs,
            link: link
        ) else {
            isSuppressingDirectMessageSync = true
            if var list = messages[id] {
                list.removeAll { $0.id == cliId }
                messages[id] = list
            }
            isSuppressingDirectMessageSync = false
            return false
        }
        await waitForMirrorVersion(outcome.version)
        return outcome.ok
    }

    /// What the server knows about a link typed in the message box; nil when the page has no preview.
    func loadLinkCard(_ link: String) async -> LinkCardRecord? {
        guard let core = coreLifecycle.core, let loaded = try? await core.loadLinkCard(link: link) else { return nil }
        if let log = loaded.log { EngineLog.shared.write(log) }
        return loaded.card
    }

    func mentionCandidates(in id: String, query: String, excluding: [String] = []) async -> [MentionCandidate] {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.mentionCandidates(groupId: id, query: query, excluding: excluding) else {
            return []
        }
        await waitForMirrorVersion(res.version)
        return res.members.map {
            MentionCandidate(id: $0.id, name: $0.name, avatar: $0.avatar.flatMap(URL.init(string:)), isAll: $0.isAll)
        }
    }

    // MARK: - Reactions & Read Receipts

    func reactors(for messageId: String, in conversationId: String) async -> ReactionDetail? {
        guard let msg = messages[conversationId]?.first(where: { $0.id == messageId || $0.clientId == messageId }),
              !msg.reactions.isEmpty else {
            return nil
        }
        let tabsJSON: [[String: Any]] = msg.reactions
            .sorted {
                if $0.count != $1.count { return $0.count > $1.count }
                return (Int($0.icon.type) ?? 0) < (Int($1.icon.type) ?? 0)
            }
            .map { r in
                ["type": r.icon.type, "key": r.icon.key, "emoji": r.icon.emoji, "image": r.icon.image, "total": r.count]
            }

        let cleanMyUid = ZaloWireParser.sanitizeProfileUid(profile?.userId ?? "") ?? ZaloWireParser.stripUserPrefix(profile?.userId ?? "")
        let myKey = cleanMyUid.isEmpty ? "me" : cleanMyUid
        let isOneToOnePeer = !ZaloWireParser.isGroupId(conversationId) && conversationId != selfConversationId
        let sentinelKeys: Set<String> = ["", "__legacy__", "unknown", "-1"]

        struct UserAgg {
            var uid: String
            var isMe: Bool
            var fallbackName: String
            var iconsByType: [String: (icon: ReactionIcon, count: Int)] = [:]
            var total: Int = 0
            var firstType: Int = Int.max
        }
        var aggMap: [String: UserAgg] = [:]

        func addReactionEntry(uid: String, isMe: Bool, fallbackName: String, icon: ReactionIcon, count: Int) {
            guard count > 0 else { return }
            var entry = aggMap[uid] ?? UserAgg(uid: uid, isMe: isMe, fallbackName: fallbackName)
            if let existing = entry.iconsByType[icon.type] {
                entry.iconsByType[icon.type] = (icon: existing.icon, count: existing.count + count)
            } else {
                entry.iconsByType[icon.type] = (icon: icon, count: count)
            }
            entry.total += count
            let typeNum = Int(icon.type) ?? Int.max
            if typeNum < entry.firstType { entry.firstType = typeNum }
            aggMap[uid] = entry
        }

        for r in msg.reactions {
            if !r.userCounts.isEmpty {
                for (rawUid, cnt) in r.userCounts where cnt > 0 {
                    let trimmedUid = rawUid.trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !sentinelKeys.contains(trimmedUid) else { continue }
                    let normalizedUid = ZaloWireParser.sanitizeProfileUid(trimmedUid) ?? trimmedUid
                    let isMe = (normalizedUid == myKey || trimmedUid == myKey || trimmedUid == "0" || trimmedUid == "me")
                    let canonicalUid = isMe ? myKey : normalizedUid
                    addReactionEntry(uid: canonicalUid, isMe: isMe, fallbackName: ReactionDetail.unknownName, icon: r.icon, count: cnt)
                }
            } else {
                if r.includesMe {
                    addReactionEntry(uid: myKey, isMe: true, fallbackName: "Bạn", icon: r.icon, count: 1)
                }
                let otherNames = r.names.filter {
                    let t = $0.trimmingCharacters(in: .whitespacesAndNewlines)
                    return !t.isEmpty && t != "Bạn" && t != ReactionDetail.unknownName
                }
                if !otherNames.isEmpty {
                    for (idx, name) in otherNames.enumerated() {
                        addReactionEntry(uid: "legacy_\(name)_\(idx)", isMe: false, fallbackName: name, icon: r.icon, count: 1)
                    }
                } else if !r.includesMe {
                    if isOneToOnePeer {
                        let peerUid = ZaloWireParser.sanitizeProfileUid(conversationId) ?? conversationId
                        addReactionEntry(uid: peerUid, isMe: false, fallbackName: ReactionDetail.unknownName, icon: r.icon, count: max(1, r.count))
                    } else {
                        let count = max(1, r.people)
                        for idx in 0..<count {
                            addReactionEntry(uid: "u_\(r.icon.type)_\(idx)", isMe: false, fallbackName: ReactionDetail.unknownName, icon: r.icon, count: 1)
                        }
                    }
                }
            }
        }

        let missingProfileUids = aggMap.values.compactMap { entry -> String? in
            guard !entry.isMe, !entry.uid.hasPrefix("legacy_"), !entry.uid.hasPrefix("u_") else { return nil }
            let info = lookupPersonInfo(entry.uid)
            let nameMissing = info == nil
                || info!.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                || info!.name == ReactionDetail.unknownName
                || info!.name == entry.uid
            let avatarMissing = info?.avatar.isEmpty ?? true
            return (nameMissing || avatarMissing) ? entry.uid : nil
        }

        if !missingProfileUids.isEmpty,
           let profileRows = try? await sessionClient.fetchProfileRows(uids: Array(missingProfileUids.prefix(50))) {
            let profilesMap = profileRows.objectValues
            var nextProfiles = cachedProfiles
            var cacheChanged = false
            for (uid, row) in profilesMap {
                let clean = ZaloWireParser.sanitizeProfileUid(uid) ?? ZaloWireParser.stripUserPrefix(uid)
                let fetchedName = ZaloWireParser.preferredName(row)
                let avt = JSONLossless.string(row["avatar"] ?? row["avt"])
                if !clean.isEmpty && (!fetchedName.isEmpty || !avt.isEmpty) {
                    nextProfiles[clean] = ZaloWebKitMigrator.CachedProfile(name: fetchedName, avatar: avt)
                    cacheChanged = true
                }
            }
            if cacheChanged {
                if nextProfiles != cachedProfiles {
                    cachedProfiles = nextProfiles
                }
                if let data = try? JSONEncoder().encode(cachedProfiles) {
                    try? await sqliteStore?.setPreferenceData(key: "cachedProfiles", data: data)
                }
                refreshReactionNames(in: conversationId)
            }
        }

        let sortedUsers = aggMap.values.sorted { a, b in
            if a.total != b.total { return a.total > b.total }
            if a.isMe != b.isMe { return a.isMe }
            if a.firstType != b.firstType { return a.firstType < b.firstType }
            return a.uid < b.uid
        }

        let convIdentity = isOneToOnePeer ? lookupConversationIdentity(conversationId) : (name: "", avatar: nil, members: 0)
        let convSummary = isOneToOnePeer ? conversations.first(where: { $0.id == conversationId }) : nil
        let usersJSON: [[String: Any]] = sortedUsers.map { entry in
            let sortedIcons = entry.iconsByType.values.sorted { a, b in
                if a.count != b.count { return a.count > b.count }
                return (Int(a.icon.type) ?? 0) < (Int(b.icon.type) ?? 0)
            }
            let iconsJSON: [[String: Any]] = sortedIcons.map { item in
                [
                    "type": item.icon.type,
                    "key": item.icon.key,
                    "emoji": item.icon.emoji,
                    "image": item.icon.image,
                    "count": item.count
                ]
            }
            let name: String
            let avatar: String
            if entry.isMe {
                name = "Bạn"
                avatar = profile?.avatar?.absoluteString ?? ""
            } else if entry.uid.hasPrefix("legacy_") || entry.uid.hasPrefix("u_") {
                name = entry.fallbackName
                avatar = ""
            } else {
                let info = lookupPersonInfo(entry.uid)
                var candidateName = info?.name.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                var candidateAvatar = info?.avatar ?? ""

                if isOneToOnePeer {
                    if candidateName.isEmpty || candidateName == entry.uid || candidateName == ReactionDetail.unknownName {
                        let identName = convIdentity.name.trimmingCharacters(in: .whitespacesAndNewlines)
                        let sumName = convSummary?.name.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                        let msgPeerName = !msg.isMine ? msg.senderName.trimmingCharacters(in: .whitespacesAndNewlines) : ""
                        for alt in [identName, sumName, msgPeerName] {
                            if !alt.isEmpty && alt != conversationId && alt != entry.uid && alt != ReactionDetail.unknownName {
                                candidateName = alt
                                break
                            }
                        }
                    }
                    if candidateAvatar.isEmpty {
                        candidateAvatar = convIdentity.avatar?.absoluteString
                            ?? convSummary?.avatar?.absoluteString
                            ?? (!msg.isMine ? (msg.senderAvatar?.absoluteString ?? "") : "")
                    }
                }

                name = (!candidateName.isEmpty && candidateName != ReactionDetail.unknownName) ? candidateName : entry.fallbackName
                avatar = candidateAvatar
            }
            return [
                "uid": entry.uid,
                "name": name,
                "avatar": avatar,
                "isMe": entry.isMe,
                "total": entry.total,
                "icons": iconsJSON
            ]
        }
        return ReactionDetail(json: ["tabs": tabsJSON, "users": usersJSON])
    }

    func reactionImage(_ path: String) -> NSImage? {
        nil
    }

    func markRead(_ id: String) {
        guard !id.isEmpty else { return }
        markReadObserver?(id)
        guard let core = coreLifecycle.core else { return }
        core.markRead(id: id)
    }

    func react(_ emoji: String, to messageId: String, in conversationId: String) {
        Task {
            await performReact(emoji, to: messageId, in: conversationId)
        }
    }

    /// Official "Gỡ": drops every reaction of mine on the message at once (wire: rType -1, rIcon "").
    func removeMyReactions(from messageId: String, in conversationId: String) {
        Task {
            await performReact("", to: messageId, in: conversationId, removeAll: true)
        }
    }

    internal func performReact(_ emoji: String, to messageId: String, in conversationId: String, removeAll: Bool = false) async {
        guard !conversationId.isEmpty, !messageId.isEmpty else { return }
        guard let initialMsg = messages[conversationId]?.first(where: { $0.id == messageId || $0.clientId == messageId }),
              initialMsg.kind != .recalled,
              initialMsg.status != .sending,
              initialMsg.status != .failed else {
            return
        }

        let busyKey = "\(conversationId)|\(initialMsg.id)"
        guard reactionBusyKeys.insert(busyKey).inserted else { return }
        defer { reactionBusyKeys.remove(busyKey) }

        guard let core = coreLifecycle.core else { return }
        let spec = ZaloWireParser.reactionSpec(forEmoji: emoji)
        if removeAll && !initialMsg.reactions.contains(where: \.includesMe) { return }
        let alreadyMine = removeAll || initialMsg.reactions.contains(where: { $0.includesMe && $0.icon.type == "\(spec.rType)" })
        let effectiveType = alreadyMine ? -1 : spec.rType
        let effectiveIcon = alreadyMine ? "" : spec.rIcon
        let myUid = profile?.userId ?? ""
        var overlayToken: UUID?
        if var list = messages[conversationId],
           let idx = list.firstIndex(where: { $0.id == initialMsg.id }) {
            var updated = list[idx]
            Self.mutateReactions(
                &updated.reactions,
                actorUid: myUid,
                myUid: myUid,
                isMe: true,
                rType: "\(effectiveType)",
                rIcon: effectiveIcon,
                allowDuplicateSameUser: true,
                nameLookup: { _ in "Bạn" }
            )
            list[idx] = updated
            overlayToken = beginOptimisticReactionOverlay(
                convId: conversationId,
                msgId: updated.id,
                clientId: updated.clientId,
                reactions: updated.reactions
            )
            isSuppressingDirectMessageSync = true
            messages[conversationId] = list
            isSuppressingDirectMessageSync = false
        }
        if let v = try? await core.react(
            convId: conversationId,
            msgId: messageId,
            emoji: emoji,
            removeAll: removeAll,
            nowMs: nowMs()
        ) {
            if let token = overlayToken {
                resolveOptimisticOverlay(token: token, targetVersion: v)
            }
            await waitForMirrorVersion(v)
        } else if let token = overlayToken {
            cancelOptimisticOverlay(token: token)
        }
    }

    func handleTyping(state: [String: Any]) {
        guard let core = coreLifecycle.core else { return }
        core.handleTyping(stateJson: Self.jsonString(for: state))
    }

    @MainActor
    func notifyTyping(in convId: String) {
        guard let core = coreLifecycle.core else { return }
        let enabled = userDefaults.object(forKey: OlazPrefs.sendTyping) as? Bool ?? true
        core.setSendTypingEnabled(enabled: enabled)
        core.notifyTyping(convId: convId, nowMs: nowMs())
    }

    @MainActor
    func resetOutgoingTyping(in convId: String) {
        guard let core = coreLifecycle.core else { return }
        core.resetOutgoingTyping(convId: convId)
    }
}

/// Per-conversation outgoing typing throttle (10 s) stored outside `ZaloEngine` so engine state stays decoupled.
@MainActor
final class OutgoingTypingThrottle {
    /// The official client sends at most one typing ping per 10 s (`functionTyping`).
    static let defaultInterval: TimeInterval = 10

    let interval: TimeInterval
    private var lastSentByConv: [String: Date] = [:]

    init(interval: TimeInterval = OutgoingTypingThrottle.defaultInterval) {
        self.interval = interval
    }

    func shouldSend(in convId: String, now: Date = Date()) -> Bool {
        let key = convId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else { return false }
        if let last = lastSentByConv[key], now.timeIntervalSince(last) < interval {
            return false
        }
        lastSentByConv[key] = now
        return true
    }

    func reset(in convId: String) {
        let key = convId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else { return }
        lastSentByConv.removeValue(forKey: key)
    }

    func resetAll() {
        lastSentByConv.removeAll()
    }

    func lastSentDate(for convId: String) -> Date? {
        let key = convId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else { return nil }
        return lastSentByConv[key]
    }
}

@MainActor
private enum OutgoingTypingStore {
    private static let byEngine = NSMapTable<ZaloEngine, OutgoingTypingThrottle>.weakToStrongObjects()

    static func throttle(for engine: ZaloEngine) -> OutgoingTypingThrottle {
        if let existing = byEngine.object(forKey: engine) {
            return existing
        }
        let created = OutgoingTypingThrottle()
        byEngine.setObject(created, forKey: engine)
        return created
    }
}

extension ZaloEngine {
    /// Quote fields of one device's E2EE `/api/e2ee/pc/message/quote` entry, as the official `sendMsgQuote` builds them
    /// from the ciphers of [text, quote text, attach JSON, text styles, owner name, owner global id]. The attach cipher
    /// (`qmsgAttach`) is not sent for a text quote (official `transformQuoteMessage`), and `textProperties` only when there are
    /// text styles (official `_&&{textProperties:_}`: empty values are never encrypted). Nil when a cipher is missing.
    nonisolated static func e2eeQuoteFields(ciphers: [String], msgId: Int64, cliMsgId: Int64, msgType: Int64 = 1, ts: Int64, ttl: Int64 = 0) -> [String: Any]? {
        guard ciphers.count >= 6 else { return nil }
        var fields: [String: Any] = [
            "qmsg": ciphers[1],
            "qmsgOwnerDName": ciphers[4],
            "qmsgOwner": ciphers[5],
            "qmsgId": msgId,
            "qmsgCliId": cliMsgId,
            "qmsgType": msgType,
            "qmsgTs": ts,
            "qmsgTTL": ttl,
        ]
        if msgType != 1 { fields["qmsgAttach"] = ciphers[2] }
        if !ciphers[3].isEmpty { fields["textProperties"] = ciphers[3] }
        return fields
    }

    /// Link fields of one device's E2EE `/api/e2ee/pc/message/link` entry, from the ciphers of `encryptLinkMessage`.
    /// The kind of page (`type`) goes in the clear, as in the official client.
    nonisolated static func e2eeLinkFields(ciphers: [String], mediaType: Int64) -> [String: Any]? {
        let names = ["msg", "href", "src", "title", "desc", "thumb", "prmE2EE"]
        guard ciphers.count == names.count else { return nil }
        var fields: [String: Any] = Dictionary(uniqueKeysWithValues: zip(names, ciphers))
        fields["type"] = mediaType
        fields["mentionInfo"] = ""
        return fields
    }
}

extension ZaloEngine {
    /// Official `processRequestResend` -> `_doResend`: a device reported it could not decrypt one of our messages, so
    /// rebuild the session to that device and send the same message (same cliMsgId) to it alone, with `e2ee.retry = 1`.
    /// Text messages only for now; the log keeps shapes (device, kind, codes), never ids or text.
    func resendE2EEMessage(_ request: ZaloE2EEManager.ResendRequest) async {
        let myUid = profile?.userId ?? ""
        let peer = request.peerUid
        guard !myUid.isEmpty,
              let message = (messages[peer] ?? []).first(where: { msg in
                  msg.isMine && (msg.clientId == request.cliMsgId || (!request.msgId.isEmpty && msg.id == request.msgId))
              }) else {
            EngineLog.shared.write("e2ee resend: skip dev=\(request.deviceId) reason=message-not-loaded")
            return
        }
        guard case .text = message.kind, message.quote == nil, !message.text.isEmpty else {
            EngineLog.shared.write("e2ee resend: skip dev=\(request.deviceId) reason=unsupported-kind")
            return
        }
        guard await e2eeManager.reinitSession(
            peerUid: peer, deviceId: request.deviceId, myUid: myUid, webSocket: webSocket, store: sqliteStore) else {
            EngineLog.shared.write("e2ee resend: skip dev=\(request.deviceId) reason=reinit-failed")
            return
        }
        let encrypted = await e2eeManager.encryptTextMessage(
            peerUid: peer, myUid: myUid, text: message.text, onlyDevice: request.deviceId, store: sqliteStore)
        guard let device = encrypted.first, let cipher = device.ciphers.first,
              let clientId = Int64(request.cliMsgId) else {
            EngineLog.shared.write("e2ee resend: skip dev=\(request.deviceId) reason=encrypt-failed")
            return
        }
        guard let entry = ZaloSessionClient.buildE2EEListParamEntry(
            toId: device.toId,
            platform: device.platform,
            clientId: clientId,
            imei: await sessionClient.imei,
            registrationId: device.registrationId,
            senderIid: await e2eeManager.localRegistrationId(),
            ttl: Int(message.ttlMs),
            retry: 1,
            extraFields: ["message": cipher]
        ) else {
            EngineLog.shared.write("e2ee resend: skip dev=\(request.deviceId) reason=entry-failed")
            return
        }
        do {
            _ = try await sessionClient.sendE2EEMessageAPI(
                endpoint: "sms", threadId: peer, isGroup: false, clientId: clientId, listParams: [entry])
            EngineLog.shared.write("e2ee resend: sent dev=\(request.deviceId) cipher=\(E2EEShadow.cipherType(cipher))")
        } catch {
            EngineLog.shared.write("e2ee resend: post failed dev=\(request.deviceId) error=\(type(of: error))")
        }
    }
}
