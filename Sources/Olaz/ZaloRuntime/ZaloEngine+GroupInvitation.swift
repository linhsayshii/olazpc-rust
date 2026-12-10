import Foundation
import OlazCore

/// "Lời mời vào nhóm" (official contacts tab `GROUP_INVITATION`, `/api/group/inv-box/*`). Requests, error texts and
/// expiry wording live in `olaz-api` / `olaz-core` (`features`, ADR-033); `engine.groupInvitations` is a view cache
/// assigned only from their results.
extension ZaloEngine {
    func loadGroupInvitations() async {
        guard let core = await ensureCoreEngine(),
              let rows = try? await core.loadGroupInvitations(nowMs: nowMs()) else { return }
        // `try?` flattens: a throw or a nil (failed call) both return above and keep what is shown
        // (official `getReceivedInvitations` error path).
        groupInvitations = rows
    }

    /// "Tham gia": on success opens the group chat (official `openConversation(…fromGroupInvitation)`).
    func joinGroupInvitation(_ invitation: GroupInvitationRecord) async {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.joinGroupInvitation(groupId: invitation.groupId,
                                                            pendingReview: invitation.pendingReview) else { return }
        if res.remove {
            groupInvitations?.removeAll { $0.groupId == invitation.groupId }
        } else if res.pendingReview, let i = groupInvitations?.firstIndex(where: { $0.groupId == invitation.groupId }) {
            groupInvitations?[i].pendingReview = true
        }
        if let text = res.text { postGroupInvitationNotice(ok: res.ok, text: text) }
        if res.ok {
            refreshContacts()
            openContactConversation(ZaloWireParser.groupConvId(invitation.groupId))
        }
    }

    /// "Từ chối", optionally blocking the group's invitations and / or the inviter (official decline popup).
    func declineGroupInvitation(_ invitation: GroupInvitationRecord, blockGroup: Bool, blockInviter: Bool) async {
        guard let core = await ensureCoreEngine(),
              let res = try? await core.declineGroupInvitation(groupId: invitation.groupId, blockGroup: blockGroup) else {
            return
        }
        if let log = res.log { EngineLog.shared.write(log) }
        if res.ok {
            groupInvitations?.removeAll { $0.groupId == invitation.groupId }
            if blockInviter, !invitation.inviterId.isEmpty {
                await setBlocked(invitation.inviterId, blocked: true, name: invitation.inviterName)
            }
        }
        if let text = res.text { postGroupInvitationNotice(ok: res.ok, text: text) }
    }

    private func postGroupInvitationNotice(ok: Bool, text: String) {
        groupInvitationNotice = ContactsState.Notice(seq: (groupInvitationNotice?.seq ?? 0) + 1, ok: ok, text: text)
    }
}
