import Foundation
import OlazCore

/// "Gửi nhanh số tài khoản" (official `SendBankCard`): the account's saved bank accounts, sent to a chat in one click.
/// Requests, form rules and texts live in `olaz-api` / `olaz-core` (`bank_card`); the sheet keeps the lists it shows.
extension ZaloEngine {
    /// The official bank list; nil when it could not be read.
    func loadBanks() async -> [BankRecord]? {
        guard let core = await ensureCoreEngine(), let res = try? await core.loadBanks() else { return nil }
        if let log = res.log { EngineLog.shared.write(log) }
        return res.banks
    }

    /// Every saved account, page after page; nil when the first page could not be read.
    // shortcut: reads all pages at once (official loads the next page on scroll); fine for the handful of accounts people keep.
    func loadBankCards() async -> [BankCardRecord]? {
        guard let core = await ensureCoreEngine() else { return nil }
        var all: [BankCardRecord] = []
        for page in Int64(0)..<20 {
            guard let res = try? await core.loadBankCards(page: page) else { return page == 0 ? nil : all }
            if let log = res.log { EngineLog.shared.write(log) }
            guard let cards = res.cards else { return page == 0 ? nil : all }
            all += cards
            if !res.hasMore || cards.isEmpty { break }
        }
        return all
    }

    /// "Thêm số tài khoản" (empty `accountId`) or "Lưu chỉnh sửa"; the outcome's text is the official toast.
    func saveBankCard(accountId: String, bin: Int64, number: String, holder: String) async -> BankCardChangeRecord {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.saveBankCard(accountId: accountId, bin: bin, number: number, holder: holder) else {
            return BankCardChangeRecord(ok: false, text: "Có lỗi xảy ra. Vui lòng thử lại.")
        }
        return res
    }

    func deleteBankCard(_ card: BankCardRecord) async -> BankCardChangeRecord {
        guard let core = await ensureCoreEngine(), let res = try? await core.deleteBankCard(card: card) else {
            return BankCardChangeRecord(ok: false, text: "Có lỗi xảy ra. Vui lòng thử lại.")
        }
        return res
    }

    /// Sends a saved account; the card message comes back over the socket. A failure shows the official error text.
    func sendBankCard(_ card: BankCardRecord, to convId: String) async {
        guard let core = await ensureCoreEngine(), let res = try? await core.sendBankCard(convId: convId, card: card) else {
            CardActionCenter.shared.show("Có lỗi xảy ra. Vui lòng thử lại.", in: convId)
            return
        }
        if !res.ok {
            EngineLog.shared.write("bankcard: send failed")
            CardActionCenter.shared.show(res.text, in: convId)
        }
    }
}
