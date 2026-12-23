import Foundation
import OlazCore
import Testing
@testable import Olaz

/// The sync card follows the core's transfer (`CoreHost.phoneSyncChanged`); the transfer itself is tested in Rust.
@MainActor @Suite struct PhoneSyncCardTests {
    private func state(_ phase: PhoneSyncPhaseRecord, stage: UInt8 = 2, message: String = "x", error: String? = nil) -> PhoneSyncStateRecord {
        PhoneSyncStateRecord(phase: phase, progress: 0.5, stage: stage, stageProgress: 0.4, syncedConversations: 3,
                             totalConversations: 9, receivedMessages: 70, message: message, errorName: error)
    }

    private func engine() -> ZaloEngine {
        ZaloEngine(dataDirectory: FileManager.default.temporaryDirectory.appendingPathComponent("olaz-sync-\(UUID().uuidString)"),
                   useKeychain: false)
    }

    @Test func showsEveryStep() {
        let engine = engine()
        engine.isTransferRunning = true
        engine.applyPhoneSyncState(state(.waitingForPhone, stage: 1))
        #expect(engine.transfer?.phase == .waitingForPhone)
        #expect(engine.transfer?.stage == "confirmMobile")
        engine.applyPhoneSyncState(state(.transferring))
        #expect(engine.transfer?.stage == "messages")
        #expect(engine.transfer?.receivedMessages == 70)
        #expect(engine.transfer?.totalConversations == 9)
        engine.applyPhoneSyncState(state(.finished, stage: 3))
        #expect(engine.transfer?.phase == .finished)
        #expect(!engine.isTransferRunning)
    }

    @Test func hiddenCardStaysAwayUntilTheTransferFails() {
        let engine = engine()
        engine.isTransferRunning = true
        engine.applyPhoneSyncState(state(.transferring))
        engine.dismissTransfer()
        engine.applyPhoneSyncState(state(.transferring))
        #expect(engine.transfer == nil)
        engine.applyPhoneSyncState(state(.failed, message: "Không có kết nối mạng.", error: "REQUEST_SOCKET_CLOSED"))
        #expect(engine.transfer?.phase == .failed("Không có kết nối mạng."))
        #expect(engine.transfer?.canRetry == true)

        engine.isTransferRunning = true
        engine.dismissTransfer()
        engine.applyPhoneSyncState(state(.finished))
        #expect(engine.transfer == nil)
        #expect(!engine.isTransferHidden)
    }

    @Test func lateStateAfterCancelIsIgnored() {
        let engine = engine()
        engine.isTransferRunning = true
        engine.cancelTransfer()
        engine.applyPhoneSyncState(state(.transferring))
        #expect(engine.transfer == nil)
    }
}
