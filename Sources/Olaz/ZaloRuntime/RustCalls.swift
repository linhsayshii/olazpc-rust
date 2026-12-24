import AppKit
import AVFoundation
import Foundation
import OlazCore
import os

// Calls through the Rust core (`CoreCalls`, ADR-039), 1-1 and in groups, instead of VNG's `ZaloCall`. On unless
// switched off (`OlazPrefs.rustCalls`, Settings ▸ Chung).

/// One call as its window shows it.
struct RustCall: Equatable {
    enum Stage: Equatable { case incoming, calling, ringing, connecting, talking, ended }

    let id: UInt32
    /// Account id of the other side, `g` and the group's id in a group call. An incoming call may name either by its
    /// noised id.
    let peerId: String
    var name: String
    var avatar: URL?
    var stage: Stage
    var video: Bool
    var status: String
    var connectedAt: Date?
    var isMuted = false
    var cameraOn = false
    /// Nothing comes from our microphone: there is none, or it went away.
    var noMicrophone = false
    var peerMuted = false
    var peerCameraOn = false
    /// Who is in a group call or whose phone rings, this account last.
    var members: [CallMemberRecord] = []
    /// Those of them who speak now.
    var speaking: Set<UInt32> = []

    var isGroup: Bool { peerId.hasPrefix("g") }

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
        self.name = [name, named.name].first { !$0.isEmpty } ?? (peerId.hasPrefix("g") ? "Cuộc gọi nhóm" : "Người dùng Zalo")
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
        case .ownMicrophone(let on): noMicrophone = !on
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
    /// The pictures of a group call's members, by their id in the call.
    private let faces = OSAllocatedUnfairLock(initialState: [UInt32: CallPeerVideo]())
    private let said: @MainActor @Sendable (News) -> Void

    enum News: Sendable {
        case changed(CallUpdateRecord)
        case members(UInt32, [CallMemberRecord])
        case speaks(UInt32, member: UInt32, on: Bool)
    }

    @MainActor init(said: @escaping @MainActor @Sendable (News) -> Void, cameraLost: @escaping @MainActor @Sendable () -> Void) {
        self.said = said
        peerVideo = CallPeerVideo()
        camera = CallCameraCapture(lost: { DispatchQueue.main.async { MainActor.assumeIsolated { cameraLost() } } }, log: Self.log)
    }

    private static let log: @Sendable (String) -> Void = { line in
        DispatchQueue.main.async { MainActor.assumeIsolated { EngineLog.shared.write("call: \(line)") } }
    }

    private func say(_ news: News) {
        let said = said
        // Not a `Task`: news must arrive in the order it was made.
        DispatchQueue.main.async { MainActor.assumeIsolated { said(news) } }
    }

    func callChanged(update: CallUpdateRecord) { say(.changed(update)) }
    func membersChanged(callId: UInt32, members: [CallMemberRecord]) { say(.members(callId, members)) }
    func memberSpeaks(callId: UInt32, member: UInt32, on: Bool) { say(.speaks(callId, member: member, on: on)) }

    func startCamera(camera target: CoreCallCamera) -> Bool { camera.start(target) }
    func stopCamera() { camera.stop() }
    func peerFrame(annexb: Data, key: Bool, hevc: Bool) -> Bool {
        // We tell the peer that we cannot take H.265; asking again would not help.
        hevc || peerVideo.show(annexb, key: key)
    }

    func memberFrame(member: UInt32, annexb: Data, key: Bool, hevc: Bool) -> Bool {
        hevc || face(member)?.show(annexb, key: key) == true
    }

    func face(_ member: UInt32) -> CallPeerVideo? { faces.withLock { $0[member] } }

    /// Makes room for the pictures of these members and forgets those of others.
    @MainActor func keepFaces(of members: [CallMemberRecord]) {
        let old = faces.withLock { $0 }
        let new: [UInt32: CallPeerVideo] = members.filter { $0.id != 0 && !$0.own }.reduce(into: [:]) {
            $0[$1.id] = old[$1.id] ?? CallPeerVideo(gravity: .resizeAspectFill)
        }
        faces.withLock { $0 = new }
    }

    func line(line: String) { Self.log(line) }
}

