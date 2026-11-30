import Foundation
import Testing
@testable import Olaz

@Suite("Bỏ ghim ghi chú")
struct GroupNoteUnpinTests {
    /// Official `unpinBoardItem` sends `topic: {topicId, topicType}`; a note row keeps its type 0.
    @Test func unpinTopicKeepsNoteType() {
        let row: [String: Any] = ["id": "123", "type": 0, "params": "{\"title\":\"Họp 9h\"}", "creatorId": "9"]
        let topic = ZaloWireParser.friendBoardUnpinTopics(ref: "123", rawTopic: row)[0]
        #expect(Set(topic.keys) == ["topicId", "topicType"])
        #expect(topic["topicId"] as? String == "123")
        #expect(topic["topicType"] as? Int == 0)
    }
}
