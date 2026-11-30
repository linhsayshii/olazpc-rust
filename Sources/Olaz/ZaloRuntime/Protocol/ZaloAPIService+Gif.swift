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

    /// Sends a GIF; the message itself arrives back over the socket like any own message.
    @discardableResult
    func sendGif(_ gif: GifItem, to convId: String) async -> Bool {
        guard let core = await ensureCoreEngine(), let res = try? await core.sendGif(convId: convId, gif: gif.record) else {
            return false
        }
        if let log = res.log { EngineLog.shared.write(log) }
        if let text = res.text { CardActionCenter.shared.show(text, in: convId) }
        return res.ok
    }
}