@MainActor @Observable
final class RustCalls {
    /// The call on screen; stays a moment after its end.
    private(set) var current: RustCall?
    /// What the window's menus offer, as of the last `findDevices`: at launch, with each call and when the pointer
    /// comes near a menu. The first time takes about a second, so a menu never waits for it.
    private(set) var devices: [CallDevice.Kind: [CallDevice]] = [:]
    /// The ids chosen; a kind without one follows the system.
    private(set) var chosen: [CallDevice.Kind: String]

    @ObservationIgnored private(set) weak var engine: ZaloEngine?
    @ObservationIgnored private var core: (any CoreCallsProtocol)?
    @ObservationIgnored private lazy var bridge: CallScreenBridge = {
        let bridge = CallScreenBridge(said: { [weak self] in self?.hear($0) },
                                      cameraLost: { [weak self] in self?.setCamera(false) })
        startCallLog(sink: bridge)
        bridge.camera.choose(chosen[.camera])
        return bridge
    }()
    @ObservationIgnored private lazy var window = CallWindow(calls: self)
    @ObservationIgnored private let tones = CallTones()
    /// Opening a sound device can block. One at a time, so that the last choice wins.
    @ObservationIgnored private let switching = DispatchQueue(label: "app.olaz.call-devices")
    /// Members of a call whose first update is still to come.
    @ObservationIgnored private var early: (callId: UInt32, members: [CallMemberRecord])?
    /// What this account knows about members of the group call, by the id the call gives them.
    @ObservationIgnored private var people: [String: (uid: String, name: String, avatar: String)] = [:]
    @ObservationIgnored private var lookedUp: Set<String> = []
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
    /// Trial: unlocks the camera in a voice call, to learn what Zalo's server answers.
    /// `defaults write app.olaz.mac olaz.callToVideoTrial -bool true`
    var triesVideo: Bool { engine?.userDefaults.bool(forKey: "olaz.callToVideoTrial") == true && current?.isGroup == false }
    var cameraSession: AVCaptureSession { bridge.camera.session }
    var peerLayer: CALayer { bridge.peerVideo.layer }
    func layer(of member: UInt32) -> CALayer? { bridge.face(member)?.layer }

    // MARK: Placing and taking calls

    func start(to uid: String, name: String, avatar: URL?, video: Bool) {
        place(name: name, avatar: avatar, video: video) { $0.start(peerId: uid, video: video) }
    }

    /// Calls `people` of the group with this id, without the `g`.
    func start(group groupId: String, name: String, avatar: URL?, people: [CallPersonRecord], video: Bool) {
        place(name: name, avatar: avatar, video: video) {
            $0.startGroup(groupId: groupId, name: name, avatar: avatar?.absoluteString ?? "", people: people, video: video)
        }
    }

