import OlazCore
import SwiftUI

/// The link card above the message box (official `_checkInputLink`). When a draft gets one is decided in
/// `olaz-core/links.rs`; this keeps the card on screen until it is closed or sent.
@MainActor @Observable
final class LinkPreview {
    /// The link of the card on screen, nil when there is none.
    private(set) var link: String?
    /// What the server knows about `link`; nil while it loads.
    private(set) var card: LinkCardRecord?
    /// Last link looked up in this draft: a card closed by hand stays closed while the link is the same.
    @ObservationIgnored private var last: String?
    @ObservationIgnored private var loading: Task<LinkCardRecord?, Never>?

    /// Longest time a message waits for its card (official `MAX_DELAY`).
    static let maxDelay = Duration.seconds(2)

    func check(_ draft: String, previous: String, quoting: Bool, load: @escaping @MainActor (String) async -> LinkCardRecord?) {
        if draft.isEmpty, link == nil { last = nil }
        // Typing adds one character at a time; more at once is a paste, whose link is complete.
        let pasted = draft.count > previous.count + 1
        switch checkDraftLink(text: draft, shown: link, last: last, quoting: quoting, pasted: pasted) {
        case .keep: break
        case .close: close()
        case .closeAndForget: reset()
        case .load(let found):
            close()
            (link, last) = (found, found)
            let task = Task { await load(found) }
            loading = task
            Task {
                let card = await task.value
                guard loading == task else { return }
                if let card { self.card = card } else { close() }
            }
        }
    }

    /// Takes the card away; the same link does not bring it back.
    func close() {
        link = nil
        card = nil
        loading = nil
    }

    func reset() {
        close()
        last = nil
    }

    /// Hands the card over to the message being sent and starts over; one still loading gets `maxDelay` to arrive.
    func take() -> () async -> LinkCardRecord? {
        let (card, loading) = (card, loading)
        reset()
        return {
            guard card == nil, let loading else { return card }
            let (results, first) = AsyncStream.makeStream(of: LinkCardRecord?.self)
            Task { first.yield(await loading.value) }
            Task {
                try? await Task.sleep(for: Self.maxDelay)
                first.yield(nil)
            }
            for await result in results { return result }
            return nil
        }
    }
}

struct LinkPreviewCard: View {
    let preview: LinkPreview

    var body: some View {
        if let link = preview.link {
            HStack(spacing: 10) {
                Group {
                    if let card = preview.card {
                        RemoteImage(url: URL(string: card.thumb), maxPixelSize: 128) {
                            Image(systemName: "link").font(.system(size: 20)).foregroundStyle(.secondary)
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                        }
                    } else {
                        ProgressView().controlSize(.small).frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                }
                .frame(width: 64, height: 64)
                .background(.quaternary)
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                VStack(alignment: .leading, spacing: 2) {
                    if let card = preview.card {
                        Text(card.title.isEmpty ? card.href : card.title)
                            .font(.system(size: 13, weight: .semibold)).lineLimit(1)
                        if !card.desc.isEmpty {
                            Text(card.desc).font(.system(size: 12)).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Text(card.src.isEmpty ? link : card.src)
                            .font(.system(size: 11.5)).foregroundStyle(.tertiary).lineLimit(1)
                    } else {
                        Text("Đang lấy thông tin...").font(.system(size: 13, weight: .semibold))
                        Text(link).font(.system(size: 11.5)).foregroundStyle(.tertiary).lineLimit(1)
                    }
                }
                Spacer(minLength: 0)
                Button("Đóng xem trước liên kết", systemImage: "xmark") { preview.close() }
                    .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(.secondary)
            }
            .padding(10)
            .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
            .transition(.move(edge: .bottom).combined(with: .opacity))
        }
    }
}
