import AVFoundation
import AppKit
import ImageIO
import OlazCore
import UniformTypeIdentifiers

// Native composer "+" actions — Ảnh hoặc Video, Tệp, Danh thiếp, Nhắc hẹn.
// Screenshots are handled natively via macOS clipboard paste (⌘V).

/// Result of a composer action.
enum ComposerOutcome: Equatable, Sendable {
    case done
    /// Nothing was picked, or the official client already said why (its toast reached the screen).
    case cancelled
    case failed(String)
    /// Started but not answered in time: it may still happen, so the wording never invites a retry.
    case pending(String)

    static let genericFailure = "Không gửi được. Hãy thử lại."
}

/// An official confirm asked while a composer action ran (e.g. "Gửi dưới dạng file" for a photo over the limit).
struct ComposerConfirm: Identifiable, Equatable {
    let id: String
    var conversationId: String
    var title: String
    var message: String
    var ok: String
    var cancel: String
}

/// My own contact card as the official "Gửi danh thiếp" modal would send it.
struct MyCardInfo: Equatable {
    var uid: String
    var name: String
    var avatar: URL?
    /// Display form of my number (official `getPhoneNumberPro`), "" when the profile has none.
    var phone: String
    /// The official "Gửi kèm số điện thoại" choice remembered for this account.
    var withPhone: Bool
}

/// What the official chat-bar gate and compose modal allow for a conversation.
struct ReminderComposeInfo: Equatable {
    var allowed: Bool
    /// OA conversations have no "Nhắc hẹn" item at all.
    var hidden: Bool
    /// Why it is not allowed (official warning), "" when there is nothing to say.
    var text: String
    var isGroup: Bool
    /// Group reminders are pinned (official default) when I may pin; `pinToggle` = the modal shows the checkbox.
    var canPin: Bool
    var pinToggle: Bool
    var titleMaxChars: Int
    var titleMaxBytes: Int

    /// Official limits: fewer than `titleMaxChars` UTF-16 units of raw text and at most `titleMaxBytes` UTF-8 bytes trimmed.
    func titleTooLong(_ raw: String) -> Bool {
        raw.utf16.count >= titleMaxChars || raw.trimmingCharacters(in: .whitespacesAndNewlines).utf8.count > titleMaxBytes
    }
}

/// Repeat choices of the legacy compose modal (the weekday picker, 4, is not reachable there).
enum ReminderRepeat: Int, CaseIterable, Identifiable {
    case none = 0, daily, weekly, monthly
    var id: Int { rawValue }
    var title: String {
        switch self {
        case .none: "Không lặp lại"
        case .daily: "Hàng ngày"
        case .weekly: "Hàng tuần"
        case .monthly: "Hàng tháng"
        }
    }
}

struct VideoMetadata: Sendable, Equatable {
    var durationMs: Int
    var width: Int
    var height: Int
    var thumbnailData: Data
}

struct OutgoingFileProbeResult: Sendable {
    var exists: Bool = true
    var isDirectory: Bool = false
    var readable: Bool = true
    var size: Int64 = 0
    var mediaType: String? = nil
    var data: Data = Data()
}

extension ZaloEngine {
    // MARK: Attachments

    nonisolated static func isVideoUTType(_ utType: UTType?) -> Bool {
        guard let utType else { return false }
        return utType.conforms(to: .movie)
            || utType.conforms(to: .video)
            || utType.conforms(to: .mpeg4Movie)
            || utType.conforms(to: .quickTimeMovie)
    }

    nonisolated static func isVideoURL(_ url: URL) -> Bool {
        if isVideoUTType(UTType(filenameExtension: url.pathExtension)) {
            return true
        }
        if url.pathExtension.isEmpty && url.isFileURL {
            return VideoPoster.isVideo(url)
        }
        return false
    }

    nonisolated static func extractVideoMetadata(from url: URL) async -> VideoMetadata {
        let asset: AVURLAsset = {
            if url.isFileURL, url.pathExtension.isEmpty, let mime = VideoPoster.mimeType(of: url) {
                return AVURLAsset(url: url, options: [AVURLAssetOverrideMIMETypeKey: mime])
            }
            return AVURLAsset(url: url)
        }()

        let durationSeconds = (try? await asset.load(.duration).seconds) ?? 0
        let durationMs = (durationSeconds.isFinite && durationSeconds > 0)
            ? Int((durationSeconds * 1000).rounded())
            : 0

        var width = 0
        var height = 0
        if let track = try? await asset.loadTracks(withMediaType: .video).first,
           let (naturalSize, transform) = try? await track.load(.naturalSize, .preferredTransform) {
            let rect = CGRect(origin: .zero, size: naturalSize).applying(transform)
            width = max(0, Int(abs(rect.width).rounded()))
            height = max(0, Int(abs(rect.height).rounded()))
        }

        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: 960, height: 960)
        generator.requestedTimeToleranceBefore = .zero
        generator.requestedTimeToleranceAfter = CMTime(seconds: 1, preferredTimescale: 600)

