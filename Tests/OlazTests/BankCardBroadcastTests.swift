import Foundation
import Testing
import OlazCore
@testable import Olaz

@Suite("Gửi nhanh số tài khoản và tin đồng thời")
struct BankCardBroadcastTests {
    /// The calendar keys the Rust quota compares: same day ⇒ same keys, next day ⇒ new day key only (mid-week).
    @Test func broadcastPeriodKeys() throws {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = try #require(TimeZone(identifier: "Asia/Ho_Chi_Minh"))
        let wed = try #require(cal.date(from: DateComponents(year: 2026, month: 12, day: 9, hour: 8)))
        let wedNight = try #require(cal.date(from: DateComponents(year: 2026, month: 12, day: 9, hour: 23)))
        let thu = try #require(cal.date(from: DateComponents(year: 2026, month: 12, day: 10, hour: 8)))
        let a = ZaloEngine.broadcastPeriod(wed, calendar: cal)
        let b = ZaloEngine.broadcastPeriod(wedNight, calendar: cal)
        let c = ZaloEngine.broadcastPeriod(thu, calendar: cal)
        #expect(a == b)
        #expect(c.day == a.day + 1 && c.week == a.week && c.month == a.month)
    }

    /// The bridged rules: three a day, then the official refusal text.
    @Test func quotaThroughTheBridge() {
        var q = BroadcastQuotaRecord(day: 0, week: 0, month: 0, dayCount: 0, weekCount: 0, monthCount: 0)
        for _ in 0..<3 {
            #expect(broadcastRefusal(quota: q, day: 5, week: 1, month: 1, recipients: 2, text: "hi") == nil)
            q = broadcastRecorded(quota: q, day: 5, week: 1, month: 1)
        }
        #expect(broadcastRefusal(quota: q, day: 5, week: 1, month: 1, recipients: 2, text: "hi")
                == "Hiện bạn đã gửi quá giới hạn cho phép, vui lòng thử lại sau")
        #expect(broadcastMaxRecipients() == 10)
        #expect(bankFormIsValid(bin: 970436, number: "0123", holder: "NGUYEN VAN A"))
        #expect(bankNumberError(number: "01 23") != nil)
    }
}
