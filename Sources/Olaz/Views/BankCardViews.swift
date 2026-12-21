import SwiftUI
import OlazCore

/// "Gửi nhanh số tài khoản" (official SEND_BANK_CARD menu and BANK_ACCOUNT_MANAGEMENT modal) as one sheet: the saved
/// accounts to send with one click, then "Quản lý số tài khoản" and the add / edit form. Rules and texts come from
/// `olaz-core` (`bank_card`).
struct BankCardSheet: View {
    let conversationId: String

    private enum Page: Equatable { case send, manage, form(BankCardRecord?) }

    @Environment(ZaloEngine.self) private var engine
    @Environment(\.dismiss) private var dismiss
    @State private var page = Page.send
    @State private var banks: [BankRecord] = []
    @State private var cards: [BankCardRecord] = []
    /// nil while loading, false when the list could not be read.
    @State private var loaded: Bool?
    @State private var notice: String?
    @State private var deleting: BankCardRecord?

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            Group {
                switch page {
                case .send: sendPage
                case .manage: managePage
                case .form(let card):
                    BankCardForm(card: card, banks: banks) { text in
                        notice = text
                        page = .manage
                        Task { await reload() }
                    } cancel: { page = .manage }
                }
            }
            .frame(maxHeight: .infinity)
            if let notice {
                Text(notice).font(.system(size: 12)).foregroundStyle(.secondary)
                    .padding(.horizontal, 16).padding(.bottom, 10)
                    .transition(.opacity)
            }
        }
        .frame(width: 380, height: 460)
        .task { await reload() }
        .alert("Xoá số tài khoản", isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
               presenting: deleting) { card in
            Button("Xoá", role: .destructive) { Task { await delete(card) } }
            Button("Hủy", role: .cancel) {}
        } message: { card in
            Text("Số tài khoản \(card.bankNumber) sẽ được xóa. Bạn có chắc chắn muốn xóa?")
        }
    }

    private var header: some View {
        HStack(spacing: 8) {
            if page != .send {
                Button("Quay lại", systemImage: "chevron.left") {
                    notice = nil
                    page = page == .manage ? .send : .manage
                }
                .labelStyle(.iconOnly).buttonStyle(.plain)
            }
            Text(title).font(.system(size: 15, weight: .semibold))
            Spacer()
            Button("Đóng", systemImage: "xmark") { dismiss() }
                .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(.secondary)
        }
        .padding(.horizontal, 16).padding(.vertical, 12)
    }

    private var title: String {
        switch page {
        case .send: "Gửi nhanh số tài khoản"
        case .manage: "Quản lý số tài khoản"
        case .form(let card): card == nil ? "Thêm số tài khoản" : "Chỉnh sửa số tài khoản"
        }
    }

    // MARK: Pages

    @ViewBuilder private var sendPage: some View {
        if loaded == nil {
            ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if loaded == false {
            VStack(spacing: 12) {
                Text(bankCardListErrorText()).font(.system(size: 13)).foregroundStyle(.secondary)
                Button("Thử lại") { Task { await reload() } }.buttonStyle(.glass)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if cards.isEmpty {
            empty(title: nil)
        } else {
            ScrollView {
                LazyVStack(spacing: 4) {
                    ForEach(cards, id: \.accountId) { card in
                        Button {
                            let target = conversationId
                            Task { await engine.sendBankCard(card, to: target) }
                            dismiss()
                        } label: { row(card) }
                            .buttonStyle(.plain)
                    }
                }
                .padding(10)
            }
            Divider()
            HStack {
                Spacer()
                Button("Quản lý") { page = .manage }.buttonStyle(.glass)
            }
            .padding(.horizontal, 16).padding(.vertical, 10)
        }
    }

    @ViewBuilder private var managePage: some View {
        if cards.isEmpty {
            empty(title: "Chưa có số tài khoản")
        } else {
            ScrollView {
                LazyVStack(spacing: 4) {
                    ForEach(cards, id: \.accountId) { card in
                        HStack(spacing: 4) {
                            row(card)
                            Button("Chỉnh sửa số tài khoản", systemImage: "pencil") { notice = nil; page = .form(card) }
                                .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(.secondary)
                            Button("Xoá số tài khoản", systemImage: "trash") { deleting = card }
                                .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(.secondary)
                                .padding(.trailing, 6)
                        }
                    }
                }
                .padding(10)
            }
            Divider()
            Button("Thêm số tài khoản", systemImage: "plus") { notice = nil; page = .form(nil) }
                .buttonStyle(.glass).frame(maxWidth: .infinity)
                .padding(.horizontal, 16).padding(.vertical, 10)
                .disabled(banks.isEmpty)
        }
    }

    private func empty(title: String?) -> some View {
        VStack(spacing: 10) {
            Image(systemName: "creditcard").font(.system(size: 34)).foregroundStyle(.tint)
            if let title { Text(title).font(.system(size: 14, weight: .semibold)) }
            Text("Thêm số tài khoản để gửi nhanh mà không cần nhập tay")
                .font(.system(size: 12.5)).foregroundStyle(.secondary).multilineTextAlignment(.center)
            Button("Thêm số tài khoản", systemImage: "plus") { notice = nil; page = .form(nil) }
                .buttonStyle(.glassProminent)
                .disabled(banks.isEmpty)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// Official row: bank logo, the number with its "Mặc định" tag, then "ngân hàng • chủ tài khoản".
    private func row(_ card: BankCardRecord) -> some View {
        let bank = banks.first { $0.bin == card.bin }
        return HStack(spacing: 12) {
            BankLogo(bank: bank)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(card.bankNumber).font(.system(size: 14, weight: .semibold))
                    if card.isDefault {
                        Text("Mặc định").font(.system(size: 10.5, weight: .medium))
                            .padding(.horizontal, 5).padding(.vertical, 1)
                            .background(Capsule().fill(.tint.opacity(0.15)))
                            .foregroundStyle(.tint)
                    }
                }
                Text("\(bank?.shortName ?? "") • \(card.holderName)")
                    .font(.system(size: 12.5)).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 8).padding(.vertical, 6)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }

    // MARK: Actions

    private func reload() async {
        async let loadedBanks = engine.loadBanks()
        async let loadedCards = engine.loadBankCards()
        let (b, c) = await (loadedBanks, loadedCards)
        // Official: no bank list is an error too (the rows could not show their bank).
        if let b, let c {
            banks = b
            cards = c
            loaded = true
        } else {
            loaded = false
        }
    }

    private func delete(_ card: BankCardRecord) async {
        let res = await engine.deleteBankCard(card)
        notice = res.text
        if res.ok { await reload() }
    }
}

/// The bank's logo, or a bank glyph while it loads or when the bank is unknown.
private struct BankLogo: View {
    let bank: BankRecord?

    var body: some View {
        RemoteImage(url: bank.flatMap { URL(string: $0.logo) }, contentMode: .fit, maxPixelSize: 96) {
            Image(systemName: "building.columns").foregroundStyle(.secondary)
        }
        .frame(width: 32, height: 32)
        .clipShape(RoundedRectangle(cornerRadius: 4))
    }
}

/// The official add / edit form: "Ngân hàng" picked from a searchable list, "Số tài khoản", "Chủ tài khoản".
private struct BankCardForm: View {
    let card: BankCardRecord?
    let banks: [BankRecord]
    let done: (String) -> Void
    let cancel: () -> Void

    @Environment(ZaloEngine.self) private var engine
    @State private var bin: Int64?
    @State private var number = ""
    @State private var holder = ""
    @State private var query = ""
    @State private var picking = false
    @State private var busy = false
    @State private var message: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            field("Ngân hàng") {
                Button { picking.toggle() } label: {
                    HStack(spacing: 8) {
                        if let bank = selectedBank {
                            BankLogo(bank: bank).frame(width: 20, height: 20)
                            Text(bank.shortName)
                        } else {
                            Image(systemName: "building.columns").foregroundStyle(.secondary)
                            Text("Chọn ngân hàng").foregroundStyle(.secondary)
                        }
                        Spacer()
                        Image(systemName: "chevron.down").font(.system(size: 11)).foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 10).padding(.vertical, 7)
                    .background(RoundedRectangle(cornerRadius: 8).strokeBorder(.quaternary))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .popover(isPresented: $picking, arrowEdge: .bottom) { bankList }
            }
            field("Số tài khoản", error: bankNumberError(number: number)) {
                TextField("Nhập số tài khoản", text: $number).textFieldStyle(.roundedBorder)
            }
            field("Chủ tài khoản", error: bankHolderError(holder: holder)) {
                TextField("Nhập chủ tài khoản", text: $holder).textFieldStyle(.roundedBorder)
            }
            Spacer(minLength: 0)
            SheetFooter(message: message, action: card == nil ? "Thêm số tài khoản" : "Lưu chỉnh sửa", busy: busy,
                        disabled: !bankFormIsValid(bin: bin, number: number, holder: holder), cancel: cancel) {
                Task { await save() }
            }
            .padding(.horizontal, -16)
        }
        .padding(16)
        .onAppear {
            bin = card?.bin
            number = card?.bankNumber ?? ""
            holder = card?.holderName ?? ""
        }
    }

    private var selectedBank: BankRecord? { banks.first { $0.bin == bin } }

    private var bankList: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Danh sách ngân hàng").font(.system(size: 13, weight: .bold))
            TextField("Tìm kiếm", text: $query).textFieldStyle(.roundedBorder)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(searchBanks(banks: banks, query: query), id: \.bin) { bank in
                        Button {
                            bin = bank.bin
                            picking = false
                        } label: {
                            HStack(spacing: 8) {
                                BankLogo(bank: bank)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(bank.shortName).font(.system(size: 13, weight: .bold))
                                    Text(bank.name).font(.system(size: 12)).foregroundStyle(.secondary).lineLimit(2)
                                }
                                Spacer(minLength: 0)
                                if bank.bin == bin { Image(systemName: "checkmark").foregroundStyle(.tint) }
                            }
                            .padding(.vertical, 4)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
        .padding(12)
        .frame(width: 320, height: 340)
    }

    private func field(_ label: String, error: String? = nil, @ViewBuilder content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(label).font(.system(size: 12.5, weight: .medium))
            content()
            if let error { Text(error).font(.system(size: 11.5)).foregroundStyle(.red) }
        }
    }

    private func save() async {
        guard let bin else { return }
        busy = true; message = nil
        let res = await engine.saveBankCard(accountId: card?.accountId ?? "", bin: bin, number: number, holder: holder)
        busy = false
        if res.ok { done(res.text) } else { message = res.text }
    }
}

/// A bank card in a chat. The server draws each card as an HTML page (zinstant template 11845) that holds the bank's
/// own background, logo and QR; the core reads those out and this lays them out like the official template (300×192,
/// white text, one background image per bank).
struct BankCardBubble: View {
    let url: URL?
    let conversationId: String

    static let size = CGSize(width: 300, height: 192)
    /// Faces already read, so a row scrolled back in does not flash its loading state.
    @MainActor static var faces: [URL: BankCardFaceRecord] = [:]

    @State private var face: BankCardFaceRecord?
    @State private var failed = false
    @State private var attempt = 0

    init(url: URL?, conversationId: String) {
        self.url = url
        self.conversationId = conversationId
        _face = State(initialValue: url.flatMap { Self.faces[$0] })
    }

    var body: some View {
        ZStack {
            if let face {
                card(face)
                    // The template's own click action on PC (`action.zinstant.show.toast` on `vw_card`).
                    .onTapGesture { CardActionCenter.shared.show("Mở Zalo quét mã QR để chuyển khoản", in: conversationId) }
            } else if failed {
                VStack(spacing: 6) {
                    Image(systemName: "exclamationmark.circle").font(.system(size: 20))
                    Text("Tải nội dung không thành công")
                    Button("Thử lại") { attempt += 1 }.buttonStyle(.link).foregroundStyle(.tint)
                }
                .font(.system(size: 13))
                .foregroundStyle(.secondary)
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .frame(width: Self.size.width, height: Self.size.height)
        .background(.quaternary)
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .task(id: "\(attempt)|\(url?.absoluteString ?? "")") { await load() }
    }

    private func card(_ face: BankCardFaceRecord) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                image(face.logo).frame(width: 32, height: 32).clipShape(RoundedRectangle(cornerRadius: 6))
                Text(face.bankName).font(.system(size: 14)).lineLimit(2)
            }
            Spacer(minLength: 0)
            HStack(alignment: .bottom, spacing: 4) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(face.number).font(.system(size: 16, weight: .bold)).foregroundStyle(.white).lineLimit(1)
                        .minimumScaleFactor(0.7)
                    Text(face.caption).font(.system(size: 13)).lineLimit(1).minimumScaleFactor(0.85)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                // 100×100 with the 2 pt border around the picture, not over its white margin.
                image(face.qr).frame(width: 96, height: 96)
                    .padding(2)
                    .overlay { RoundedRectangle(cornerRadius: 3).strokeBorder(.white.opacity(0.25), lineWidth: 2) }
                    .accessibilityLabel("Mã QR chuyển khoản")
            }
        }
        .foregroundStyle(.white.opacity(0.7))
        .padding(12)
        .frame(width: Self.size.width, height: Self.size.height)
        .background {
            // The text is white on every card, so the stand-in for a background still loading is dark.
            RemoteImage(url: URL(string: face.background), maxPixelSize: 900) { Color(white: 0.25) }
        }
    }

    private func image(_ link: String) -> some View {
        RemoteImage(url: URL(string: link), contentMode: .fit, maxPixelSize: 440) { Color.white.opacity(0.2) }
    }

    private func load() async {
        guard face == nil else { return }
        failed = false
        guard let url, let data = try? await MediaLoader.shared.data(for: url),
              let read = parseBankCardHtml(html: String(decoding: data, as: UTF8.self)) else {
            if !Task.isCancelled { failed = true }
            return
        }
        Self.faces[url] = read
        face = read
    }
}
