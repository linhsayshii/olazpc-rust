import SwiftUI

/// The official `seen-msg-stt` row under my last message in a small group: the avatars of who has seen it (three, the
/// last slot "+N" when there are more), "Đã xem:" with their names on hover, and the seen / received lists on click.
struct SeenByAvatars: View {
    let read: ReadState

    @Environment(ZaloEngine.self) private var engine
    @State private var showsDetail = false
    private static let maxAvatars = 3

    var body: some View {
        let shown = read.seenBy.count <= Self.maxAvatars ? read.seenBy : Array(read.seenBy.prefix(Self.maxAvatars - 1))
        Button { showsDetail = true } label: {
            HStack(spacing: -3) {
                ForEach(shown, id: \.self) { uid in
                    let person = person(uid)
                    RemoteAvatar(url: person.avatar, name: person.name, size: 14)
                        .overlay(Circle().stroke(.background, lineWidth: 1))
                }
                if read.seenBy.count > Self.maxAvatars {
                    Text("+\(read.seenBy.count - shown.count)")
                        .font(.system(size: 8, weight: .semibold))
                        .frame(width: 14, height: 14)
                        .background(Circle().fill(.quaternary))
                }
            }
        }
        .buttonStyle(.plain)
        .help(tooltip)
        .accessibilityLabel(tooltip)
        .popover(isPresented: $showsDetail, arrowEdge: .bottom) { detail }
    }

    /// Official hover title: "Đã xem:" (+ " Tất cả" when every other member has seen it), then the names.
    private var tooltip: String {
        let names = read.seenBy.map { person($0).name }.joined(separator: ", ")
        return "Đã xem:" + (read.seenByAll ? " Tất cả" : "") + "\n" + names
    }

    private var detail: some View {
        VStack(alignment: .leading, spacing: 10) {
            section("Đã xem", read.seenBy)
            if !read.deliveredTo.isEmpty { section("Đã nhận", read.deliveredTo) }
            Text("(*) Thông tin chi tiết \"Đã xem\", \"Đã nhận\" chỉ hiển thị với nhóm không quá \(ZaloEngine.maxMembersShowingSeen) người")
                .font(.system(size: 11).italic())
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(14)
        .frame(width: 280)
    }

    private func section(_ title: String, _ uids: [String]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("\(title) (\(uids.count))").font(.system(size: 12, weight: .semibold))
            ForEach(uids, id: \.self) { uid in
                let person = person(uid)
                HStack(spacing: 8) {
                    RemoteAvatar(url: person.avatar, name: person.name, size: 24)
                    Text(person.name).font(.system(size: 12.5)).lineLimit(1)
                }
            }
        }
    }

    private func person(_ uid: String) -> (name: String, avatar: URL?) {
        let info = engine.lookupPersonInfo(uid)
        return (info?.name ?? "Người dùng Zalo", info.flatMap { URL(string: $0.avatar) })
    }
}
