import AppKit
import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import OlazCore
import os
import Testing
import VideoToolbox
@testable import Olaz

/// Calls through the Rust core: what the window shows, which events go where, and the video formats. The calls
/// themselves are tested in `rust/crates/olaz-call`. Nothing here opens a microphone or a camera.
@Suite struct RustCallTests {
    private func update(_ phase: CallPhaseRecord, status: String? = nil, id: UInt32 = 7, of peer: String = "200") -> CallUpdateRecord {
        CallUpdateRecord(callId: id, peerId: peer, phase: phase, status: status)
    }

    private func member(_ id: UInt32, _ userId: String, _ name: String = "", ringing: Bool = false, camera: Bool = false, own: Bool = false) -> CallMemberRecord {
        CallMemberRecord(id: id, userId: userId, name: name, avatar: "", ringing: ringing, muted: false, camera: camera, own: own)
    }

    @Test func aVoiceCallBecomesAVideoCallAndEnds() throws {
        var call = try #require(RustCall(update(.calling(video: false), status: "Đang gọi…"), name: "Lan", avatar: nil))
        #expect(call.name == "Lan" && call.stage == .calling && call.status == "Đang gọi…")
        call.apply(update(.ringing, status: "Đang đổ chuông…"))
        #expect(call.stage == .ringing && call.status == "Đang đổ chuông…")
        let answered = Date(timeIntervalSince1970: 1000)
        call.apply(update(.connecting, status: "Đang kết nối…"))
        call.apply(update(.connected(video: false)), at: answered)
        #expect(call.stage == .talking && call.connectedAt == answered && !call.showsPeerPicture)
        call.apply(update(.video))
        call.apply(update(.peerCamera(on: true)))
        #expect(call.video && call.showsPeerPicture && !call.cameraOn)
        call.apply(update(.ownCamera(on: true)))
        call.apply(update(.ended, status: "Cuộc gọi đã kết thúc", id: 8))
        #expect(call.cameraOn, "an update about another call")
        call.apply(update(.ended, status: "Cuộc gọi đã kết thúc"))
        #expect(call.stage == .ended && !call.cameraOn && !call.showsPeerPicture)
        #expect(RustCall(update(.ended), name: "", avatar: nil) == nil)
    }

    @Test func anIncomingCallIsNamedByTheServerUntilThePersonIsKnown() throws {
        let ring = update(.incoming(video: true, name: "Minh", avatar: "https://cdn.example.test/m.jpg"), status: "Cuộc gọi video đến")
        let call = try #require(RustCall(ring, name: "", avatar: nil))
        #expect(call.name == "Minh" && call.avatar?.lastPathComponent == "m.jpg" && call.video && call.stage == .incoming)
        let unnamed = try #require(RustCall(update(.incoming(video: false, name: "", avatar: "")), name: "", avatar: nil))
        #expect(unnamed.name == "Người dùng Zalo" && unnamed.avatar == nil)
    }

    @Test @MainActor func callsGoToRustUnlessSwitchedOff() {
        let suite = "olaz-rust-calls-\(UUID().uuidString)"
        defer { UserDefaults().removePersistentDomain(forName: suite) }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let engine = ZaloEngine(dataDirectory: root, useKeychain: false, userDefaultsSuiteName: suite)
        engine.call.helperInstalled = false
        let chat = ZaloEngine.ConversationSummary(id: "200", isGroup: false, name: "Lan", avatar: nil, pinned: false, members: 0, unread: 0, preview: nil)

        let group = ZaloEngine.ConversationSummary(id: "g777", isGroup: true, name: "Nhà", avatar: nil, pinned: false, members: 5, unread: 0, preview: nil)
        engine.call.conversationId = "g777"
        engine.call.conversationGroupDisabled = false

        engine.userDefaults.set(false, forKey: OlazPrefs.rustCalls)
        #expect(!engine.rustCalls.takesEvents)
        #expect(engine.callAvailability(for: group, video: true) != .available, "without ZaloCall")
        #expect(engine.callAvailability(for: chat, video: true) != .available, "without ZaloCall")
        #expect(!engine.canCall)
        engine.userDefaults.removeObject(forKey: OlazPrefs.rustCalls)
        #expect(engine.canCall && engine.rustCalls.takesEvents)
        #expect(engine.callAvailability(for: chat, video: true) == .available)
        #expect(engine.callAvailability(for: group, video: true) == .available)
        #expect(engine.callAvailability(for: group, video: false) == .hidden)
        engine.call.conversationGroupDisabled = true
        #expect(engine.callAvailability(for: group, video: true) != .available)
        engine.call.inRustCall = true
        #expect(engine.call.busy && engine.callAvailability(for: chat, video: false) != .available)
        engine.call.busy = false
        #expect(engine.call.busy, "ZaloCall being free does not end a call in Rust")
    }

