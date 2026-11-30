import Foundation
import Testing
@testable import Olaz

@Suite("Tin nhắn nhanh")
struct QuickMessageTests {
    /// The composer's "/" filter (list parsing and request payloads are tested in `olaz-api`).
    @Test func matches() {
        let items = [
            QuickMessage(id: "11", keyword: "chao", text: "Xin chào bạn"),
            QuickMessage(id: "12", keyword: "camon", text: "Cảm ơn nhé"),
        ]
        #expect(QuickMessage.matches("/ch", in: items).map(\.keyword) == ["chao"])
        #expect(QuickMessage.matches("/", in: items).count == 2)
        #expect(QuickMessage.matches("chao", in: items).isEmpty)
        #expect(QuickMessage.matches("/ch\nx", in: items).isEmpty)
    }
}
