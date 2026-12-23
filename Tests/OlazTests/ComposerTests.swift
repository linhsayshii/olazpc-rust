import Testing
import Foundation
@testable import Olaz

/// The reminder sheet: title limits and time chips.
@MainActor
struct ComposerTests {
    @Test func reminderTitleLimits() {
        let info = ReminderComposeInfo(allowed: true, hidden: false, text: "", isGroup: false, canPin: false, pinToggle: false,
                                       titleMaxChars: 10, titleMaxBytes: 12)
        #expect(!info.titleTooLong("abc"))
        #expect(info.titleTooLong(String(repeating: "a", count: 10)))
        // 5 characters, 15 UTF-8 bytes.
        #expect(info.titleTooLong("ệệệệệ"))
    }

    @Test func reminderChips() throws {
        var calendar = Calendar.current
        calendar.timeZone = .current
        let now = try #require(calendar.date(from: DateComponents(year: 2026, month: 10, day: 27, hour: 22, minute: 50, second: 41)))
        let in30 = ReminderComposeSheet.time(for: .in30, from: now)
        #expect(calendar.component(.second, from: in30) == 0)
        #expect(calendar.component(.hour, from: in30) == 23 && calendar.component(.minute, from: in30) == 20)
        let tomorrow = ReminderComposeSheet.time(for: .tomorrow9, from: now)
        #expect(calendar.component(.day, from: tomorrow) == 28 && calendar.component(.hour, from: tomorrow) == 9 && calendar.component(.minute, from: tomorrow) == 0)
    }
}