    /// A core that only writes down what it is asked.
    private final class FakeCalls: CoreCallsProtocol, @unchecked Sendable {
        var asked: [String] = []
        var isFree = true
        /// Written on another thread than the rest.
        let sound = OSAllocatedUnfairLock(initialState: [String]())
        func chooseSoundDevice(kind: SoundKindRecord, id: String?) { sound.withLock { $0.append("\(kind) \(id ?? "system")") } }
        func answer(callId: UInt32, camera: Bool) { asked.append("answer \(callId)") }
        func handleEvent(act: String, rawDataJson: String, ageMs: UInt64) { asked.append("event \(act)") }
        func hangUp(callId: UInt32) { asked.append("hang up \(callId)") }
        func setCamera(callId: UInt32, on: Bool) {}
        func setMuted(callId: UInt32, muted: Bool) {}
        func start(peerId: String, video: Bool) -> Bool { asked.append("start \(peerId)"); return isFree }
        func startGroup(groupId: String, name: String, avatar: String, people: [CallPersonRecord], video: Bool) -> Bool {
            asked.append("start group \(groupId) \(people.map(\.userId))")
            return isFree
        }
        func addPeople(callId: UInt32, people: [CallPersonRecord]) { asked.append("add \(people.map(\.userId))") }
    }

