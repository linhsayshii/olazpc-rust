import Foundation
import Testing
@testable import Olaz

@Suite("Quản trị nhóm")
struct GroupAdminTests {
    @Test func rolesFromDetail() {
        let roles = GroupRoles.from([
            "creatorId": "100", "adminIds": ["200", "100", "300"], "setting": ["joinAppr": 1, "blockName": 0],
        ])
        #expect(roles.owner == "100")
        #expect(roles.admins == ["200", "300"])
        #expect(roles.joinApproval)
        #expect(roles.canManage("200") && !roles.canManage("400"))
    }
}
