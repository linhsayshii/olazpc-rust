import AppKit
import AVFoundation
import Foundation
import OlazCore

// 1-1 calls through the Rust core (`CoreCalls`, ADR-039) instead of VNG's `ZaloCall`. Off by default
// (`OlazPrefs.rustCalls`, Settings ▸ Chung); group calls always go through `ZaloCall`.

/// One call as its window shows it.
struct RustCall: Equatable {
    enum Stage: Equatable { case incoming, calling, ringing, connecting, talking, ended }

    let id: UInt32
    /// Account id of the other side; an incoming call may name it by its noised id.
    let peerId: String
    var name: String
    var avatar: URL?
    var stage: Stage
    var video: Bool
    var status: String
    var connectedAt: Date?
    var isMuted = false
    var cameraOn = false
    var peerMuted = false
    var peerCameraOn = false

    /// The call a first update announces; nil for an update about a call already over.
    init?(_ update: CallUpdateRecord, name: String, avatar: URL?) {
        let named: (stage: Stage, video: Bool, name: String, avatar: String)
        switch update.phase {
        case .incoming(let video, let caller, let picture): named = (.incoming, video, caller, picture)
        case .calling(let video): named = (.calling, video, "", "")
        default: return nil
        }
        id = update.callId
        peerId = update.peerId
        self.name = [name, named.name].first { !$0.isEmpty } ?? "Người dùng Zalo"
        self.avatar = avatar ?? (named.avatar.isEmpty ? nil : URL(string: named.avatar))
        stage = named.stage
        video = named.video
        status = update.status ?? ""
    }

    mutating func apply(_ update: CallUpdateRecord, at now: Date = .now) {
        guard update.callId == id else { return }
        if let text = update.status { status = text }
        switch update.phase {
        case .incoming, .calling: break
        case .ringing: stage = .ringing
        case .connecting: stage = .connecting
        case .connected(let video):
            stage = .talking
            connectedAt = now
            self.video = video
            peerCameraOn = video
        case .video: video = true
        case .ownCamera(let on): cameraOn = on
        case .peerMuted(let muted): peerMuted = muted
        case .peerCamera(let on): peerCameraOn = on
        case .ended:
            stage = .ended
            cameraOn = false
            peerCameraOn = false
        }
    }
}

/// Hands what the core says to the main actor, in order. Called from the call's own threads.
private final class CallScreenBridge: CallScreenHost, CallLogSink {
    let camera: CallCameraCapture
    let peerVideo: CallPeerVideo
    private let changed: @MainActor @Sendable (CallUpdateRecord) -> Void

    @MainActor init(changed: @escaping @MainActor @Sendable (CallUpdateRecord) -> Void, cameraLost: @escaping @MainActor @Sendable () -> Void) {
        self.changed = changed
        peerVideo = CallPeerVideo()
        camera = CallCameraCapture { DispatchQueue.main.async { MainActor.assumeIsolated { cameraLost() } } }
    }

    func callChanged(update: CallUpdateRecord) {
        let changed = changed
        // Not a `Task`: updates must arrive in the order they were made.
        DispatchQueue.main.async { MainActor.assumeIsolated { changed(update) } }
    }

    func startCamera(camera target: CoreCallCamera) -> Bool { camera.start(target) }
    func stopCamera() { camera.stop() }
    func peerFrame(annexb: Data, key: Bool, hevc: Bool) -> Bool {
        // We tell the peer that we cannot take H.265; asking again would not help.
        hevc || peerVideo.show(annexb, key: key)
    }

    func line(line: String) {
        DispatchQueue.main.async { MainActor.assumeIsolated { EngineLog.shared.write("call: \(line)") } }
    }
}

@MainActor @Observable
final class RustCalls {
    /// The call on screen; stays a moment after its end.
    private(set) var current: RustCall?

    @ObservationIgnored private weak var engine: ZaloEngine?
    @ObservationIgnored private var core: CoreCalls?
    @ObservationIgnored private lazy var bridge: CallScreenBridge = {
        let bridge = CallScreenBridge(changed: { [weak self] in self?.apply($0) },
                                      cameraLost: { [weak self] in self?.setCamera(false) })
        startCallLog(sink: bridge)
        return bridge
    }()
    @ObservationIgnored private lazy var window = CallWindow(calls: self)
    @ObservationIgnored private let tones = CallTones()
    /// Who the call being placed goes to.
    @ObservationIgnored private var callee: (name: String, avatar: URL?) = ("", nil)

