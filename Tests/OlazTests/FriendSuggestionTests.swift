import Foundation
import OlazCore
import Testing
@testable import Olaz

@Suite("Gợi ý kết bạn và nhóm chung")
struct FriendSuggestionTests {
    /// Card fields come from the core record as is (sorting, texts and greeting are tested in `olaz-core`).
    @Test func recordMapping() {
        let s = FriendSuggestion(record: FriendSuggestionRecord(
            uid: "11", name: "", zaloName: "an", avatar: "", source: 90, recommSrc: 90, recommType: 1,
            groupIds: ["5"], sourceText: "Có thể bạn quen", defaultMessage: "Xin chào"))
        #expect(s.id == "11")
        #expect(s.name == "Người dùng Zalo")
        #expect(s.avatar == nil)
        #expect(s.groupIds == ["5"])
        #expect(mutualGroupsText(3) == "3 nhóm chung")
    }
}
