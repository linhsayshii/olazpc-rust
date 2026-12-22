import Foundation
import OlazCore

/// GIF search and send (official `searchGif` / `getGifTrending` on the sticker host, `sendGif` on the file host); the
/// requests and rules live in `olaz-api` / `olaz-core` (`features`, ADR-033).
struct GifItem: Identifiable, Equatable, Sendable {
    let id: String
    var url: URL
    var thumb: URL
    var width: Int
    var height: Int

    init(id: String, url: URL, thumb: URL, width: Int, height: Int) {
        self.id = id
        self.url = url
        self.thumb = thumb
        self.width = width
        self.height = height
    }

    /// A row parsed by `olaz-api` (`parse_gif_row`); nil when the URL does not parse.
    init?(record: GifRecord) {
        guard let url = URL(string: record.url) else { return nil }
        self.init(id: record.id, url: url, thumb: URL(string: record.thumb) ?? url,
                  width: Int(record.width), height: Int(record.height))
    }

    var record: GifRecord {
        GifRecord(id: id, url: url.absoluteString, thumb: thumb.absoluteString, width: Int64(width), height: Int64(height))
    }
}

extension ZaloEngine {
    /// GIF search, trending for an empty query (`olaz-core` `features`, ADR-033).
    func searchGifs(_ keyword: String) async -> [GifItem] {
        guard let core = await ensureCoreEngine(), let res = try? await core.searchGifs(keyword: keyword) else { return [] }
        if let log = res.log { EngineLog.shared.write(log) }
        return res.rows.compactMap(GifItem.init(record:))
    }

    /// Sends a GIF; the message itself arrives back over the socket like any own message (not in an E2EE chat).
    @discardableResult
    func sendGif(_ gif: GifItem, to convId: String) async -> Bool {
        if !ZaloWireParser.isGroupId(convId), await e2eeManager.isE2EEConversation(convId) {
            return await sendE2EEGif(gif, to: convId)
        }
        guard let core = await ensureCoreEngine(), let res = try? await core.sendGif(convId: convId, gif: gif.record, ttlMs: autoDeleteTTL(convId)) else {
            return false
        }
        if let log = res.log { EngineLog.shared.write(log) }
        if let text = res.text { CardActionCenter.shared.show(text, in: convId) }
        return res.ok
    }

    /// Official E2EE `sendGif` (cmd 16011, endpoint `gif`): link, size JSON and still image are encrypted. A failure
    /// shows the same text as the plain send and never falls back to it.
    private func sendE2EEGif(_ gif: GifItem, to convId: String) async -> Bool {
        let myUid = profile?.userId ?? ""
        do {
            guard !myUid.isEmpty, await e2eeManager.ensureSessions(
                forPeer: convId, myUid: myUid, webSocket: webSocket, store: sqliteStore) else {
                throw ZaloSessionError(code: -1, message: "no open Signal session", url: "/api/e2ee/pc/message/gif")
            }
            let devices = await e2eeManager.encryptGifMessage(
                peerUid: convId, myUid: myUid, url: gif.url.absoluteString,
                paramsJSON: Self.jsonString(for: ["width": gif.width, "height": gif.height]),
                thumb: gif.thumb.absoluteString, store: sqliteStore)
            let clientId = await sessionClient.nextClientId()
            let senderIid = await e2eeManager.localRegistrationId()
            let imei = await sessionClient.imei
            let ttl = Int(autoDeleteTTL(convId))
            let listParams: [E2EEListParamEntry] = devices.compactMap { dev in
                guard let fields = Self.e2eeGifFields(ciphers: dev.ciphers, width: gif.width, height: gif.height) else { return nil }
                return ZaloSessionClient.buildE2EEListParamEntry(
                    toId: dev.toId, platform: dev.platform, clientId: clientId, imei: imei,
                    registrationId: dev.registrationId, senderIid: senderIid, ttl: ttl, extraFields: fields)
            }
            guard !listParams.isEmpty else {
                throw ZaloSessionError(code: -1, message: "no peer payloads", url: "/api/e2ee/pc/message/gif")
            }
            let sent = try await sessionClient.sendE2EEMessageAPI(
                endpoint: "gif", threadId: convId, isGroup: false, clientId: clientId, listParams: listParams)
            // The echo of an own E2EE message cannot be read here, so the row is written now.
            await recordUploadedMessage(
                convId: convId, msgId: sent.msgId, cliId: sent.cliMsgId, kind: .gif(url: gif.url), text: "[GIF]", isE2EE: true)
            return true
        } catch {
            EngineLog.shared.write("sendGif e2ee failed: code=\((error as? ZaloSessionError)?.code ?? -1)")
            CardActionCenter.shared.show("Không gửi được GIF", in: convId)
            return false
        }
    }

    /// The `gif` fields of one device entry; `ciphers` is what `encryptGifMessage` returned for it.
    nonisolated static func e2eeGifFields(ciphers: [String], width: Int, height: Int) -> [String: Any]? {
        guard ciphers.count == 3 else { return nil }
        return ["href": ciphers[0], "prmE2EE": ciphers[1], "thumb": ciphers[2], "width": width, "height": height,
                "msg": "", "type": 0, "src": -1, "action": "recommend.gif"]
    }
}
