import Foundation
import OlazCore

extension ZaloEngine {
    /// "Tạo ghi chú" (official `createGroupTopicv2` with type 0): a note on the group board, optionally pinned on top.
    /// The request, the error mapping and the texts live in `olaz-api` / `olaz-core` (`features`, ADR-033).
    @discardableResult
    func createGroupNote(_ groupId: String, text: String, pin: Bool) async -> Bool {
        let gid = ZaloWireParser.groupConvId(groupId)
        guard let core = await ensureCoreEngine(),
              let res = try? await core.createGroupNote(groupId: groupId, text: text, pin: pin) else { return false }
        if res.refreshPins { await refreshBoardPins(for: gid) }
        CardActionCenter.shared.show(res.text, in: gid)
        return res.ok
    }
}