    init(engine: ZaloEngine) { self.engine = engine }

    var isOn: Bool { engine?.userDefaults.bool(forKey: OlazPrefs.rustCalls) ?? false }
    var cameraSession: AVCaptureSession { bridge.camera.session }
    var peerLayer: CALayer { bridge.peerVideo.layer }

    // MARK: Placing and taking calls

    func start(to uid: String, name: String, avatar: URL?, video: Bool) {
        guard let engine, !engine.call.busy else { return }
        // At once, so that a second click does nothing while macOS asks for the microphone.
        engine.call.inRustCall = true
        Task {
            guard await allowed(video: video), let core = await connect() else {
                engine.call.inRustCall = false
                return
            }
            callee = (name, avatar)
            if !core.start(peerId: uid, video: video) {
                engine.call.inRustCall = false
                engine.showCallNotice("Đang trong cuộc gọi", "Hãy kết thúc cuộc gọi hiện tại trước khi gọi tiếp.")
            }
        }
    }

    func answer() {
        guard let call = current, call.stage == .incoming else { return }
        tones.play(nil)
        Task {
            guard await allowed(video: call.video) else {
                core?.hangUp(callId: call.id)
                return
            }
            let camera = call.video && AVCaptureDevice.authorizationStatus(for: .video) == .authorized
            core?.answer(callId: call.id, camera: camera)
        }
    }

    /// Ends, cancels or refuses the call.
    func hangUp() {
        guard let call = current, call.stage != .ended else { return }
        core?.hangUp(callId: call.id)
    }

    func toggleMute() {
        guard let call = current, call.stage == .talking else { return }
        current?.isMuted.toggle()
        core?.setMuted(callId: call.id, muted: !call.isMuted)
    }

    func setCamera(_ on: Bool) {
        guard let call = current, call.stage == .talking else { return }
        Task {
            if on, !(await AVCaptureDevice.requestAccess(for: .video)) {
                engine?.showCallNotice("Chưa dùng được camera", Self.permissionText("Camera"))
                return
            }
            core?.setCamera(callId: call.id, on: on)
        }
    }

    // MARK: Events

    /// Whether a realtime `voip` event belongs here rather than to `ZaloCall`.
    func takes(act: String, data: [String: Any]) -> Bool {
        guard isOn || current != nil else { return false }
        return !act.hasPrefix("group_") && !ZaloEngine.extractIncomingCallMetadata(act: act, parsedData: data).isGroup
    }

    func handle(act: String, rawDataJson: String, ageMs: Int64) async {
        // `ZaloCall` is in a group call: nothing else rings.
        if engine?.call.helperBusy == true, current == nil { return }
        guard let core = await connect() else { return }
        core.handleEvent(act: act, rawDataJson: rawDataJson, ageMs: UInt64(max(0, ageMs)))
    }

    /// Ends the call and forgets the account's connection (sign-out, quit).
    func reset() {
        hangUp()
        core = nil
        close()
    }

    /// For quitting: also leaves the core a moment to tell the server and the peer.
    func shutDown() {
        let wasTalking = current != nil && current?.stage != .ended
        reset()
        if wasTalking { Thread.sleep(forTimeInterval: 0.6) }
    }

    private func connect() async -> CoreCalls? {
        if let core { return core }
        guard let api = await engine?.sessionClient.coreApi() else { return nil }
        if core == nil { core = try? CoreCalls(api: api, screen: bridge) }
        return core
    }