    /// `begin` is false while the core is in another call.
    private func place(name: String, avatar: URL?, video: Bool, begin: @escaping (any CoreCallsProtocol) -> Bool) {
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
            if let core, begin(core) { return }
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

    // MARK: More people in a group call

    /// Zalo's limit for the others in a group call.
    static let mostOthers = 10

    /// The picker for more people, which the call's window shows; the one for a new call belongs to the main window.
    var picker: GroupCallPicker? {
        guard let engine, let picker = engine.call.picker, picker.adding, !engine.appLock.isLocked, current != nil else { return nil }
        return picker
    }

    var canAddPeople: Bool {
        guard let call = current, engine?.appLock.isLocked == false else { return false }
        return call.isGroup && call.stage == .talking && call.members.count(where: { !$0.own }) < Self.mostOthers
    }

    func pickMorePeople() {
        guard let engine, let id = current?.id, let peer = current?.peerId, canAddPeople, engine.call.picker == nil else { return }
        Task {
            let group = await engine.resolveCallGroup(for: peer)
            let members = await engine.loadGroupCallMembers(groupConvId: group?.id ?? peer)
            guard let call = current, call.id == id, canAddPeople else { return }
            let here = Set(call.members.filter { !$0.own }.map { people[$0.userId]?.uid ?? $0.userId })
            engine.call.picker = GroupCallPicker(id: "add-\(UUID().uuidString)", groupId: group?.id ?? peer, adding: true, video: call.video,
                                                 groupName: call.name, groupAvatar: call.avatar,
                                                 maxSelectable: max(0, Self.mostOthers - here.count), existing: here, members: members)
        }
    }

    func add(_ people: [CallPersonRecord]) {
        guard let call = current, call.isGroup, call.stage == .talking else { return }
        core?.addPeople(callId: call.id, people: people)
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

    /// Whether realtime `voip` events belong here rather than to `ZaloCall`.
    var takesEvents: Bool {
        // A call `ZaloCall` is in stays its own to the end, also when the switch is turned on meanwhile.
        current != nil || (isOn && engine?.call.helperBusy != true)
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

    private func hear(_ news: CallScreenBridge.News) {
        switch news {
        case .changed(let update): apply(update)
        case .members(let callId, let members): show(members, in: callId)
        case .speaks(let callId, let member, let on):
            guard current?.id == callId else { return }
            if on { current?.speaking.insert(member) } else { current?.speaking.remove(member) }
        }
    }

    func show(_ members: [CallMemberRecord], in callId: UInt32) {
        guard let call = current, call.id == callId else {
            early = (callId, members)
            return
        }
        // Before the tiles, which ask for them.
        bridge.keepFaces(of: members)
        for old in call.members where old.camera && !members.contains(where: { $0.id == old.id && $0.camera }) {
            // Or this picture is back for a moment when the camera is.
            bridge.face(old.id)?.clear()
        }
        current?.members = members.map(known)
        for member in members where !member.own && !member.userId.isEmpty && lookedUp.insert(member.userId).inserted {
            Task {
                guard let person = await engine?.resolveCallPerson(for: member.userId) else { return }
                people[member.userId] = person
                if let shown = current?.members { current?.members = shown.map(known) }
            }
        }
    }

    /// The member under the name this account has for it.
    private func known(_ member: CallMemberRecord) -> CallMemberRecord {
        guard let person = people[member.userId] else { return member }
        var member = member
        member.name = person.name
        if !person.avatar.isEmpty { member.avatar = person.avatar }
        return member
    }

    func apply(_ update: CallUpdateRecord) {
        if let call = current, call.id == update.callId {
            current?.apply(update)
        } else if let call = RustCall(update, name: update.phase.isOutgoing ? callee.name : "", avatar: update.phase.isOutgoing ? callee.avatar : nil) {
            bridge.peerVideo.clear()
            bridge.keepFaces(of: [])
            current = call
            Task { await findDevices() }
            if let early, early.callId == call.id { show(early.members, in: call.id) }
            early = nil
            if call.stage == .incoming { ring(call) } else { placing = nil }
        } else {
            return
        }
        guard let call = current else { return }
        noteBusy()
        present(call)
        if call.stage == .ended {
            dropPicker()
            Task { [weak self] in
                try? await Task.sleep(for: .seconds(2))
                if self?.current?.id == call.id { self?.close() }
            }
        }
    }

    /// Finds the caller's or the group's name as this account knows it, then tells macOS when the app is in the background.
    private func ring(_ call: RustCall) {
        Task {
            if call.isGroup {
                if let group = await engine?.resolveCallGroup(for: call.peerId), current?.id == call.id, !group.name.isEmpty {
                    current?.name = group.name
                    if let avatar = group.avatar { current?.avatar = avatar }
                }
            } else if let person = await engine?.resolveCallPerson(for: call.peerId), current?.id == call.id {
                current?.name = person.name
                // Not `?? current?.avatar`: that reads `current` while it is being written, which stops the app.
                if let avatar = URL(string: person.avatar) { current?.avatar = avatar }
            }
            guard let shown = current, shown.id == call.id, shown.stage == .incoming else { return }
            engine?.announceIncomingCall(CallState.Incoming(name: shown.name, avatar: shown.avatar, group: shown.isGroup))
        }
    }

    private func close() {
        dropPicker()
        current = nil
        people = [:]
        lookedUp = []
        placing = nil
        present(nil)
    }

    private func dropPicker() {
        if current != nil, engine?.call.picker?.adding == true { engine?.call.picker = nil }
    }

    private func noteBusy() {
        engine?.call.inRustCall = placing != nil || current.map { $0.stage != .ended } ?? false
    }

    private func showAndSound(_ call: RustCall?) {
        tones.play(call.flatMap { CallTones.Tone($0.stage) })
        if let call { window.show(call) } else { window.close() }
    }

    /// Asks for the microphone, and for the camera of a video call. A call goes on without a camera, and on a Mac that
    /// has no microphone; one that may not be used ends it, because the other side would hear nothing.
    private func allowed(video: Bool) async -> Bool {
        if !(await mayUse(.audio)) {
            await findDevices()
            guard devices[.microphone]?.isEmpty == true else {
                engine?.showCallNotice("Chưa dùng được micro", Self.permissionText("Micro"))
                return false
            }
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