    /// Runs `body` with an engine whose calls go to a fake core: no window, no sound, no question from macOS.
    @MainActor private func withCalls(_ body: @MainActor (ZaloEngine, RustCalls, FakeCalls) async throws -> Void) async rethrows {
        let suite = "olaz-rust-calls-\(UUID().uuidString)"
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            UserDefaults().removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: root)
        }
        let engine = ZaloEngine(dataDirectory: root, useKeychain: false, userDefaultsSuiteName: suite)
        engine.cachedProfiles["200"] = ZaloWebKitMigrator.CachedProfile(name: "Lan", avatar: "")
        engine.userDefaults.set(true, forKey: OlazPrefs.rustCalls)
        let core = FakeCalls()
        let calls = engine.rustCalls
        calls.makeCore = { core }
        calls.mayUse = { _ in true }
        calls.present = { _ in }
        calls.listDevices = { _ in [] }
        try await body(engine, calls, core)
    }

    @MainActor private func until(_ done: () -> Bool) async {
        for _ in 0..<500 where !done() { try? await Task.sleep(for: .milliseconds(10)) }
        #expect(done())
    }

    /// Refusing a ringing call would stop the phone too; a running one must be ended.
    @Test @MainActor func leavingTheAccountRefusesNoRingingCall() async {
        await withCalls { engine, calls, core in
            await calls.handle(act: "request", rawDataJson: "{}", ageMs: 0)
            calls.apply(update(.incoming(video: false, name: "", avatar: "")))
            #expect(engine.call.busy)
            calls.reset()
            #expect(core.asked == ["event request"] && calls.current == nil && !engine.call.busy)

            await calls.handle(act: "request", rawDataJson: "{}", ageMs: 0)
            calls.apply(update(.incoming(video: false, name: "", avatar: ""), id: 8))
            calls.apply(update(.connecting, id: 8))
            calls.reset()
            #expect(core.asked.last == "hang up 8")

            await calls.handle(act: "request", rawDataJson: "{}", ageMs: 0)
            calls.apply(update(.incoming(video: false, name: "", avatar: ""), id: 9))
            // Known here, without a picture.
            await until { calls.current?.name == "Lan" }
            calls.hangUp()
            #expect(core.asked.last == "hang up 9", "the user refuses")
        }
    }

    @Test @MainActor func aCallOfZaloCallStaysThereWhenTheSwitchIsTurnedOn() async {
        await withCalls { engine, calls, _ in
            #expect(calls.takesEvents)
            engine.call.helperBusy = true
            #expect(!calls.takesEvents)
            engine.call.helperBusy = false
            calls.apply(update(.calling(video: false)))
            engine.userDefaults.set(false, forKey: OlazPrefs.rustCalls)
            #expect(calls.takesEvents, "and the other way round")
        }
    }

    @Test @MainActor func aGroupIsCalledAndMorePeopleAreAdded() async {
        await withCalls { engine, calls, core in
            engine.cachedGroups["g777"] = ZaloWebKitMigrator.CachedGroup(name: "Nhà", avatar: "", members: 3)
            func picker(adding: Bool, existing: Set<String> = []) -> GroupCallPicker {
                GroupCallPicker(id: "p", groupId: "g777", adding: adding, video: true, groupName: "Nhà", maxSelectable: 10, existing: existing,
                                members: ["200", "300"].map { .init(id: $0, name: "Bạn \($0)", avatar: nil) })
            }
            engine.call.picker = picker(adding: false)
            engine.confirmGroupPicker(picker(adding: false), selected: ["200"])
            await until { core.asked == ["start group 777 [\"200\"]"] }

            // The members come before the call itself.
            calls.show([member(0, "200", "L", ringing: true)], in: 7)
            #expect(calls.current == nil)
            calls.apply(update(.calling(video: true), of: "g777"))
            #expect(calls.current?.name == "Nhà" && calls.current?.showsMembers == true && !calls.canAddPeople)
            await until { calls.current?.members.first?.name == "Lan" }
            calls.apply(update(.connected(video: true), of: "g777"))
            #expect(calls.current?.showsPeerPicture == false && calls.canAddPeople)

            calls.show([member(5, "200", "L", camera: true), member(6, "", own: true)], in: 7)
            #expect(calls.current?.members.first?.name == "Lan", "also when the server calls them something else")
            #expect(calls.layer(of: 5) != nil && calls.layer(of: 6) == nil, "our own picture comes from the camera")
            let kept = calls.layer(of: 5)
            calls.show([member(5, "200")], in: 7)
            #expect(calls.layer(of: 5) === kept)

            engine.call.picker = picker(adding: true, existing: ["200"])
            #expect(calls.picker != nil)
            engine.confirmGroupPicker(picker(adding: true, existing: ["200"]), selected: ["300"])
            #expect(core.asked.last == "add [\"300\"]")
            engine.call.picker = picker(adding: true)
            calls.apply(update(.ended, of: "g777"))
            #expect(engine.call.picker == nil && calls.current?.showsMembers == false)
        }
    }

    @Test @MainActor func anIncomingGroupCallHasTheNameOfTheGroupHere() async {
        await withCalls { engine, calls, _ in
            engine.cachedGroups["g777"] = ZaloWebKitMigrator.CachedGroup(name: "Nhà", avatar: "", members: 3)
            calls.apply(update(.incoming(video: true, name: "Tên cũ", avatar: ""), of: "g777"))
            #expect(calls.current?.isGroup == true && calls.current?.showsMembers == false)
            await until { calls.current?.name == "Nhà" }
        }
    }

    @Test func tilesFillTheWindow() {
        let bounds = CGRect(x: 10, y: 20, width: 308, height: 208)
        #expect(TileLayout.frames(0, in: bounds).isEmpty)
        #expect(TileLayout.frames(1, in: bounds) == [bounds])
        let three = TileLayout.frames(3, in: bounds)
        #expect(three[1] == CGRect(x: 168, y: 20, width: 150, height: 100))
        #expect(three[2] == CGRect(x: 89, y: 128, width: 150, height: 100), "alone in the middle")
        let narrow = TileLayout.frames(2, in: CGRect(x: 0, y: 0, width: 336, height: 314))
        #expect(narrow == [CGRect(x: 0, y: 0, width: 336, height: 153), CGRect(x: 0, y: 161, width: 336, height: 153)])
        let most = TileLayout.frames(11, in: bounds)
        #expect(most.allSatisfy { bounds.insetBy(dx: -0.01, dy: -0.01).contains($0) } && most[4].minY > most[3].minY)
    }

    @Test @MainActor func aCallThatCannotStartSaysSo() async {
        await withCalls { engine, calls, core in
            calls.makeCore = { nil }
            calls.start(to: "200", name: "Lan", avatar: nil, video: false)
            #expect(engine.call.busy)
            await until { !engine.call.busy }
            #expect(engine.call.notice?.title == "Chưa thể gọi")

            calls.makeCore = { core }
            calls.start(to: "200", name: "Lan", avatar: nil, video: false)
            await until { core.asked == ["start 200"] }
            #expect(engine.call.busy, "until the core shows the call")
            calls.apply(update(.calling(video: false)))
            #expect(calls.current?.name == "Lan" && engine.call.busy)
            calls.apply(update(.ended))
            #expect(!engine.call.busy)
        }
    }

    @Test @MainActor func aMacWithoutAMicrophoneStillCalls() async {
        await withCalls { engine, calls, core in
            calls.mayUse = { $0 != .audio }
            calls.listDevices = { [CallDevice(id: "a", name: "\($0)")] }
            calls.start(to: "200", name: "Lan", avatar: nil, video: false)
            await until { !engine.call.busy }
            #expect(core.asked.isEmpty && engine.call.notice?.title == "Chưa dùng được micro", "there is one, which may not be used")

            calls.listDevices = { $0 == .microphone ? [] : [CallDevice(id: "a", name: "\($0)")] }
            calls.start(to: "200", name: "Lan", avatar: nil, video: false)
            await until { core.asked == ["start 200"] }
            calls.apply(update(.calling(video: false)))
            calls.apply(update(.connected(video: false)))
            #expect(calls.current?.noMicrophone == false)
            calls.apply(update(.ownMicrophone(on: false)))
            #expect(calls.current?.noMicrophone == true && calls.current?.isMuted == false)
            calls.apply(update(.ownMicrophone(on: true)))
            #expect(calls.current?.noMicrophone == false, "one was plugged in and chosen")
        }
    }

    @Test @MainActor func aCallComingInWhileMacOSAsksForTheMicrophoneGoesOn() async {
        await withCalls { engine, calls, core in
            var reply: CheckedContinuation<Bool, Never>?
            calls.mayUse = { _ in await withCheckedContinuation { reply = $0 } }
            calls.start(to: "200", name: "Lan", avatar: nil, video: false)
            await until { reply != nil }
            calls.apply(update(.incoming(video: false, name: "Minh", avatar: "")))
            core.isFree = false
            reply?.resume(returning: true)
            await until { engine.call.notice != nil }
            #expect(core.asked == ["start 200"] && engine.call.notice?.title == "Đang trong cuộc gọi")
            #expect(engine.call.busy && calls.current?.stage == .incoming)
            calls.reset()

            reply = nil
            calls.start(to: "200", name: "Lan", avatar: nil, video: false)
            await until { reply != nil }
            calls.reset()
            #expect(!engine.call.busy)
            reply?.resume(returning: true)
            try? await Task.sleep(for: .milliseconds(50))
            #expect(core.asked == ["start 200"], "signed out before the answer")
        }
    }

    @Test @MainActor func chosenDevicesAreKeptAndTheSystemsCanComeBack() async {
        await withCalls { engine, calls, core in
            calls.listDevices = { [CallDevice(id: "a", name: "\($0)")] }
            await calls.findDevices()
            #expect(calls.devices[.camera] == [CallDevice(id: "a", name: "camera")] && calls.chosen.isEmpty)

            calls.choose(.speaker, "a")
            calls.choose(.camera, "b")
            #expect(RustCalls(engine: engine).chosen == [.speaker: "a", .camera: "b"], "after a restart")
            await calls.handle(act: "request", rawDataJson: "{}", ageMs: 0)
            #expect(core.sound.withLock { $0 } == ["speaker a"], "a new core hears of the choices made before")

            calls.choose(.microphone, "c")
            calls.choose(.speaker, nil)
            await until { core.sound.withLock { $0 } == ["speaker a", "microphone c", "speaker system"] }
            #expect(engine.userDefaults.string(forKey: OlazPrefs.callSpeaker) == nil)

            calls.listDevices = { [CallDevice(id: "b", name: "\($0)")] }
            calls.apply(update(.calling(video: false)))
            await until { calls.devices[.microphone]?.first?.id == "b" }
        }
    }

    @Test @MainActor func aVoiceCallAfterAVideoCallHasASmallWindow() async throws {
        try await withCalls { _, calls, _ in
            let window = CallWindow(calls: calls)
            defer { window.close() }
            window.show(try #require(RustCall(update(.calling(video: true)), name: "Lan", avatar: nil)))
            let large = try #require(window.window?.frame.width)
            window.show(try #require(RustCall(update(.calling(video: false), id: 8), name: "Lan", avatar: nil)))
            #expect(try #require(window.window?.frame.width) < large)
        }
    }

    @Test func eventAge() {
        let now = Date(timeIntervalSince1970: 2_000_000_000)
        #expect(ZaloEngine.callEventAgeMs(["ts": 1_999_999_990], now: now) == 10_000)
        #expect(ZaloEngine.callEventAgeMs(["timestamp": "1999999990000"], now: now) == 10_000)
        #expect(ZaloEngine.callEventAgeMs([:], now: now) == 0)
    }

    @Test func splitsAnnexB() {
        let frame = Data([0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 0, 0, 3, 1, 9])
        #expect(H264.nalUnits(frame) == [Data([0x67, 1, 2]), Data([0x68, 3]), Data([0x65, 0, 0, 3, 1, 9])])
        #expect(H264.nalUnits(Data()).isEmpty)
    }

    private func picture(brightness: UInt8, width: Int = 640, height: Int = 480) throws -> CVPixelBuffer {
        var created: CVPixelBuffer?
        CVPixelBufferCreate(nil, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &created)
        let buffer = try #require(created)
        CVPixelBufferLockBaseAddress(buffer, [])
        for (plane, value) in [(0, brightness), (1, 128)] {
            memset(CVPixelBufferGetBaseAddressOfPlane(buffer, plane), Int32(value),
                   CVPixelBufferGetBytesPerRowOfPlane(buffer, plane) * CVPixelBufferGetHeightOfPlane(buffer, plane))
        }
        CVPixelBufferUnlockBaseAddress(buffer, [])
        return buffer
    }

    /// What the encoder makes is what the peer's side reads: parameter sets with every key frame, and a picture that decodes.
    @Test @MainActor func videoSurvivesTheTrip() throws {
        final class Frames: @unchecked Sendable {
            private let lock = NSLock()
            private var frames: [Data] = []
            func add(_ frame: Data) { lock.withLock { frames.append(frame) } }
            var all: [Data] { lock.withLock { frames } }
        }
        let frames = Frames()
        let encoder = try #require(H264Encoder(width: 640, height: 480) { frame, _ in frames.add(frame) })
        for i in 0..<20 {
            encoder.encode(try picture(brightness: UInt8(60 + i * 5)), at: CMTime(value: CMTimeValue(i), timescale: 30), key: i == 10)
        }
        encoder.finish()
        let types = frames.all.map { H264.nalUnits($0).map(H264.type) }
        #expect(types.count >= 15)
        #expect(types.filter { $0.contains(7) && $0.contains(8) && $0.contains(5) }.count == 2, "\(types)")

        let first = H264.nalUnits(try #require(frames.all.first))
        let sps = try #require(first.first { H264.type($0) == 7 })
        let pps = try #require(first.first { H264.type($0) == 8 })
        #expect([UInt8](sps)[1] == 66, "phones are only known to take baseline")
        let format = try #require(H264.format(sps: sps, pps: pps))
        #expect(CMVideoFormatDescriptionGetDimensions(format).width == 640)
        var session: VTDecompressionSession?
        VTDecompressionSessionCreate(allocator: nil, formatDescription: format, decoderSpecification: nil,
                                     imageBufferAttributes: [kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange] as CFDictionary,
                                     outputCallback: nil, decompressionSessionOut: &session)
        let decoder = try #require(session)
        let sample = try #require(H264.sample(first.filter { ![7, 8].contains(H264.type($0)) }, format: format))
        final class Shown: @unchecked Sendable { var brightness: UInt8? }
        let shown = Shown()
        VTDecompressionSessionDecodeFrame(decoder, sampleBuffer: sample, flags: [], infoFlagsOut: nil) { _, _, image, _, _ in
            guard let image else { return }
            CVPixelBufferLockBaseAddress(image, .readOnly)
            shown.brightness = CVPixelBufferGetBaseAddressOfPlane(image, 0)?.assumingMemoryBound(to: UInt8.self).pointee
            CVPixelBufferUnlockBaseAddress(image, .readOnly)
        }
        VTDecompressionSessionWaitForAsynchronousFrames(decoder)
        #expect(abs(Int(try #require(shown.brightness)) - 60) < 6)
        VTDecompressionSessionInvalidate(decoder)
        #expect(CallPeerVideo().show(try #require(frames.all.first), key: true))
        #expect(!CallPeerVideo().show(frames.all[1], key: false), "cannot begin in the middle")

        let peer = CallPeerVideo()
        #expect(peer.show(frames.all[0], key: true) && peer.show(frames.all[1], key: false))
        peer.clear()
        #expect(!peer.show(frames.all[1], key: false), "the next call cannot begin in the middle either")
        #expect(peer.show(frames.all[0], key: true))
    }

    /// A camera decides its size by itself; what goes out has to fit the bit rate of a call.
    @Test func aLargePictureIsSentSmaller() throws {
        func sent(_ width: Int32, _ height: Int32) -> [Int32] {
            let size = H264Encoder.sentSize(of: CMVideoDimensions(width: width, height: height))
            return [size.width, size.height]
        }
        #expect(sent(1920, 1080) == [848, 480])
        #expect(sent(1280, 720) == [848, 480])
        #expect(sent(640, 480) == [640, 480])
        #expect(sent(1080, 1920) == [480, 848])
        #expect(sent(320, 240) == [320, 240])

        let sizes = OSAllocatedUnfairLock(initialState: [[Int32]]())
        let encoder = try #require(H264Encoder(width: 848, height: 480) { frame, _ in
            let units = H264.nalUnits(frame)
            guard let sps = units.first(where: { H264.type($0) == 7 }), let pps = units.first(where: { H264.type($0) == 8 }),
                  let format = H264.format(sps: sps, pps: pps) else { return }
            let size = CMVideoFormatDescriptionGetDimensions(format)
            sizes.withLock { $0.append([size.width, size.height]) }
        })
        encoder.encode(try picture(brightness: 90, width: 1920, height: 1080), at: .zero, key: true)
        encoder.finish()
        #expect(sizes.withLock { $0 } == [[848, 480]])
    }

    @Test @MainActor func tones() throws {
        func seconds(_ tone: CallTones.Tone) throws -> Double { try #require(CallTones.sound(tone)).duration }
        #expect(try abs(seconds(.incoming) - 2.972) < 0.01)
        #expect(try abs(seconds(.ringback) - 5) < 0.01)
        #expect(try abs(seconds(.ended) - 0.468) < 0.01)
        let stages: [RustCall.Stage] = [.incoming, .calling, .ringing, .connecting, .talking, .ended]
        #expect(stages.map { CallTones.Tone($0) } == [.incoming, nil, .ringback, nil, nil, .ended])
    }
}