    private func apply(_ update: CallUpdateRecord) {
        if let call = current, call.id == update.callId {
            current?.apply(update)
        } else if let call = RustCall(update, name: update.phase.isOutgoing ? callee.name : "", avatar: update.phase.isOutgoing ? callee.avatar : nil) {
            bridge.peerVideo.clear()
            current = call
            if call.stage == .incoming { ring(call) }
        } else {
            return
        }
        guard let call = current else { return }
        engine?.call.inRustCall = call.stage != .ended
        tones.play(call.stage == .incoming ? .incoming : call.stage == .ringing ? .ringback : nil)
        window.show(call)
        if call.stage == .ended {
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(2))
                if self?.current?.id == call.id { self?.close() }
            }
        }
    }

    /// Finds the caller's name as this account knows it, then tells macOS when the app is in the background.
    private func ring(_ call: RustCall) {
        Task {
            if let person = await engine?.resolveCallPerson(for: call.peerId), current?.id == call.id {
                current?.name = person.name
                current?.avatar = URL(string: person.avatar) ?? current?.avatar
            }
            guard let shown = current, shown.id == call.id, shown.stage == .incoming else { return }
            engine?.announceIncomingCall(CallState.Incoming(name: shown.name, avatar: shown.avatar, group: false))
        }
    }

    private func close() {
        tones.play(nil)
        current = nil
        engine?.call.inRustCall = false
        window.close()
    }

    /// Asks for the microphone, and for the camera of a video call. A call goes on without a camera, not without a microphone.
    private func allowed(video: Bool) async -> Bool {
        guard await AVCaptureDevice.requestAccess(for: .audio) else {
            engine?.showCallNotice("Chưa dùng được micro", Self.permissionText("Micro"))
            return false
        }
        if video { _ = await AVCaptureDevice.requestAccess(for: .video) }
        return true
    }

    private static func permissionText(_ device: String) -> String {
        "Hãy cho phép \(AppBrand.name) trong Cài đặt hệ thống ▸ Quyền riêng tư & Bảo mật ▸ \(device)."
    }
}

private extension CallPhaseRecord {
    var isOutgoing: Bool {
        if case .calling = self { true } else { false }
    }
}

/// The ring of an incoming call, and what the caller hears while the other phone rings. Both are made here.
@MainActor
final class CallTones {
    enum Tone { case incoming, ringback }

    private var playing: (tone: Tone, sound: NSSound)?

    func play(_ tone: Tone?) {
        guard tone != playing?.tone else { return }
        playing?.sound.stop()
        playing = nil
        guard let tone, let sound = NSSound(data: Self.wave(tone)) else { return }
        sound.loops = true
        sound.play()
        playing = (tone, sound)
    }

    /// One round of the tone as a 16-bit mono WAV file.
    static func wave(_ tone: Tone) -> Data {
        let rate = 22_050
        // (frequency, start, length) in Hz and seconds. The ringback is Vietnam's: 425 Hz, 1 s on, 4 s off.
        let (notes, length): ([(Double, Double, Double)], Double) = switch tone {
        case .ringback: ([(425, 0, 1)], 5)
        case .incoming: ([(659.3, 0, 0.18), (880, 0.2, 0.18), (1046.5, 0.4, 0.4), (659.3, 1, 0.18), (880, 1.2, 0.18), (1046.5, 1.4, 0.4)], 3)
        }
        var samples = [Int16](repeating: 0, count: Int(length * Double(rate)))
        for (frequency, start, duration) in notes {
            let count = Int(duration * Double(rate))
            for i in 0..<count {
                // 10 ms of fading at both ends, or it clicks.
                let fade = min(1, Double(min(i, count - i)) / (0.01 * Double(rate)))
                let value = sin(2 * .pi * frequency * Double(i) / Double(rate)) * fade * 0.2
                samples[Int(start * Double(rate)) + i] = Int16(value * Double(Int16.max))
            }
        }
        var data = Data()
        func add<T: FixedWidthInteger>(_ value: T) { withUnsafeBytes(of: value.littleEndian) { data.append(contentsOf: $0) } }
        let size = UInt32(samples.count * 2)
        data += Data("RIFF".utf8); add(36 + size); data += Data("WAVEfmt ".utf8)
        add(UInt32(16)); add(UInt16(1)); add(UInt16(1)); add(UInt32(rate)); add(UInt32(rate * 2)); add(UInt16(2)); add(UInt16(16))
        data += Data("data".utf8); add(size)
        samples.forEach { add($0) }
        return data
    }
}
