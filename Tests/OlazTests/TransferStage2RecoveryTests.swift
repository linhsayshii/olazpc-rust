import Foundation
import Testing
@testable import Olaz

/// Phone → PC transfer, stage 2: a message `sync request` sent while the WebSocket is reconnecting comes back with no
/// ack at once (`ack_code=-1`). Stage 2 used to retry with a smaller batch, find the socket unauthenticated at the top
/// of the loop and `break` without a log line, and the transfer then read "Đồng bộ hoàn tất" with most chats missing.
@Suite struct TransferStage2RecoveryTests {
    private actor AuthFlip {
        private var calls = 0
        private let authedFromCall: Int?
        init(authedFromCall: Int?) { self.authedFromCall = authedFromCall }
        func next() -> Bool {
            calls += 1
            guard let authedFromCall else { return false }
            return calls >= authedFromCall
        }
        var count: Int { calls }
    }

    @Test func requestNotSentWhileSocketDownWaitsForReauthInsteadOfStopping() {
        // The logged failure: `ussidx=4 parts=30 ack_code=-1` with the socket down.
        #expect(ZaloEngine.stage2AckFailureAction(ackCode: -1, wsAuthed: false, batchSize: 30, reauthResends: 0)
            == .awaitReauthAndResend)
        // Still down after a smaller-batch retry: resend after reconnect, not a silent stop.
        #expect(ZaloEngine.stage2AckFailureAction(ackCode: -1, wsAuthed: false, batchSize: 10, reauthResends: 1)
            == .awaitReauthAndResend)
        // Resends are bounded; then the transfer fails visibly.
        #expect(ZaloEngine.stage2AckFailureAction(
            ackCode: -1, wsAuthed: false, batchSize: 30, reauthResends: ZaloEngine.stage2MaxReauthResends
        ) == .fail(code: -1))
    }

    @Test func failedAckWithSocketUpKeepsSmallerBatchRetryThenFails() {
        #expect(ZaloEngine.stage2AckFailureAction(ackCode: -1, wsAuthed: true, batchSize: 30, reauthResends: 0)
            == .retrySmallerBatch(10))
        #expect(ZaloEngine.stage2AckFailureAction(ackCode: -1, wsAuthed: true, batchSize: 10, reauthResends: 0)
            == .fail(code: -1))
        // 211 (phone busy) is not retried with a smaller batch.
        #expect(ZaloEngine.stage2AckFailureAction(ackCode: 211, wsAuthed: true, batchSize: 30, reauthResends: 0)
            == .fail(code: 211))
    }

    @Test func waitForWebSocketAuthReturnsOnceTheSocketIsBack() async {
        let flip = AuthFlip(authedFromCall: 3)
        let back = await ZaloEngine.waitForWebSocketAuth(timeout: 5, pollInterval: .milliseconds(10)) {
            await flip.next()
        }
        #expect(back)
        #expect(await flip.count == 3)
    }

    @Test func waitForWebSocketAuthGivesUpAfterTimeout() async {
        let flip = AuthFlip(authedFromCall: nil)
        let started = Date()
        let back = await ZaloEngine.waitForWebSocketAuth(timeout: 0.2, pollInterval: .milliseconds(20)) {
            await flip.next()
        }
        #expect(!back)
        #expect(Date().timeIntervalSince(started) >= 0.2)
        #expect(await flip.count >= 2)
    }

    @MainActor @Test func socketDropMapsToOfficialNetworkErrorText() {
        #expect(ZaloEngine.transferErrorText(code: nil, name: "REQUEST_SOCKET_CLOSED")
            == "Không có kết nối mạng. Hãy kiểm tra mạng rồi thử lại.")
    }
}
