import Foundation
import OlazCore

// "Đồng bộ tin nhắn" from the phone. The transfer itself runs in the core (`olaz-core` `phone_sync.rs`, ADR-040), which
// also writes the messages; this is the offer, the buttons and the card's state.
extension ZaloEngine {
    func respondToTransfer(accept: Bool) {
        if accept {
            startTransfer()
        } else {
            cancelTransfer()
        }
    }

    /// Hides the transfer overlay while letting any active sync finish in the background.
    func dismissTransfer() {
        rememberTransferOffer()
        isTransferHidden = isTransferRunning
        transfer = nil
    }

    func startTransfer() {
        guard let core = coreLifecycle.core else { return }
        isTransferRunning = true
        isTransferHidden = false
        core.startPhoneSync(utcOffsetSecs: Int32(TimeZone.current.secondsFromGMT()))
    }

    func cancelTransfer() {
        rememberTransferOffer()
        isTransferRunning = false
        isTransferHidden = false
        transfer = nil
        guard let core = coreLifecycle.core else { return }
        Task { try? await core.cancelPhoneSync() }
    }

    private func rememberTransferOffer() {
        Task { [weak self] in
            try? await self?.sqliteStore?.setPreferenceString(key: "didOfferInitialSync", value: "1")
        }
    }

    internal func offerFirstLoginTransferIfNeeded(forceOffer: Bool = false) async {
        if !traceHost("offer_first_login_transfer", args: ["force": forceOffer]) {
            return
        }
        guard transfer == nil, !isTransferRunning else { return }
        if !forceOffer {
            if (try? await sqliteStore?.getPreferenceString(key: "didOfferInitialSync")) == "1" {
                return
            }
            var existingMsgCount = 0
            for list in messages.values {
                existingMsgCount += list.count
                if existingMsgCount >= 20 {
                    try? await sqliteStore?.setPreferenceString(key: "didOfferInitialSync", value: "1")
                    return
                }
            }
        }
        try? await sqliteStore?.setPreferenceString(key: "didOfferInitialSync", value: "1")
        transfer = MessageTransferState(
            phase: .offer,
            progress: nil,
            syncedConversations: 0,
            totalConversations: nil,
            message: "Đồng bộ toàn bộ cuộc trò chuyện và tin nhắn từ Zalo trên điện thoại về máy tính."
        )
    }

    /// The one-time key of a fresh login arrived, so the phone can be asked. The core reads the other events itself.
    internal func processMobileSyncEvents(_ events: [MobileSyncEventRecord]) async {
        for case .transferAfterLogin in events {
            canStartTransfer = true
            await offerFirstLoginTransferIfNeeded(forceOffer: false)
        }
    }

    /// The core's transfer changed (`CoreHost.phoneSyncChanged`).
    internal func applyPhoneSyncState(_ state: PhoneSyncStateRecord) {
        guard isTransferRunning else { return }
        let phase: MessageTransferState.Phase
        switch state.phase {
        case .idle: return
        case .waitingForPhone: phase = .waitingForPhone
        case .transferring: phase = .transferring
        case .finished: phase = .finished
        case .failed:
            phase = .failed(state.message)
            isTransferHidden = false
        }
        if !isTransferHidden {
            let stages = ["conversationList", "messages", "otherMessages"]
            transfer = MessageTransferState(
                phase: phase,
                progress: state.progress,
                syncedConversations: Int(state.syncedConversations),
                totalConversations: state.totalConversations.map(Int.init),
                message: state.message,
                stage: phase == .waitingForPhone ? "confirmMobile" : stages[min(max(Int(state.stage), 1), 3) - 1],
                stageIndex: Int(state.stage),
                stageCount: 3,
                stageProgress: state.stageProgress,
                receivedMessages: Int(state.receivedMessages),
                errorName: state.errorName,
                canRetry: state.phase == .failed
            )
        }
        if state.phase == .finished || state.phase == .failed {
            isTransferRunning = false
            isTransferHidden = false
        }
    }
}
