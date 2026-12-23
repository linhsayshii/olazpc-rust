import AppKit
import AVFoundation
import Foundation
import OlazCore

// 1-1 calls through the Rust core (`CoreCalls`, ADR-039) instead of VNG's `ZaloCall`. On unless switched off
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

/// A microphone, loudspeaker or camera the user can choose during a call.
struct CallDevice: Hashable, Sendable {
    enum Kind: CaseIterable { case microphone, speaker, camera }

    /// The same after a restart.
    let id: String
    let name: String

    /// All there are now. Opens none, but asks the system: not for the main thread.
    static func all(_ kind: Kind) -> [CallDevice] {
        switch kind {
        case .microphone, .speaker: soundDevices(kind: kind.sound!).map { CallDevice(id: $0.id, name: $0.name) }
        case .camera: CallCameraCapture.devices.map { CallDevice(id: $0.uniqueID, name: $0.localizedName) }
        }
    }
}

extension CallDevice.Kind {
    var preference: String {
        switch self {
        case .microphone: OlazPrefs.callMicrophone
        case .speaker: OlazPrefs.callSpeaker
        case .camera: OlazPrefs.callCamera
        }
    }

    /// Nil for the camera, which macOS opens itself.
    var sound: SoundKindRecord? {
        switch self {
        case .microphone: .microphone
        case .speaker: .speaker
        case .camera: nil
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
        camera = CallCameraCapture(lost: { DispatchQueue.main.async { MainActor.assumeIsolated { cameraLost() } } }, log: Self.log)
    }

    private static let log: @Sendable (String) -> Void = { line in
        DispatchQueue.main.async { MainActor.assumeIsolated { EngineLog.shared.write("call: \(line)") } }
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

    func line(line: String) { Self.log(line) }
}

@MainActor @Observable
final class RustCalls {
    /// The call on screen; stays a moment after its end.
    private(set) var current: RustCall?
    /// What the window's menus offer, as of the last `findDevices`.
    private(set) var devices: [CallDevice.Kind: [CallDevice]] = [:]
    /// The ids chosen; a kind without one follows the system.
    private(set) var chosen: [CallDevice.Kind: String]

    @ObservationIgnored private weak var engine: ZaloEngine?
    @ObservationIgnored private var core: (any CoreCallsProtocol)?
    @ObservationIgnored private lazy var bridge: CallScreenBridge = {
        let bridge = CallScreenBridge(changed: { [weak self] in self?.apply($0) },
                                      cameraLost: { [weak self] in self?.setCamera(false) })
        startCallLog(sink: bridge)
        bridge.camera.choose(chosen[.camera])
        return bridge
    }()
    @ObservationIgnored private lazy var window = CallWindow(calls: self)
    @ObservationIgnored private let tones = CallTones()
    /// Opening a sound device can block. One at a time, so that the last choice wins.
    @ObservationIgnored private let switching = DispatchQueue(label: "app.olaz.call-devices")
    /// Who the call being placed goes to.
    @ObservationIgnored private var callee: (name: String, avatar: URL?) = ("", nil)
    /// The call `start` is placing, until the core shows it. macOS may ask for the microphone meanwhile.
    @ObservationIgnored private var placing: UUID? { didSet { noteBusy() } }

    // What a test replaces: macOS's questions, the window with its sounds, and the core.
    @ObservationIgnored var mayUse: @MainActor (AVMediaType) async -> Bool = { await AVCaptureDevice.requestAccess(for: $0) }
    @ObservationIgnored lazy var present: @MainActor (RustCall?) -> Void = { [weak self] in self?.showAndSound($0) }
    @ObservationIgnored var listDevices: @Sendable (CallDevice.Kind) -> [CallDevice] = CallDevice.all
    @ObservationIgnored lazy var makeCore: @MainActor () async -> (any CoreCallsProtocol)? = { [weak self] in
        guard let self, let api = await engine?.sessionClient.coreApi() else { return nil }
        return try? CoreCalls(api: api, screen: bridge)
    }

    init(engine: ZaloEngine) {
        self.engine = engine
        chosen = CallDevice.Kind.allCases.reduce(into: [:]) { $0[$1] = engine.userDefaults.string(forKey: $1.preference) }
    }

    var isOn: Bool { engine.map { $0.userDefaults.object(forKey: OlazPrefs.rustCalls) as? Bool ?? true } ?? false }
    var cameraSession: AVCaptureSession { bridge.camera.session }
    var peerLayer: CALayer { bridge.peerVideo.layer }

    // MARK: Placing and taking calls

    func start(to uid: String, name: String, avatar: URL?, video: Bool) {
        guard let engine, !engine.call.busy else { return }
        // At once, so that a second click does nothing while macOS asks for the microphone.
        let attempt = UUID()
        placing = attempt
        Task {
            let mayCall = await allowed(video: video)
            let core = mayCall ? await connect() : nil
            // The account signed out meanwhile.
            guard placing == attempt else { return }
            callee = (name, avatar)
            // Once the core has the call, its first update ends the placing.
            if core?.start(peerId: uid, video: video) == true { return }
            placing = nil
            if core != nil {
                engine.showCallNotice("Đang trong cuộc gọi", "Hãy kết thúc cuộc gọi hiện tại trước khi gọi tiếp.")
            } else if mayCall {
                engine.showCallNotice("Chưa thể gọi", "Cuộc gọi chưa sẵn sàng. Hãy thử lại sau ít giây.")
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
            if on, !(await mayUse(.video)) {
                engine?.showCallNotice("Chưa dùng được camera", Self.permissionText("Camera"))
                return
            }
            core?.setCamera(callId: call.id, on: on)
        }
    }

    // MARK: Devices

    func findDevices() async {
        let list = listDevices
        let found = await Task.detached { CallDevice.Kind.allCases.reduce(into: [:]) { $0[$1] = list($1) } }.value
        // Telling a menu that is open the same again could close it.
        if found != devices { devices = found }
    }

    /// Uses a device from now on, nil for the system's choice. A running call changes at once.
    func choose(_ kind: CallDevice.Kind, _ id: String?) {
        chosen[kind] = id
        engine?.userDefaults.set(id, forKey: kind.preference)
        guard let sound = kind.sound else { return bridge.camera.choose(id) }
        guard let core else { return }
        switching.async { core.chooseSoundDevice(kind: sound, id: id) }
    }

    // MARK: Events

    /// Whether a realtime `voip` event belongs here rather than to `ZaloCall`.
    func takes(act: String, data: [String: Any]) -> Bool {
        // A call `ZaloCall` is in stays its own to the end, also when the switch is turned on meanwhile.
        guard current != nil || (isOn && engine?.call.helperBusy != true) else { return false }
        return !act.hasPrefix("group_") && !ZaloEngine.extractIncomingCallMetadata(act: act, parsedData: data).isGroup
    }

    func handle(act: String, rawDataJson: String, ageMs: Int64) async {
        guard let core = await connect() else { return }
        core.handleEvent(act: act, rawDataJson: rawDataJson, ageMs: UInt64(max(0, ageMs)))
    }

    /// Ends the call and forgets the account's connection (sign-out, quit).
    func reset() {
        // A ringing call only falls silent here: refusing it would also stop the ringing on the phone.
        if isRunning { hangUp() }
        core = nil
        close()
    }

    /// In a call that the other side must be told the end of.
    private var isRunning: Bool { current.map { ![.incoming, .ended].contains($0.stage) } ?? false }

    /// For quitting: also leaves the core a moment to tell the server and the peer.
    func shutDown() {
        let wasRunning = isRunning
        reset()
        if wasRunning { Thread.sleep(forTimeInterval: 0.6) }
    }

    private func connect() async -> (any CoreCallsProtocol)? {
        if let core { return core }
        let made = await makeCore()
        if core == nil, let made {
            core = made
            // No sound runs yet, so this does not block.
            for (kind, id) in chosen {
                if let sound = kind.sound { made.chooseSoundDevice(kind: sound, id: id) }
            }
        }
        return core
    }

    func apply(_ update: CallUpdateRecord) {
        if let call = current, call.id == update.callId {
            current?.apply(update)
        } else if let call = RustCall(update, name: update.phase.isOutgoing ? callee.name : "", avatar: update.phase.isOutgoing ? callee.avatar : nil) {
            bridge.peerVideo.clear()
            current = call
            if call.stage == .incoming { ring(call) } else { placing = nil }
        } else {
            return
        }
        guard let call = current else { return }
        noteBusy()
        present(call)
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
                // Not `?? current?.avatar`: that reads `current` while it is being written, which stops the app.
                if let avatar = URL(string: person.avatar) { current?.avatar = avatar }
            }
            guard let shown = current, shown.id == call.id, shown.stage == .incoming else { return }
            engine?.announceIncomingCall(CallState.Incoming(name: shown.name, avatar: shown.avatar, group: false))
        }
    }

    private func close() {
        current = nil
        placing = nil
        present(nil)
    }

    private func noteBusy() {
        engine?.call.inRustCall = placing != nil || current.map { $0.stage != .ended } ?? false
    }

    private func showAndSound(_ call: RustCall?) {
        tones.play(call.flatMap { CallTones.Tone($0.stage) })
        if let call { window.show(call) } else { window.close() }
    }

    /// Asks for the microphone, and for the camera of a video call. A call goes on without a camera, not without a microphone.
    private func allowed(video: Bool) async -> Bool {
        guard await mayUse(.audio) else {
            engine?.showCallNotice("Chưa dùng được micro", Self.permissionText("Micro"))
            return false
        }
        if video { _ = await mayUse(.video) }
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

/// The ring of an incoming call, what the caller hears while the other phone rings, and the beep at the end of a
/// call. The ring and the beep are recordings (see NOTICE.md), the ringback is made here.
@MainActor
final class CallTones {
    enum Tone {
        case incoming, ringback, ended

        init?(_ stage: RustCall.Stage) {
            switch stage {
            case .incoming: self = .incoming
            case .ringing: self = .ringback
            case .ended: self = .ended
            case .calling, .connecting, .talking: return nil
            }
        }
    }

    private var playing: (tone: Tone, sound: NSSound)?

    func play(_ tone: Tone?) {
        guard tone != playing?.tone else { return }
        playing?.sound.stop()
        playing = nil
        guard let tone, let sound = Self.sound(tone) else { return }
        sound.loops = tone != .ended
        sound.play()
        playing = (tone, sound)
    }

    static func sound(_ tone: Tone) -> NSSound? {
        let file: String
        switch tone {
        case .ringback: return NSSound(data: ringback())
        case .incoming: file = "call-incoming.wav"
        case .ended: file = "call-ended.wav"
        }
        return ResourceLocator.url(for: "Olaz/\(file)", in: "Resources").flatMap { NSSound(contentsOf: $0, byReference: true) }
    }

    /// One round of Vietnam's ringback, 425 Hz for 1 s in 5, as a 16-bit mono WAV file.
    static func ringback() -> Data {
        let rate = 22_050
        var samples = [Int16](repeating: 0, count: 5 * rate)
        for i in 0..<rate {
            // 10 ms of fading at both ends, or it clicks.
            let fade = min(1, Double(min(i, rate - i)) / (0.01 * Double(rate)))
            let value = sin(2 * .pi * 425 * Double(i) / Double(rate)) * fade * 0.2
            samples[i] = Int16(value * Double(Int16.max))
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