        let targetSeconds = durationMs > 0 ? min(0.1, Double(durationMs) / 2000.0) : 0
        let targetTime = CMTime(seconds: targetSeconds, preferredTimescale: 600)

        let cgImage: CGImage?
        if let first = try? await generator.image(at: targetTime) {
            cgImage = first.image
        } else if targetSeconds > 0, let fallback = try? await generator.image(at: .zero) {
            cgImage = fallback.image
        } else {
            cgImage = nil
        }

        var thumbnailData = Data()
        if let cgImage {
            if width == 0 || height == 0 {
                width = cgImage.width
                height = cgImage.height
            }
            let rep = NSBitmapImageRep(cgImage: cgImage)
            thumbnailData = rep.representation(using: .jpeg, properties: [.compressionFactor: 0.8]) ?? Data()
        }

        return VideoMetadata(
            durationMs: durationMs,
            width: width,
            height: height,
            thumbnailData: thumbnailData
        )
    }

    /// `caption`: the description ("Mô tả", official `desc`) each photo of the send carries.
    func sendMedia(_ urls: [URL], to id: String, caption: String = "") async -> ComposerOutcome {
        if let sendMediaHostHandler {
            var args: [String: Any] = [
                "conv_id": id,
                "paths": urls.map(\.path),
            ]
            if !caption.isEmpty { args["caption"] = caption }
            _ = traceHost("send_media", args: args)
            return await sendMediaHostHandler(args)
        }
        guard let core = await ensureCoreEngine() else {
            return .failed(ComposerOutcome.genericFailure)
        }
        await seedE2EEThreads(core, for: id)
        let outcome = await core.sendMediaCore(
            convId: id,
            paths: urls.map(\.path),
            caption: caption,
            nowMs: nowMs()
        )
        await waitForCoreMirrorDrain()
        return ComposerOutcome(coreRecord: outcome)
    }

    func sendFiles(_ urls: [URL], to id: String) async -> ComposerOutcome {
        if let sendFilesHostHandler {
            let args: [String: Any] = [
                "conv_id": id,
                "paths": urls.map(\.path),
            ]
            _ = traceHost("send_files", args: args)
            return await sendFilesHostHandler(args)
        }
        guard let core = await ensureCoreEngine() else {
            return .failed(ComposerOutcome.genericFailure)
        }
        await prepareCoreForFileSend(core, to: id)
        let outcome = await core.sendFilesCore(
            convId: id,
            paths: urls.map(\.path),
            nowMs: nowMs()
        )
        await waitForCoreMirrorDrain()
        return ComposerOutcome(coreRecord: outcome)
    }

    /// The E2EE chats the core decides encryption with: a chat may have become E2EE since the last send.
    private func seedE2EEThreads(_ core: CoreEngine, for id: String) async {
        guard !ZaloWireParser.isGroupId(id) else { return }
        let loaded = await e2eeManager.hasLoadedPersistedThreads()
        let threads = e2eeManager.e2eeThreadIdsSync()
        if loaded || !threads.isEmpty {
            core.setE2eeThreads(threads: threads)
        }
    }

    /// Seeds the core before any file send to `id` ("Gửi lại" included, ADR-035 review #1): the E2EE
    /// chats and the cloud plan seed.
    func prepareCoreForFileSend(_ core: CoreEngine, to id: String) async {
        await seedE2EEThreads(core, for: id)
        if let fileLimit = cloud.plan?.fileLimit {
            core.seedMediaCloudFileLimit(limit: fileLimit)
        }
    }

    nonisolated internal static func computeImageDimensions(_ data: Data) -> (width: Int, height: Int) {
        guard let src = CGImageSourceCreateWithData(data as CFData, nil),
              let props = CGImageSourceCopyPropertiesAtIndex(src, 0, nil) as? [CFString: Any],
              let w = (props[kCGImagePropertyPixelWidth] as? NSNumber)?.intValue,
              let h = (props[kCGImagePropertyPixelHeight] as? NSNumber)?.intValue else {
            return (800, 600)
        }
        // A photo stored on its side (EXIF 5...8, any upright phone photo) is shown turned, and so is the size sent.
        let onSide = (props[kCGImagePropertyOrientation] as? NSNumber).map { $0.intValue >= 5 } ?? false
        return onSide ? (h, w) : (w, h)
    }

    internal func recordUploadedMessage(
        convId: String,
        msgId: String,
        cliId: String,
        kind: ChatMessage.Kind,
        text: String,
        isE2EE: Bool = false
    ) async {
        var msg = ChatMessage(
            id: msgId,
            conversationId: convId,
            senderId: profile?.userId ?? "",
            senderName: profile?.displayName ?? "Bạn",
            senderAvatar: profile?.avatar,
            isMine: true,
            kind: kind,
            text: text,
            date: Date(timeIntervalSince1970: Double(nowMs()) / 1000.0),
            status: .sent,
            quote: nil,
            reactions: [],
            isE2EE: isE2EE,
            menu: .ownMessage(isSelfChat: convId == selfConversationId, isGroup: ZaloWireParser.isGroupId(convId)),
            clientId: cliId
        )
        msg.ttlMs = autoDeleteTTL(convId)
        mergeMessageIntoMemory(msg, replacingClientId: cliId)
        if let stored = ZaloWireParser.encodeChatMessage(msg, clientId: cliId) {
            try? await sqliteStore?.saveMessages([stored])
        }
        updateConversationOnMessage(msg, incrementUnread: false)
    }

    // MARK: Danh thiếp

    func myCard() async -> MyCardInfo? {
        guard let core = await ensureCoreEngine() else { return nil }
        guard let rec = try? await core.myCard() else { return nil }
        return MyCardInfo(coreRecord: rec)
    }

    func sendMyCard(to id: String, withPhone: Bool) async -> ComposerOutcome {
        guard let core = await ensureCoreEngine() else {
            return .failed(ComposerOutcome.genericFailure)
        }
        let isE2EE: Bool = ZaloWireParser.isGroupId(id)
            ? false
            : await e2eeManager.isE2EEConversation(id)
        let tsMs = nowMs()
        do {
            let outcome = try await core.sendMyCard(
                convId: id,
                withPhone: withPhone,
                clientId: nil,
                nowMs: tsMs,
                isE2ee: isE2EE
            )
            await waitForCoreMirrorDrain()
            return ComposerOutcome(coreRecord: outcome)
        } catch {
            return .failed(ComposerOutcome.genericFailure)
        }
    }

    // MARK: Nhắc hẹn

    func reminderComposeInfo(for id: String) async -> ReminderComposeInfo? {
        guard let core = await ensureCoreEngine() else { return nil }
        guard let rec = try? await core.reminderComposeInfo(convId: id) else { return nil }
        return ReminderComposeInfo(coreRecord: rec)
    }

    func createReminder(in id: String, title: String, start: Date, repeat rule: ReminderRepeat, pin: Bool) async -> ComposerOutcome {
        guard let core = await ensureCoreEngine() else {
            return .failed("Không tạo được nhắc hẹn. Hãy thử lại.")
        }
        let startMs = Int64((start.timeIntervalSince1970 * 1000).rounded())
        do {
            let outcome = try await core.createReminder(
                convId: id,
                title: title,
                startMs: startMs,
                repeatMode: Int64(rule.rawValue),
                pin: pin
            )
            await waitForCoreMirrorDrain()
            return ComposerOutcome(coreRecord: outcome)
        } catch {
            return .failed("Không tạo được nhắc hẹn. Hãy thử lại.")
        }
    }

    // MARK: Confirms / Toasts

    func answerComposerConfirm(_ confirm: ComposerConfirm, ok: Bool) {
        guard composerConfirm?.id == confirm.id else { return }
        composerConfirm = nil
        if !isApplyingCoreMirror {
            coreLifecycle.core?.answerComposerConfirm(confirmId: confirm.id, ok: ok)
        }
    }

    func resetComposer() {
        composerConfirm = nil
        queuedComposerConfirms = []
        if !isApplyingCoreMirror {
            coreLifecycle.core?.resetComposer()
        }
    }

    func report(_ outcome: ComposerOutcome, in id: String) {
        switch outcome {
        case .failed(let text), .pending(let text): showActionCard(text, in: id.isEmpty ? nil : id)
        case .done, .cancelled: break
        }
    }
}
